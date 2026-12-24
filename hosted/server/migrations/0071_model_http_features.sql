-- The control process resolves the reference for registered account routes.
-- A text check alone is not evidence of media or tools on an API supplier.
ALTER TABLE relay_hosted.local_account_sources
    ADD COLUMN http_features text[] NOT NULL DEFAULT '{}';

CREATE OR REPLACE FUNCTION relay_hosted.refresh_local_account_catalog(origin text, models jsonb) RETURNS void
    LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    WITH catalog AS (
        SELECT m.item->>'model' AS model,m.item->>'publisher' AS publisher,m.ordinality AS pos,
            ARRAY(SELECT feature FROM unnest(ARRAY['images','function_tools','tool_choice','reasoning']) feature
                WHERE jsonb_typeof(m.item->'http_features')='array' AND (m.item->'http_features') ? feature
                    AND (feature<>'tool_choice' OR (m.item->'http_features') ? 'function_tools')) AS features
        FROM jsonb_array_elements(models) WITH ORDINALITY m(item,ordinality)
        WHERE m.item->>'publisher' IS NULL OR (m.item->>'publisher') COLLATE "C" ~ '^[a-z0-9][a-z0-9_-]{0,63}$'
    )
    UPDATE relay_hosted.local_account_sources a
    SET catalog_publisher=m.publisher,catalog_position=m.pos,http_features=m.features
    FROM relay_hosted.installations h,relay_hosted.service_control c,catalog m
    WHERE h.public_origin=origin AND origin ~ '^https://localhost(:[0-9]+)?$'
        AND h.id=a.installation_id AND c.installation_id=h.id AND c.mode='qualification'
        AND a.model=m.model COLLATE "C"
        AND (a.catalog_publisher,a.catalog_position,a.http_features) IS DISTINCT FROM (m.publisher,m.pos,m.features)
$$;

-- All members of the same local model use the same reference and adapter.
-- Only an eligible account for this offer can contribute its extensions.
CREATE FUNCTION relay_hosted.text_http_profile(o relay_hosted.text_offers) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT jsonb_build_object('relay_http_features',features,
        'formats',jsonb_build_object('input',CASE WHEN 'images'=ANY(features)
            THEN ARRAY['text','image'] ELSE ARRAY['text'] END,'output',ARRAY['text']))
    FROM (SELECT coalesce((
        SELECT s.http_features
        FROM relay_hosted.text_offer_supply(o) b
        JOIN relay_hosted.local_account_supply a ON (a.item,a.source_id)=(b.id,b.source_id) AND a.configured
        JOIN relay_hosted.local_account_sources s ON s.source_id=a.source_id AND s.model=(o).model
        JOIN relay_hosted.local_account_rotation m ON (m.scope_id,m.capacity_key)=((o).scope_id,s.capacity_key)
            AND m.routes->>(o).model=s.source_id::text
        WHERE (relay_hosted.current_text_supply_policy((o).scope_id,(o).model)).primary_kind IS DISTINCT FROM 'subscription'
        ORDER BY s.source_id LIMIT 1
    ),'{}'::text[]) AS features) profile
$$;
REVOKE ALL ON FUNCTION relay_hosted.text_http_profile(relay_hosted.text_offers) FROM PUBLIC;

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
        || relay_hosted.text_http_profile(o)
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
            'max_input_bytes',o.max_input_bytes,'max_output_tokens',o.max_output_tokens,
            'supported_endpoint_types',jsonb_build_array(i.wire_api),'service_tiers','[]'::jsonb,
            'context_tariff',jsonb_build_object('revision',o.revision::text,'usd_per_million',relay_hosted.text_offer_terms(o)))
            || relay_hosted.text_http_profile(o)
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
        WHERE q.workspace_id=space AND l.public_origin=origin AND relay_hosted.key_allows_model(kid,l.model)) END FROM authorized
$$;
