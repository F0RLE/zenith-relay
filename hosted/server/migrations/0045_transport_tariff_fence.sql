-- In the subquery, unqualified "features" refers to the supplier's column
-- rather than the requested feature mask. Preserve the original wire checks.
CREATE OR REPLACE FUNCTION relay_hosted.text_transport_purchase_bound(p relay_hosted.text_supply_binding, space uuid,
    streaming boolean, sized integer, output_cap integer, policy smallint, features smallint, stamp timestamptz)
    RETURNS bigint LANGUAGE sql STABLE SET search_path TO 'pg_catalog'
    AS $$
    SELECT CASE WHEN r.context_bands='[]' THEN relay_hosted.text_cost_bound($4,$5,
        greatest(r.input_rate,CASE WHEN $6&1<>0 THEN c.short_rate END,CASE WHEN $6&2<>0 THEN c.long_rate END),
        r.cached_rate,r.output_rate)
        ELSE relay_hosted.text_terms_bound(relay_hosted.text_purchase_terms(r),$4,$5,$6) END
    FROM relay_hosted.text_purchase_rates r
    LEFT JOIN relay_hosted.text_cache_purchase_rates c USING(item,revision)
    WHERE (r.item,r.revision)=(($1).id,($1).rate_revision) AND
        CASE WHEN $7 IS NULL THEN relay_hosted.text_cache_purchase_bound($1,$2,$3,$4,$5,$6,$8) IS NOT NULL
        ELSE EXISTS(SELECT FROM relay_hosted.fresh_text_websocket_check(($1).id,($1).rate_revision,$2,$8) e
            WHERE (e.features & $7)=$7
                AND CASE WHEN $6=4 THEN e.explicit_without_breakpoints ELSE (e.lifetimes & $6)=$6 END
                AND relay_hosted.text_cache_rates_cover($6,c.short_rate,c.long_rate))
        END
$$;

-- Repeated by discovery, reservation and dispatch. Keep the common fixed
-- tariff path numeric; only expand all context edges for tiered tariffs.
CREATE OR REPLACE FUNCTION relay_hosted.affordable_text_offer_supply(o relay_hosted.text_offers)
    RETURNS SETOF relay_hosted.text_supply_binding LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT i.* FROM relay_hosted.text_inventory anchor
    CROSS JOIN LATERAL relay_hosted.text_compatible_supply(o.scope_id,o.model,o.max_input_bytes,o.max_output_tokens,
        o.tokens_per_byte,o.overhead_tokens,o.close_after_s,true,anchor.wire_api) i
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
$$;
