CREATE OR REPLACE FUNCTION relay_hosted.customer_text_models(origin text, provider uuid, binding bytea, token bytea)
    RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE space uuid;
BEGIN
    SELECT a.workspace_id INTO space FROM relay_hosted.customer_account(origin,provider,binding,token) a;
    IF NOT FOUND THEN RETURN NULL; END IF;
    RETURN (SELECT coalesce(jsonb_agg(jsonb_build_object('model',l.model,'publisher',m.publisher,
        'protocol',i.wire_api,'revision',l.revision::text,'effective_at_s',floor(extract(epoch FROM l.created_at))::bigint,
        'rates',relay_hosted.text_rates(o),'terms',relay_hosted.text_offer_terms(o))
        || CASE WHEN p.id IS NOT NULL THEN jsonb_build_object('scheduled_change',jsonb_strip_nulls(jsonb_build_object(
            'action',CASE WHEN p.rates IS NULL THEN 'withdraw' ELSE 'price' END,
            'terms',coalesce(p.terms,relay_hosted.text_offer_terms(o)||p.rates),
            'effective_at_s',floor(extract(epoch FROM p.effective_at))::bigint))||jsonb_build_object('rates',p.rates))
            ELSE '{}'::jsonb END
        || CASE WHEN applied.id IS NOT NULL THEN jsonb_build_object('price_publication',jsonb_build_object(
            'revision',(applied.basis_revision+1)::text,'effective_at_s',floor(extract(epoch FROM applied.effective_at))::bigint))
            ELSE '{}'::jsonb END ORDER BY m.display_index),'[]')
        FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.model_display_layout d ON d.installation_id=h.id
        CROSS JOIN LATERAL relay_hosted.model_display_rows(h.id,s.qualification_scope_ref,d.model_order) m
        JOIN relay_hosted.customer_catalog_listings(origin,space) l ON l.model=m.model AND l.scope_id=s.qualification_scope_ref
        JOIN relay_hosted.text_offers o ON o.id=l.id
        JOIN relay_hosted.text_inventory i ON i.id=l.item
        LEFT JOIN relay_hosted.text_publication_plans p ON (p.installation_id,p.model)=(h.id,l.model) AND p.resolution IS NULL
        LEFT JOIN relay_hosted.text_publication_plans applied ON applied.rates IS NOT NULL AND applied.id=(
            SELECT x.plan_id FROM relay_hosted.text_publication_revisions x WHERE (x.installation_id,x.model)=(h.id,l.model)
            ORDER BY x.revision DESC LIMIT 1)
        WHERE h.public_origin=origin);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.key_text_catalog(origin text, kid uuid, proof bytea, websocket_enabled boolean)
    RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' SET jit TO 'off'
    AS $$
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
            || CASE WHEN o.context_bands='[]' THEN '{}'::jsonb ELSE jsonb_build_object('context_tariff',jsonb_build_object(
                'revision',o.revision::text,'usd_per_million',relay_hosted.text_offer_terms(o))) END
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
        WHERE q.workspace_id=space AND l.public_origin=origin AND relay_hosted.key_allows_model(kid,l.model)) END FROM authorized
$$;

CREATE OR REPLACE FUNCTION relay_hosted.public_text_models(origin text, probe_more boolean)
    RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    WITH listed AS MATERIALIZED (
        SELECT l.model,l.input_rate,l.output_rate,p.revision,p.recorded_at,
            o.context_bands<>'[]' AS base_only,
            CASE WHEN cardinality(d.model_order)>0 THEN m.display_index END AS custom_position
        FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.installations h ON h.public_origin=l.public_origin
        JOIN relay_hosted.service_control s ON s.installation_id=h.id AND s.restore_operation IS NULL
        JOIN relay_hosted.text_offers o ON o.id=l.id
        JOIN relay_hosted.model_display_layout d ON d.installation_id=h.id
        CROSS JOIN LATERAL relay_hosted.model_display_rows(h.id,s.qualification_scope_ref,d.model_order) m
        CROSS JOIN LATERAL (
            SELECT r.enabled,r.revision,r.recorded_at FROM relay_hosted.text_publication_revisions r
            WHERE (r.installation_id,r.model)=(h.id,l.model)
            ORDER BY r.revision DESC LIMIT 1
        ) p
        WHERE l.public_origin=$1 AND p.enabled AND m.model=l.model
    ), recent AS MATERIALIZED (
        SELECT r.offer_id,r.workspace_id,r.execution FROM relay_hosted.text_requests r
        WHERE EXISTS(SELECT FROM listed WHERE custom_position IS NULL)
            AND r.started_at>=statement_timestamp()-interval '720 hours' AND r.started_at<statement_timestamp()
        ORDER BY r.started_at DESC,r.id DESC LIMIT 8192
    ), popularity AS (
        SELECT o.model,count(*) AS requests FROM recent r
        JOIN relay_hosted.text_offers o ON o.id=r.offer_id AND o.inventory_id IS NOT NULL
        JOIN listed l ON l.model=o.model
        WHERE r.execution='completed' GROUP BY o.model HAVING count(DISTINCT r.workspace_id)>=3
    ), ranked AS (
        SELECT l.*,coalesce(p.requests,0) AS requests,l.input_rate+l.output_rate AS price
        FROM listed l LEFT JOIN popularity p USING(model)
        ORDER BY custom_position NULLS LAST,requests DESC,price DESC,l.model LIMIT (CASE WHEN $2 THEN 5 ELSE 4 END)
    )
    SELECT coalesce(jsonb_agg(jsonb_build_object(
        'model',model,'revision',revision::text,'effective_at_s',floor(extract(epoch FROM recorded_at))::bigint,
        'rates',jsonb_build_object('input',input_rate::text,'output',output_rate::text))
        || CASE WHEN base_only THEN '{"base_only":true}'::jsonb ELSE '{}' END
        ORDER BY custom_position NULLS LAST,requests DESC,price DESC,model),'[]'::jsonb)
    FROM ranked
$$;
