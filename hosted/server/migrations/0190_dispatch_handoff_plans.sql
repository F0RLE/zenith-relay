-- Keep the plans for these repeated quote and locked-claim reads on the
-- PostgreSQL backend. Never cache the eligibility, price or probe result.
CREATE OR REPLACE FUNCTION relay_hosted.key_allows_model(kid uuid, requested text) RETURNS boolean
    LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
BEGIN
    RETURN EXISTS(SELECT FROM relay_hosted.customer_keys k WHERE k.id=kid
        AND (k.allowed_models IS NULL OR requested=ANY(k.allowed_models)));
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_stream_available(item_id uuid) RETURNS boolean
    LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
BEGIN
    RETURN EXISTS(SELECT FROM relay_hosted.text_stream_checks c WHERE c.inventory_id=item_id)
        OR EXISTS(SELECT FROM relay_hosted.local_account_supply a
            JOIN relay_hosted.text_inventory i ON (i.id,i.local_source)=(a.item,a.source_id)
            WHERE a.item=item_id AND a.ready_until>statement_timestamp());
END $$;

-- The offer lookup takes a nullable target. In particular, a NULL target
-- must still enumerate every supplier before applying the incident ceiling.
CREATE OR REPLACE FUNCTION relay_hosted.text_offer_supply(
    o relay_hosted.text_offers, target_source uuid, check_probe boolean)
    RETURNS SETOF relay_hosted.text_supply_binding LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog'
AS $$
BEGIN
    RETURN QUERY
    SELECT i.* FROM relay_hosted.text_inventory anchor
    CROSS JOIN LATERAL relay_hosted.text_compatible_supply(o.scope_id,o.model,o.max_input_bytes,o.max_output_tokens,
        o.tokens_per_byte,o.overhead_tokens,o.close_after_s,true,anchor.wire_api,target_source) i
    JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(i.id,i.rate_revision)
    WHERE anchor.id=o.inventory_id AND p.input_rate<=o.input_rate AND p.output_rate<=o.output_rate
        AND p.cached_rate<=o.cached_rate
        AND CASE WHEN p.context_bands='[]' AND o.context_bands='[]' THEN NOT EXISTS(
            SELECT FROM relay_hosted.text_cache_sale_rates s JOIN relay_hosted.text_cache_purchase_rates c
                ON (c.item,c.revision)=(p.item,p.revision)
            WHERE s.offer_id=o.id AND (c.short_rate>s.short_rate OR c.long_rate>s.long_rate))
        ELSE relay_hosted.text_terms_fit(relay_hosted.text_offer_terms(o),relay_hosted.text_purchase_terms(p)) END
        AND NOT EXISTS(SELECT FROM relay_hosted.gemini_cache_sale_rates s
            JOIN relay_hosted.gemini_cache_purchase_rates c ON (c.item,c.revision)=(p.item,p.revision)
            WHERE s.offer_id=o.id AND (c.creation_rate>s.creation_rate OR c.storage_rate>s.storage_rate))
        AND (NOT check_probe OR NOT relay_hosted.source_probe_failed(i));
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_request_api_supply(
    r relay_hosted.text_requests, o relay_hosted.text_offers, stamp timestamptz)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
BEGIN
    RETURN QUERY
    WITH routes AS MATERIALIZED (
        SELECT s AS binding, f.item IS NOT NULL AS cooling
        FROM relay_hosted.authorized_text_request_supply(r,o,stamp) s
        LEFT JOIN relay_hosted.text_supplier_incidents f ON f.item=s.id AND f.retry_at>stamp
    ), ceiling AS (
        SELECT min(relay_hosted.text_request_purchase_bound(binding,r,stamp)) AS cost
        FROM routes WHERE cooling AND NOT EXISTS (
            SELECT FROM relay_hosted.text_pool_rotation_changes p
            WHERE (p.operation_id,p.scope_id)=((r).rotation_operation_id,(o).scope_id) AND p.mode<>'automatic')
    )
    SELECT (binding).* FROM routes CROSS JOIN ceiling
    WHERE NOT cooling AND CASE WHEN ceiling.cost IS NULL THEN true
        ELSE relay_hosted.text_request_purchase_bound(binding,r,stamp)<=ceiling.cost END;
END $$;
