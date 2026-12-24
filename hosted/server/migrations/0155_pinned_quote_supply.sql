-- A plain JSON Responses hold can reuse the static intersection that was
-- computed at reservation. Match the entire set, not just the offer or
-- cache slot. The existing generation clock and shortest lease bound it.
-- A targeted claim (or a full claim due to a cooling supplier) must always
-- read live supply. In particular, never use the cache to set its ceiling.
CREATE FUNCTION relay_hosted.text_offer_supply(
    r relay_hosted.text_requests, o relay_hosted.text_offers, stamp timestamptz, target_source uuid)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog' AS $$
BEGIN
    IF target_source IS NULL AND r.supply_set_id IS NOT NULL AND r.offer_id=o.id
        AND NOT r.streaming AND r.cache_policy=0 AND r.websocket_features IS NULL
        AND EXISTS(SELECT FROM relay_hosted.current_text_supply_ref(o.id,false) c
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
REVOKE ALL ON FUNCTION relay_hosted.text_offer_supply(
    relay_hosted.text_requests,relay_hosted.text_offers,timestamptz,uuid) FROM PUBLIC;

-- Only the static intersection is shared. Re-evaluate the current key,
-- account-only rule, quota, consent and transport on either path.
CREATE OR REPLACE FUNCTION relay_hosted.authorized_text_request_supply(
    r relay_hosted.text_requests, o relay_hosted.text_offers, stamp timestamptz, target_source uuid)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE sql STABLE SET search_path TO 'pg_catalog' AS $$
    WITH policy AS MATERIALIZED (
        SELECT p.primary_kind,p.backup_sources,control.installation_id,
            (r).account_only OR relay_hosted.automatic_account_only(r,o,$3) AS account_only
        FROM relay_hosted.service_control control
        LEFT JOIN LATERAL relay_hosted.current_text_supply_policy((o).scope_id,(o).model) p ON true
        WHERE control.qualification_scope_ref=(o).scope_id
            AND coalesce(p.revision,0)=(r).supply_policy_revision
            AND relay_hosted.text_pool_model_enabled((o).scope_id,(o).model)
            AND relay_hosted.key_allows_model((r).key_id,(o).model)
            AND CASE WHEN p.primary_kind='subscription' THEN (r).websocket_features IS NULL
                AND cardinality(p.backup_sources)>0
                AND relay_hosted.text_subscription_exhaustion((o).id,(r).streaming,$3) IS NOT NULL ELSE true END
    )
    SELECT s.* FROM policy p CROSS JOIN LATERAL relay_hosted.text_offer_supply(r,o,stamp,target_source) s
    LEFT JOIN relay_hosted.source_grant_capacity g
        ON (g.installation_id,g.connection_id)=(p.installation_id,s.source_id) AND g.included
    WHERE (g.connection_id IS NULL OR (
        NOT EXISTS(SELECT FROM relay_hosted.source_grant_quota quota
            WHERE (quota.installation_id,quota.connection_id,quota.provider_revision)
                =(p.installation_id,s.source_id,s.provider_revision)
              AND greatest(quota.blocked_until_ms,
                (quota.model_deadlines->lower(s.model COLLATE "C")->>'blocked')::bigint)>extract(epoch FROM $3)*1000)
        AND (g.plan_connector IS NULL OR (relay_hosted.subscription_model(g.plan_connector,s.model)
            AND EXISTS(SELECT FROM relay_hosted.web_source_intakes w
                WHERE (w.installation_id,w.source_id,w.endpoint,w.plan_connector)=
                    (g.installation_id,g.connection_id,s.base_url,g.plan_connector)
                  AND w.committed_at IS NOT NULL AND w.edit_target IS NULL)))
        AND (r).websocket_features IS NULL AND (r).cache_policy=0 AND NOT s.uses_proxy
        AND EXISTS(SELECT FROM relay_hosted.text_purchase_rates price
            WHERE (price.item,price.revision)=(s.id,s.rate_revision)
            AND relay_hosted.text_terms_fit('{"input":0,"cached":0,"output":0,"short":0,"long":0}',
                relay_hosted.text_purchase_terms(price)))))
        AND (NOT p.account_only OR g.connection_id IS NOT NULL OR EXISTS(
            SELECT FROM relay_hosted.local_account_supply a WHERE a.item=s.id AND a.configured))
        AND NOT EXISTS(SELECT FROM relay_hosted.gemini_continuation_inputs c
            WHERE c.request_id=(r).id AND (c.item<>s.id OR NOT EXISTS(
                SELECT FROM relay_hosted.gemini_continuation_bindings b
                WHERE (b.parent_id,b.key_id)=(c.parent_id,(r).key_id) AND NOT b.ambiguous AND b.expires_at>$3)))
        AND ((r).websocket_features IS NOT NULL OR NOT (r).streaming OR relay_hosted.text_stream_available(s.id))
        AND (coalesce(p.primary_kind,'api')='api' OR (s.source_id=ANY(p.backup_sources)
            AND (s.input_rate<=(o).input_rate AND s.cached_rate<=(o).cached_rate AND s.output_rate<=(o).output_rate)
            AND relay_hosted.text_backup_budgeted(s.source_id)))
$$;
