-- NULL retains the old paid order and the local workspace's saved positions
-- until the first unified write. An empty array is an explicit reset.
ALTER TABLE relay_hosted.model_display_layout
    ADD COLUMN publisher_order text[] COLLATE pg_catalog."C"
        CHECK (cardinality(publisher_order) <= 4224),
    DROP CONSTRAINT model_display_layout_model_order_check,
    ADD CHECK (cardinality(model_order) <= 4224);

CREATE FUNCTION relay_hosted.model_display_inventory(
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
        -- Paid IDs are exact. Attach the local binding once, preferring an
        -- exact spelling when the paid inventory has case-distinct IDs.
        SELECT coalesce(p.model,l.model) AS model,
            (CASE WHEN p.model IS NOT NULL THEN p.publisher ELSE l.details->>'publisher' END) COLLATE "C" AS publisher,
            CASE WHEN l.model IS NOT NULL THEN (l.details - 'publisher' - 'legacy_position')
                || jsonb_build_object('only',p.model IS NULL) END AS local_details,
            p.first_seen,l.local_position,
            CASE WHEN publishers IS NULL THEN (l.details->>'legacy_position')::bigint END AS legacy_position
        FROM paid p FULL JOIN local_models l ON p.model=l.model
    ), ranked AS (
        SELECT c.*,m.ordinal AS model_rank,min(c.first_seen) OVER company AS group_seen,
            min(c.legacy_position) OVER company AS group_legacy,min(c.local_position) OVER company AS group_local,
            coalesce(array_position(publishers,coalesce(c.publisher,''))::bigint,
                CASE WHEN publishers IS NULL THEN min(m.ordinal) OVER company END) AS group_rank
        FROM combined c
        LEFT JOIN unnest(saved) WITH ORDINALITY m(model,ordinal) ON m.model COLLATE "C"=c.model
        WINDOW company AS (PARTITION BY c.publisher)
    )
    SELECT r.model,r.publisher,row_number() OVER (
        ORDER BY r.group_rank NULLS LAST,r.group_seen NULLS LAST,
            CASE WHEN r.group_seen IS NULL THEN r.group_legacy END NULLS LAST,
            CASE WHEN r.group_seen IS NULL THEN r.group_local END NULLS LAST,r.publisher NULLS LAST,
            r.model_rank NULLS LAST,r.first_seen NULLS LAST,r.legacy_position NULLS LAST,r.local_position,r.model
    ),r.local_details
    FROM ranked r
$$;

CREATE OR REPLACE FUNCTION relay_hosted.model_display_rows(iid uuid, scope uuid, saved text[])
    RETURNS TABLE(model text, publisher text, display_index bigint)
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT r.model,r.publisher,r.display_index
    FROM relay_hosted.model_display_layout d
    CROSS JOIN LATERAL relay_hosted.model_display_inventory(iid,scope,saved,d.publisher_order,'{}') r
    WHERE d.installation_id=iid
$$;

CREATE FUNCTION relay_hosted.owner_model_layout(
    layout relay_hosted.model_display_layout, scope uuid, accounts jsonb
) RETURNS jsonb
    LANGUAGE sql STABLE SET search_path TO 'pg_catalog'
    AS $$
    SELECT jsonb_build_object(
        'revision',encode(sha256(convert_to(jsonb_build_array(layout.revision,scope,accounts->'revision',p.items)::text,'UTF8')),'hex'),
        'has_custom_order',cardinality(layout.model_order)>0 OR
            (layout.publisher_order IS NULL AND coalesce((accounts->>'legacy_custom')::boolean,false)),
        'items',p.items)
        || CASE WHEN accounts ? 'revision' THEN jsonb_build_object('local_revision',accounts->'revision') ELSE '{}'::jsonb END
    FROM (SELECT coalesce(jsonb_agg(jsonb_build_object('model',m.model,'publisher',m.publisher)
        || CASE WHEN m.local_details IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('local',m.local_details) END
        ORDER BY m.display_index),'[]'::jsonb) AS items
        FROM relay_hosted.model_display_inventory(layout.installation_id,scope,layout.model_order,layout.publisher_order,accounts) m) p
$$;

CREATE OR REPLACE FUNCTION relay_hosted.model_display_view(layout relay_hosted.model_display_layout, scope uuid) RETURNS jsonb
    LANGUAGE sql STABLE SET search_path TO 'pg_catalog'
    AS $$
    SELECT relay_hosted.owner_model_layout(layout,scope,'{}')
$$;

CREATE FUNCTION relay_hosted.owner_model_display_order(origin text, tag bytea, accounts jsonb) RETURNS jsonb
    LANGUAGE plpgsql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    RETURN (SELECT relay_hosted.owner_model_layout(l,s.qualification_scope_ref,accounts)
        FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.model_display_layout l ON l.installation_id=h.id WHERE h.public_origin=origin);
END $$;

DROP FUNCTION relay_hosted.change_model_display_order(text,bytea,text,text[]);
CREATE FUNCTION relay_hosted.change_model_display_order(origin text, tag bytea, expected text, desired text[], accounts jsonb)
    RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.admin_sessions; layout relay_hosted.model_display_layout; scope uuid;
    snapshot jsonb; ord text[]; groups text[]; split_groups boolean; stamp timestamptz;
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
        SELECT ARRAY(SELECT i->>'model' FROM jsonb_array_elements(snapshot->'items') i) INTO ord;
        IF desired=ord THEN RETURN snapshot; END IF;
    END IF;
    UPDATE relay_hosted.model_display_layout l SET model_order=desired,publisher_order=groups,revision=l.revision+1
        WHERE l.installation_id=layout.installation_id RETURNING l.* INTO layout;
    RETURN relay_hosted.owner_model_layout(layout,scope,accounts);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.read_customer_key_models(origin text, provider uuid, binding bytea, token bytea) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.customer_sessions;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,false);
    IF ss.verifier IS NULL THEN RETURN NULL; END IF;
    RETURN (SELECT jsonb_build_object('items',coalesce(jsonb_agg(choices.model
            ORDER BY m.display_index NULLS LAST,choices.model COLLATE "C"),'[]'))
        FROM relay_hosted.installations h JOIN relay_hosted.model_display_layout d ON d.installation_id=h.id
        CROSS JOIN LATERAL relay_hosted.key_model_choices(origin,ss.scope_id) choices(model)
        LEFT JOIN relay_hosted.model_display_rows(h.id,ss.scope_id,d.model_order) m ON m.model=choices.model COLLATE "C"
        WHERE h.public_origin=origin);
END $$;

REVOKE ALL ON FUNCTION relay_hosted.model_display_inventory(uuid,uuid,text[],text[],jsonb),
    relay_hosted.owner_model_layout(relay_hosted.model_display_layout,uuid,jsonb),
    relay_hosted.owner_model_display_order(text,bytea,jsonb),
    relay_hosted.change_model_display_order(text,bytea,text,text[],jsonb) FROM PUBLIC;
