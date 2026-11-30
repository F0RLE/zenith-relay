CREATE OR REPLACE FUNCTION relay_hosted.gemini_cache_catalog(o relay_hosted.text_offers,space uuid)
RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('tariff_revision',($1).revision::text,'creation_usd_per_million',s.creation_rate::text,
        'storage_usd_per_million_token_hours',s.storage_rate::text,'max_ttl_seconds',3600,'sse',p.sse)
    FROM relay_hosted.gemini_cache_sale_rates s
    CROSS JOIN LATERAL (
        SELECT bool_or(e.sse AND EXISTS(SELECT FROM relay_hosted.text_stream_checks a WHERE a.inventory_id=b.id)) AS sse
        FROM relay_hosted.text_offer_supply($1) b
        CROSS JOIN LATERAL relay_hosted.fresh_gemini_cache_check(b.id,b.rate_revision,$2,statement_timestamp()) e
    ) p
    WHERE s.offer_id=($1).id AND p.sse IS NOT NULL
        AND (relay_hosted.current_text_supply_policy(($1).scope_id,($1).model)).primary_kind IS DISTINCT FROM 'subscription'
$$;
