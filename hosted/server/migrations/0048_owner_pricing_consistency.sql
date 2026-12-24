-- Totals and their breakdown must see the same committed postings.
ALTER FUNCTION relay_hosted.economics_totals(text,bytea,date) STABLE;
ALTER FUNCTION relay_hosted.owner_economics(text,bytea,date) STABLE;

-- The last public tariff still matters if every supplier has just become
-- too expensive and there is no longer an active listing.
CREATE OR REPLACE FUNCTION relay_hosted.text_supplier_price_view(
    iid uuid, i relay_hosted.text_inventory, p relay_hosted.text_purchase_rates)
    RETURNS jsonb LANGUAGE sql STABLE SET search_path TO 'pg_catalog' AS $$
    SELECT jsonb_build_object('percent',s.percent::text,'overrides',coalesce(s.overrides,'{}'),
        'terms',proposal.rates,'rates',relay_hosted.text_base_prices(proposal.rates),
        'selected',coalesce(ch.item=i.id AND proposal.rates=ch.terms,false),
        'blocked_by_cost',coalesce(NOT relay_hosted.text_terms_fit(
            relay_hosted.text_offer_terms(o),relay_hosted.text_purchase_terms(p)),false),
        'available',EXISTS(SELECT FROM relay_hosted.text_basis_supply(i,true) b WHERE b.id=i.id
            AND relay_hosted.text_supplier_binding_ready(b)))
    FROM (SELECT 1) singleton
    LEFT JOIN relay_hosted.text_supplier_prices s ON (s.installation_id,s.source_id,s.model,s.wire)=(iid,i.source_id,i.model,i.wire_api)
    LEFT JOIN relay_hosted.latest_text_source_markup m ON m.source_id=i.source_id
    LEFT JOIN relay_hosted.latest_text_sale_review q ON (q.scope_id,q.model)=(i.scope_id,i.model)
    LEFT JOIN relay_hosted.text_supplier_choices ch ON (ch.scope_id,ch.model,ch.review_revision)=(q.scope_id,q.model,q.revision)
    LEFT JOIN relay_hosted.text_model_rules r ON (r.scope_id,r.model)=(i.scope_id,i.model) AND r.enabled
    LEFT JOIN relay_hosted.text_offers o ON o.id=r.last_offer
    CROSS JOIN LATERAL (SELECT CASE WHEN p.revision IS NOT NULL THEN relay_hosted.text_supplier_rates(p,
        coalesce(s.percent,100+m.percent,100),coalesce(s.overrides,'{}')) END AS rates) proposal
$$;

-- Limit the index walk *before* discarding unmetered requests. Even an
-- entire week of failures must not turn a what-if into a full history scan.
CREATE OR REPLACE FUNCTION relay_hosted.owner_tariff_impact(origin text,tag bytea,item uuid)
    RETURNS jsonb LANGUAGE plpgsql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE basis relay_hosted.text_inventory; proposed jsonb; rev bigint; current_offer relay_hosted.text_offers;
BEGIN
    IF relay_hosted.read_admin_overview(origin,tag) IS NULL THEN RETURN NULL; END IF;
    SELECT i.* INTO basis FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.text_inventory i ON i.scope_id=s.qualification_scope_ref
        WHERE h.public_origin=origin AND i.id=$3;
    IF NOT FOUND THEN RETURN '{}'; END IF;
    SELECT r.revision,relay_hosted.text_supplier_price_view(h.id,basis,p)->'terms' INTO rev,proposed
    FROM relay_hosted.text_model_rules r JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(r.id,r.purchase_revision)
    JOIN relay_hosted.installations h ON h.public_origin=origin WHERE r.id=basis.id AND r.admitted;
    IF proposed IS NULL OR proposed='null' THEN RETURN '{}'; END IF;
    SELECT o.* INTO current_offer FROM relay_hosted.text_model_rules r JOIN relay_hosted.text_offers o ON o.id=r.last_offer
        WHERE (r.scope_id,r.model)=(basis.scope_id,basis.model) AND r.enabled;
    RETURN (WITH recent AS MATERIALIZED (
        SELECT r.id,r.offer_id,r.attempt_id,r.input_tokens,r.cached_tokens,r.output_tokens,r.charged,r.cache_policy,r.started_at,
            r.basis='provider_final' AND r.charged=r.valued AND NOT r.image_generation AND NOT r.gemini_storage AS metered
        FROM relay_hosted.text_requests r WHERE r.started_at>=statement_timestamp()-interval '7 days'
        ORDER BY r.started_at DESC,r.id DESC LIMIT 4096
    ), sample AS MATERIALIZED (
        SELECT r.*,v.valued_micro_usd cost FROM recent r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        JOIN relay_hosted.text_inventory i ON i.id=o.inventory_id
        JOIN relay_hosted.text_purchase_results v ON v.attempt_id=r.attempt_id
        WHERE r.metered AND i.model=basis.model AND i.wire_api=basis.wire_api
        ORDER BY r.started_at DESC,r.id DESC LIMIT 1000
    ), prices AS MATERIALIZED (
        SELECT r.charged,r.cost,relay_hosted.text_metered_value(proposed,r.input_tokens,r.cached_tokens,r.output_tokens,
            e.snapshot,r.cache_policy,basis.wire_api,false) next_price
        FROM sample r LEFT JOIN relay_hosted.text_terminal_cache_evidence e ON e.request_id=r.id AND r.cache_policy<>0
        WHERE r.cache_policy=0 OR e.snapshot IS NOT NULL
    ), eligible AS (
        SELECT b.id,relay_hosted.text_terms_fit(proposed,relay_hosted.text_purchase_terms(p)) fits
        FROM relay_hosted.text_basis_supply(basis,true) b
        JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(b.id,b.rate_revision)
        WHERE relay_hosted.text_supplier_binding_ready(b)
    )
    SELECT jsonb_build_object('item',basis.id,'revision',rev::text,'terms',proposed,'count',count(*),
        'previous',coalesce(sum(charged),0)::text,'proposed',coalesce(sum(next_price),0)::text,
        'purchase',coalesce(sum(cost),0)::text,
        'available',(SELECT count(*) FROM eligible WHERE fits),
        'excluded',(SELECT count(*) FROM relay_hosted.text_offer_supply(current_offer) s
            WHERE relay_hosted.text_supplier_binding_ready(s)
                AND NOT EXISTS(SELECT FROM eligible e WHERE e.id=s.id AND e.fits)))
    FROM prices WHERE next_price IS NOT NULL);
END $$;
