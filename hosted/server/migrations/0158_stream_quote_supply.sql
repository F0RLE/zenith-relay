-- A stream hold pins the intersection prepared for SSE, not JSON. As for
-- JSON, reuse only that exact, current intersection. The caller still
-- checks live stream evidence; a claim always reads live supply.
CREATE OR REPLACE FUNCTION relay_hosted.text_offer_supply(
    r relay_hosted.text_requests, o relay_hosted.text_offers, stamp timestamptz, target_source uuid)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog' AS $$
BEGIN
    IF target_source IS NULL AND r.supply_set_id IS NOT NULL AND r.offer_id=o.id
        AND r.cache_policy=0 AND r.websocket_features IS NULL
        AND EXISTS(SELECT FROM relay_hosted.current_text_supply_ref(o.id,r.streaming) c
            JOIN relay_hosted.text_inventory anchor ON anchor.id=o.inventory_id
            WHERE c.snapshot=r.supply_set_id AND c.valid_until>stamp AND anchor.wire_api='responses')
        AND NOT EXISTS(SELECT FROM relay_hosted.text_supplier_incidents f
            JOIN relay_hosted.text_supply_members(r,o) m ON m.item=f.item WHERE f.retry_at>stamp)
    THEN
        RETURN QUERY
        SELECT i.id,i.scope_id,i.source_id,i.provider_revision,i.proxy_revision,i.uses_proxy,i.base_url,
            i.model,i.source_label,i.max_input_bytes,i.max_output_tokens,i.tokens_per_byte,i.overhead_tokens,
            i.close_after_s,i.checked_at,i.valid_until,i.direct_ipv4,q.expires_at,
            p.revision,p.input_rate,p.cached_rate,p.output_rate
        FROM relay_hosted.text_supply_members(r,o) m
        JOIN relay_hosted.text_inventory i ON i.id=m.item AND i.scope_id=o.scope_id AND i.model=o.model
        JOIN relay_hosted.text_model_rules t ON t.id=i.id AND t.admitted
            AND (t.revision,t.purchase_revision)=(m.rule_revision,m.rate_revision)
        JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(i.id,m.rate_revision)
        JOIN relay_hosted.configuration_revisions q ON q.id=i.scope_id;
    ELSE
        RETURN QUERY
        SELECT s.* FROM relay_hosted.text_offer_supply(o,target_source,true) s
        JOIN relay_hosted.text_supply_members(r,o) m ON m.item=s.id
            AND (m.rate_revision IS NULL OR m.rate_revision=s.rate_revision);
    END IF;
END $$;
