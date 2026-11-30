CREATE OR REPLACE FUNCTION relay_hosted.model_display_view(layout relay_hosted.model_display_layout,scope uuid)
RETURNS jsonb LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object(
        'revision',encode(sha256(convert_to(jsonb_build_array(layout.revision,scope,p.items)::text,'UTF8')),'hex'),
        'has_custom_order',cardinality(layout.model_order)>0,
        'items',p.items)
    FROM (SELECT coalesce(jsonb_agg(jsonb_build_object('model',m.model,'publisher',m.publisher)
        ORDER BY m.display_index),'[]'::jsonb) AS items
        FROM relay_hosted.model_display_rows(layout.installation_id,scope,layout.model_order) m) p
$$;

CREATE OR REPLACE FUNCTION relay_hosted.change_model_display_order(origin text,tag bytea,expected text,desired text[])
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; layout relay_hosted.model_display_layout; scope uuid;
    snapshot jsonb; ord text[]; stamp timestamptz;
BEGIN
    -- The shared service lock also fences inventory additions and scope changes.
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN NULL; END IF;
    IF cardinality(desired)>128 OR expected COLLATE "C" !~ '^[0-9a-f]{64}$' THEN RETURN '{"error":"invalid"}'; END IF;
    SELECT l.* INTO STRICT layout FROM relay_hosted.installations h
        JOIN relay_hosted.model_display_layout l ON l.installation_id=h.id WHERE h.public_origin=origin FOR UPDATE OF l;
    SELECT s.qualification_scope_ref INTO STRICT scope FROM relay_hosted.service_control s
        WHERE s.installation_id=layout.installation_id;
    stamp:=clock_timestamp();
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN NULL; END IF;
    snapshot:=relay_hosted.model_display_view(layout,scope);
    IF scope IS NULL OR snapshot->>'revision'<>expected THEN RETURN '{"error":"conflict"}'; END IF;
    IF cardinality(desired)=0 THEN
        IF cardinality(layout.model_order)=0 THEN RETURN snapshot; END IF;
    ELSE
        IF (SELECT array_agg(a.model ORDER BY a.model COLLATE "C") FROM unnest(desired) a(model))
               IS DISTINCT FROM
           (SELECT array_agg(m.model ORDER BY m.model COLLATE "C")
            FROM jsonb_to_recordset(snapshot->'items') AS m(model text))
           OR EXISTS (
            SELECT FROM unnest(desired) WITH ORDINALITY AS a(model,ordinal)
            JOIN jsonb_to_recordset(snapshot->'items') AS m(model text,publisher text) ON m.model=a.model COLLATE "C"
            GROUP BY m.publisher COLLATE "C" HAVING count(*)<>max(a.ordinal)-min(a.ordinal)+1
        ) THEN RETURN '{"error":"invalid"}'; END IF;
        SELECT ARRAY(SELECT i->>'model' FROM jsonb_array_elements(snapshot->'items') i) INTO ord;
        IF desired=ord THEN RETURN snapshot; END IF;
    END IF;
    UPDATE relay_hosted.model_display_layout l SET model_order=desired,revision=l.revision+1
        WHERE l.installation_id=layout.installation_id RETURNING l.* INTO layout;
    RETURN relay_hosted.model_display_view(layout,scope);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.key_text_catalog(origin text,kid uuid,proof bytea,websocket_enabled boolean)
RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    WITH authorized AS (SELECT relay_hosted.qualified_key_workspace(origin,kid,proof) AS space),
    display AS MATERIALIZED (
        SELECT m.model,m.display_index FROM relay_hosted.installations h
        JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.model_display_layout d ON d.installation_id=h.id
        CROSS JOIN LATERAL relay_hosted.model_display_rows(h.id,s.qualification_scope_ref,d.model_order) m
        WHERE h.public_origin=origin
    )
    SELECT CASE WHEN space IS NOT NULL THEN (SELECT coalesce(jsonb_agg(
        jsonb_build_object('id',l.model,'object','model',
            'max_input_bytes',o.max_input_bytes,'max_output_tokens',o.max_output_tokens)
            || CASE WHEN i.wire_api='responses' THEN '{}'::jsonb ELSE jsonb_build_object('wire_api',i.wire_api) END
            || CASE WHEN c.terms IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('cache_write',c.terms) END
            || CASE WHEN w.profiles IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('websocket',w.profiles) END
            || CASE WHEN g.terms IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('cached_contents',g.terms) END
            || CASE WHEN m.terms IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('message_threads',m.terms) END
            || CASE WHEN i.wire_api IN ('responses','messages','gemini') AND relay_hosted.customer_effects_open(o.scope_id)
                AND EXISTS(SELECT FROM relay_hosted.text_count_supply(o,space,statement_timestamp()))
                THEN '{"count_tokens":true}'::jsonb ELSE '{}'::jsonb END
        ORDER BY d.display_index NULLS LAST,l.model),'[]')
        FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_inventory i ON i.id=l.item
        JOIN relay_hosted.text_offers o ON o.id=l.id
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id
        LEFT JOIN display d ON d.model=l.model
        CROSS JOIN LATERAL (SELECT relay_hosted.text_cache_catalog(o,space,i.wire_api) AS terms) c
        CROSS JOIN LATERAL (SELECT CASE WHEN $4 AND i.wire_api='responses'
            THEN relay_hosted.text_websocket_catalog(o,space) END AS profiles) w
        CROSS JOIN LATERAL (SELECT CASE WHEN i.wire_api='gemini' THEN relay_hosted.gemini_cache_catalog(o,space) END AS terms) g
        CROSS JOIN LATERAL (SELECT CASE WHEN i.wire_api='messages' THEN relay_hosted.message_thread_catalog(o,space) END AS terms) m
        WHERE q.workspace_id=space AND l.public_origin=origin) END FROM authorized
$$;
