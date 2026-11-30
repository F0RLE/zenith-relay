CREATE FUNCTION relay_hosted.text_cache_catalog(o relay_hosted.text_offers,space uuid,wire text)
RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    WITH sale AS MATERIALIZED (
        SELECT c.*,CASE $3 WHEN 'responses' THEN '30m' ELSE '5m' END AS short_ttl,
            CASE $3 WHEN 'responses' THEN '12h' ELSE '1h' END AS long_ttl
        FROM relay_hosted.text_cache_sale_rates c
        WHERE c.offer_id=($1).id AND $3 IN ('responses','messages')
    ), supply AS MATERIALIZED (
        SELECT s AS binding,s.id
        FROM sale CROSS JOIN LATERAL relay_hosted.text_offer_supply($1) s
        WHERE (relay_hosted.current_text_supply_policy(($1).scope_id,($1).model)).primary_kind IS DISTINCT FROM 'subscription'
    ), supported AS (
        SELECT transport.streaming,mode.policy,mode.ttls
        FROM sale c CROSS JOIN (VALUES(false),(true)) transport(streaming)
        CROSS JOIN LATERAL (VALUES
            (1::smallint,jsonb_build_array(c.short_ttl)),(2::smallint,jsonb_build_array(c.long_ttl)),
            (3::smallint,jsonb_build_array(c.short_ttl,c.long_ttl)),(4::smallint,'[]'::jsonb)
        ) mode(policy,ttls)
        WHERE (mode.policy<>4 OR $3='responses')
            AND relay_hosted.text_cache_rates_cover(mode.policy,c.short_rate,c.long_rate)
            AND EXISTS(SELECT FROM supply s
                WHERE (NOT transport.streaming OR EXISTS(SELECT FROM relay_hosted.text_stream_checks x WHERE x.inventory_id=s.id))
                    AND relay_hosted.text_cache_purchase_bound(s.binding,$2,transport.streaming,0,0,mode.policy,statement_timestamp()) IS NOT NULL)
    )
    SELECT jsonb_strip_nulls(jsonb_build_object(
        'usd_per_million',jsonb_build_object(c.short_ttl,c.short_rate::text,c.long_ttl,c.long_rate::text),
        'tariff_revision',($1).revision::text,
        'default_ttl',CASE WHEN $3='responses' AND c.default_responses_write THEN c.short_ttl END,
        'json',coalesce((SELECT jsonb_agg(s.ttls ORDER BY s.policy) FROM supported s WHERE NOT s.streaming),'[]'::jsonb),
        'sse',coalesce((SELECT jsonb_agg(s.ttls ORDER BY s.policy) FROM supported s WHERE s.streaming),'[]'::jsonb)))
    FROM sale c
$$;

CREATE OR REPLACE FUNCTION relay_hosted.key_text_catalog(origin text,kid uuid,proof bytea)
RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    WITH authorized AS (SELECT relay_hosted.qualified_key_workspace(origin,kid,proof) AS space)
    SELECT CASE WHEN space IS NOT NULL THEN (SELECT coalesce(jsonb_agg(
        jsonb_build_object('id',l.model,'object','model')
            || CASE WHEN i.wire_api='responses' THEN '{}'::jsonb ELSE jsonb_build_object('wire_api',i.wire_api) END
            || CASE WHEN c.terms IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('cache_write',c.terms) END
        ORDER BY l.model),'[]')
        FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_inventory i ON i.id=l.item
        JOIN relay_hosted.text_offers o ON o.id=l.id
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id
        CROSS JOIN LATERAL (SELECT relay_hosted.text_cache_catalog(o,space,i.wire_api) AS terms) c
        WHERE q.workspace_id=space AND l.public_origin=origin) END FROM authorized
$$;

REVOKE ALL ON FUNCTION relay_hosted.text_cache_catalog(relay_hosted.text_offers,uuid,text) FROM PUBLIC;
