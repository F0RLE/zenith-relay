-- PostgreSQL owns publisher blocks, exact paid identities and saved anchors.
-- The owner service projects new local rows with relay-core. The private
-- positions participate in the layout digest but never go to the browser.
CREATE OR REPLACE FUNCTION relay_hosted.model_display_inventory(
    iid uuid, scope uuid, saved text[], publishers text[], accounts jsonb
) RETURNS TABLE(model text, publisher text, display_index bigint, local_details jsonb)
    LANGUAGE sql STABLE SET search_path TO 'pg_catalog'
    AS $$
    WITH seen AS (
        SELECT i.model,min(i.checked_at) AS first_seen FROM relay_hosted.text_inventory i
        WHERE i.scope_id=scope GROUP BY i.model
        UNION ALL
        SELECT p.model,p.announced_at FROM relay_hosted.text_publication_plans p
        WHERE p.installation_id=iid AND p.resolution IS NULL
            AND NOT EXISTS (SELECT FROM relay_hosted.text_inventory i WHERE i.scope_id=scope AND i.model=p.model)
    ), paid AS MATERIALIZED (
        SELECT s.model,p.publisher,s.first_seen FROM seen s
        LEFT JOIN relay_hosted.reference_publishers p ON (p.installation_id,p.model)=(iid,s.model)
    ), paid_keys AS (
        SELECT DISTINCT ON (lower(p.model COLLATE "C")) lower(p.model COLLATE "C") AS key,p.model
        FROM paid p ORDER BY lower(p.model COLLATE "C"),p.model
    ), local_models AS (
        SELECT coalesce(p.model,k.model,l.details->>'model') COLLATE "C" AS model,
            l.details,l.ordinality AS local_position
        FROM jsonb_array_elements(accounts->'items') WITH ORDINALITY l(details,ordinality)
        LEFT JOIN paid p ON p.model=(l.details->>'model') COLLATE "C"
        LEFT JOIN paid_keys k ON k.key=lower((l.details->>'model') COLLATE "C")
    ), combined AS (
        SELECT coalesce(p.model,l.model) AS model,
            (CASE WHEN p.model IS NOT NULL THEN p.publisher ELSE l.details->>'publisher' END) COLLATE "C" AS publisher,
            l.details,p.first_seen,l.local_position,
            CASE WHEN publishers IS NULL THEN (l.details->>'legacy_position')::bigint END AS legacy_position
        FROM paid p FULL JOIN local_models l ON p.model=l.model
    ), positions AS (
        SELECT m.model COLLATE "C" AS model,m.ordinal FROM unnest(saved) WITH ORDINALITY m(model,ordinal)
    ), local_positions AS (
        SELECT lower(m.model) AS key,min(m.ordinal) AS ordinal FROM positions m
        WHERE publishers IS NOT NULL GROUP BY 1
    ), ranked AS (
        SELECT c.*,coalesce(m.ordinal,l.ordinal) AS model_rank,min(c.first_seen) OVER company AS group_seen,
            min(c.legacy_position) OVER company AS group_legacy,min(c.local_position) OVER company AS group_local,
            coalesce(array_position(publishers,coalesce(c.publisher,''))::bigint,
                CASE WHEN publishers IS NULL THEN min(m.ordinal) OVER company END) AS group_rank
        FROM combined c
        LEFT JOIN positions m ON m.model=c.model
        LEFT JOIN local_positions l ON c.first_seen IS NULL AND l.key=lower(c.model COLLATE "C")
        WINDOW company AS (PARTITION BY c.publisher)
    )
    SELECT r.model,r.publisher,row_number() OVER (
        ORDER BY r.group_rank NULLS LAST,r.group_seen NULLS LAST,
            CASE WHEN r.group_seen IS NULL THEN r.group_legacy END NULLS LAST,
            CASE WHEN r.group_seen IS NULL THEN r.group_local END NULLS LAST,r.publisher NULLS LAST,
            r.model_rank NULLS LAST,r.first_seen NULLS LAST,r.legacy_position NULLS LAST,r.local_position,r.model
    ),(r.details - 'publisher' - 'legacy_position') || jsonb_build_object(
        'only',r.first_seen IS NULL,
        '_pending',r.first_seen IS NULL AND r.model_rank IS NULL AND r.legacy_position IS NULL,
        -- A paid binding is a local anchor only after a unified save.
        '_position',CASE WHEN r.first_seen IS NULL OR (publishers IS NOT NULL AND r.model_rank IS NOT NULL)
            THEN r.local_position END)
    FROM ranked r
$$;

-- An explicit move to the old append-only position is not a no-op. For local
-- edits compare against the projection of this very revision, not the raw rows.
CREATE OR REPLACE FUNCTION relay_hosted.change_model_display_order(origin text, tag bytea, expected text, desired text[], accounts jsonb)
    RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.admin_sessions; layout relay_hosted.model_display_layout; scope uuid;
    snapshot jsonb; groups text[]; split_groups boolean; stamp timestamptz;
BEGIN
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN NULL; END IF;
    IF cardinality(desired)>(CASE WHEN accounts ? 'revision' THEN 4224 ELSE 128 END)
        OR expected COLLATE "C" !~ '^[0-9a-f]{64}$' THEN RETURN '{"error":"invalid"}'; END IF;
    SELECT l.* INTO STRICT layout FROM relay_hosted.installations h
        JOIN relay_hosted.model_display_layout l ON l.installation_id=h.id WHERE h.public_origin=origin FOR UPDATE OF l;
    SELECT s.qualification_scope_ref INTO STRICT scope FROM relay_hosted.service_control s
        WHERE s.installation_id=layout.installation_id;
    stamp:=clock_timestamp();
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN NULL; END IF;
    snapshot:=relay_hosted.owner_model_layout(layout,scope,accounts);
    IF (scope IS NULL AND NOT (accounts ? 'revision')) OR snapshot->>'revision'<>expected
        THEN RETURN '{"error":"conflict"}'; END IF;
    IF cardinality(desired)=0 THEN
        IF NOT (snapshot->>'has_custom_order')::boolean THEN RETURN snapshot; END IF;
        groups:='{}';
    ELSE
        IF (SELECT count(DISTINCT a.model COLLATE "C") FROM unnest(desired) a(model))<>cardinality(desired)
           OR (SELECT array_agg(a.model ORDER BY a.model COLLATE "C") FROM unnest(desired) a(model))
               IS DISTINCT FROM
           (SELECT array_agg(m.model ORDER BY m.model COLLATE "C")
            FROM jsonb_to_recordset(snapshot->'items') AS m(model text))
        THEN RETURN '{"error":"invalid"}'; END IF;
        SELECT array_agg(g.publisher ORDER BY g.first),bool_or(g.count<>g.last-g.first+1)
        INTO groups,split_groups FROM (
            SELECT coalesce(m.publisher,'') COLLATE "C" AS publisher,
                count(*) AS count,min(a.ordinal) AS first,max(a.ordinal) AS last
            FROM unnest(desired) WITH ORDINALITY AS a(model,ordinal)
            JOIN jsonb_to_recordset(snapshot->'items') AS m(model text,publisher text) ON m.model=a.model COLLATE "C"
            GROUP BY 1
        ) g;
        IF split_groups THEN RETURN '{"error":"invalid"}'; END IF;
        IF accounts ? 'revision' THEN
            IF accounts->>'unchanged_revision'=expected THEN RETURN snapshot; END IF;
        ELSIF desired=ARRAY(SELECT i->>'model' FROM jsonb_array_elements(snapshot->'items') i)
            THEN RETURN snapshot;
        END IF;
    END IF;
    UPDATE relay_hosted.model_display_layout l SET model_order=desired,publisher_order=groups,revision=l.revision+1
        WHERE l.installation_id=layout.installation_id RETURNING l.* INTO layout;
    RETURN relay_hosted.owner_model_layout(layout,scope,accounts);
END $$;
