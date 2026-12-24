-- Compare admitted, configured heads with the previous binding before
-- switching the dispatch reader. Never infer a new right from a backfill.
DO $$
BEGIN
    IF EXISTS(
        WITH prior AS MATERIALIZED (
            SELECT DISTINCT ON (b.scope_id,b.source_id,b.model,i.wire_api,b.max_input_bytes,b.max_output_tokens,
                b.tokens_per_byte,b.overhead_tokens,b.close_after_s)
                b.id,b.rate_revision
            FROM relay_hosted.text_supply_binding b
            JOIN relay_hosted.text_inventory i ON i.id=b.id
            LEFT JOIN relay_hosted.local_account_supply a ON a.item=b.id
            LEFT JOIN relay_hosted.local_account_sources s ON s.source_id=a.source_id
            LEFT JOIN relay_hosted.local_account_rotation p ON (p.scope_id,p.capacity_key)=(b.scope_id,s.capacity_key)
            WHERE (a.item IS NULL AND i.local_source IS NULL)
                OR (a.configured AND (s.capacity_key IS NULL OR (i.local_source IS NULL AND p.capacity_key IS NULL)
                    OR (p.routes->>i.model)::uuid=b.source_id))
            ORDER BY b.scope_id,b.source_id,b.model,i.wire_api,b.max_input_bytes,b.max_output_tokens,
                b.tokens_per_byte,b.overhead_tokens,b.close_after_s,b.checked_at DESC,b.id
        ), projected AS (
            SELECT item,purchase_revision FROM relay_hosted.bound_text_routes WHERE admitted
        )
        SELECT FROM prior FULL JOIN projected ON id=item
        WHERE item IS NULL OR id IS NULL OR rate_revision IS DISTINCT FROM purchase_revision
    ) THEN
        RAISE EXCEPTION 'text route projection does not match admitted inventory';
    END IF;
END $$;

-- Preserve the public composite type. The mutable head only points to
-- immutable evidence. In particular it cannot substitute a price on a
-- historical attempt, which still references its exact (item, revision).
CREATE OR REPLACE VIEW relay_hosted.text_supply_binding AS
    SELECT i.id,i.scope_id,i.source_id,i.provider_revision,i.proxy_revision,i.uses_proxy,i.base_url,
        i.model,i.source_label,i.max_input_bytes,i.max_output_tokens,i.tokens_per_byte,i.overhead_tokens,
        i.close_after_s,i.checked_at,i.valid_until,i.direct_ipv4,h.scope_expires_at,
        p.revision AS rate_revision,p.input_rate,p.cached_rate,p.output_rate
    FROM relay_hosted.bound_text_routes h JOIN relay_hosted.text_inventory i ON i.id=h.item
    LEFT JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(h.item,h.purchase_revision)
    WHERE h.admitted;

-- A consumed dispatch must still point to the active account head. The
-- stream proof and the capacity permit are not authority to use a new grant.
CREATE OR REPLACE FUNCTION relay_hosted.consume_local_account_send(origin text, supplier uuid, aid uuid)
    RETURNS boolean LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE expiry timestamptz;
BEGIN
    SELECT r.close_by INTO expiry FROM relay_hosted.text_requests r
        JOIN relay_hosted.text_purchase_attempts p ON p.attempt_id=r.attempt_id
        JOIN relay_hosted.current_text_routes h ON h.item=p.item AND h.account AND h.admitted
        JOIN relay_hosted.text_inventory i ON i.id=p.item
        JOIN relay_hosted.installations t ON t.id=h.installation_id
        WHERE t.public_origin=origin AND relay_hosted.account_endpoint_allowed(origin,i.base_url)
            AND i.local_source=supplier AND r.attempt_id=aid AND r.execution='dispatched'
            AND h.source_id=supplier AND NOT h.paused AND h.ready_until>statement_timestamp()
            AND NOT EXISTS(SELECT FROM relay_hosted.source_model_blocks b
                WHERE (b.installation_id,b.source_id,b.model)=(h.installation_id,h.source_id,h.model))
            AND relay_hosted.text_pool_model_enabled(i.scope_id,i.model);
    IF expiry IS NULL OR expiry<=clock_timestamp() THEN RETURN false; END IF;
    DELETE FROM relay_hosted.local_account_sends WHERE expires_at<=statement_timestamp();
    INSERT INTO relay_hosted.local_account_sends VALUES(aid,expiry) ON CONFLICT DO NOTHING;
    RETURN FOUND;
END $$;
