-- Owner-only what-if. Bound both the index walk and the rate calculation;
-- never re-price a partial observation or interpret a missing purchase as zero.
CREATE FUNCTION relay_hosted.owner_tariff_impact(origin text,tag bytea,item uuid)
    RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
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
        SELECT r.id,r.offer_id,r.attempt_id,r.input_tokens,r.cached_tokens,r.output_tokens,r.charged,r.cache_policy,r.started_at
        FROM relay_hosted.text_requests r WHERE r.started_at>=statement_timestamp()-interval '7 days'
            AND r.basis='provider_final' AND r.charged=r.valued AND NOT r.image_generation AND NOT r.gemini_storage
        ORDER BY r.started_at DESC,r.id DESC LIMIT 4096
    ), sample AS MATERIALIZED (
        SELECT r.*,v.valued_micro_usd cost FROM recent r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        JOIN relay_hosted.text_inventory i ON i.id=o.inventory_id
        JOIN relay_hosted.text_purchase_results v ON v.attempt_id=r.attempt_id
        WHERE i.model=basis.model AND i.wire_api=basis.wire_api ORDER BY r.started_at DESC,r.id DESC LIMIT 1000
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

-- A metered success is fresher evidence than a scheduled ping. Do not touch
-- an active lease, failed route, different revision, or disabled schedule.
CREATE FUNCTION relay_hosted.defer_successful_probe() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
BEGIN
    UPDATE relay_hosted.source_probe_jobs j SET due_at=NEW.closed_at+make_interval(secs=>p.interval_s)
    FROM relay_hosted.text_purchase_attempts a JOIN relay_hosted.text_inventory i ON i.id=a.item
    JOIN relay_hosted.source_probe_settings p ON p.source_id=i.source_id
    WHERE a.attempt_id=NEW.attempt_id AND (j.item,j.rate_revision,j.installation_id,j.settings_revision)
        =(a.item,a.rate_revision,p.installation_id,p.revision) AND p.interval_s IS NOT NULL
        AND j.lease IS NULL AND j.failures=0 AND j.due_at<=NEW.closed_at+make_interval(secs=>p.interval_s/2);
    RETURN NULL;
END $$;
CREATE TRIGGER defer_successful_probe AFTER UPDATE OF closed_at ON relay_hosted.text_requests
    FOR EACH ROW WHEN (OLD.closed_at IS NULL AND NEW.closed_at IS NOT NULL AND NEW.execution='completed'
        AND NEW.basis='provider_final') EXECUTE FUNCTION relay_hosted.defer_successful_probe();

REVOKE ALL ON FUNCTION relay_hosted.owner_tariff_impact(text,bytea,uuid),relay_hosted.defer_successful_probe() FROM PUBLIC;
