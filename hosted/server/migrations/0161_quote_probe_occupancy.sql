-- The private state helper takes total occupancy, including probes. Both
-- callers still check route waits before reporting busy, then purchase caps.
CREATE OR REPLACE FUNCTION relay_hosted.text_state_at_capacity(
    src uuid, model_id text, cost bigint, stamp timestamptz, at_capacity boolean)
    RETURNS text LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
BEGIN
    RETURN CASE
    WHEN EXISTS(SELECT FROM relay_hosted.text_route_waits w WHERE (w.source_id,w.model)=(src,model_id) AND w.not_before>stamp)
        THEN 'blocked'
    WHEN at_capacity THEN 'busy'
    WHEN EXISTS (
        SELECT FROM (SELECT c.limit_micro_usd FROM relay_hosted.text_purchase_limit_changes c
            WHERE c.source_id=src ORDER BY c.revision DESC LIMIT 1) cap
        LEFT JOIN relay_hosted.text_purchase_periods m ON m.source_id=src
            AND m.month_utc=date_trunc('month',stamp AT TIME ZONE 'UTC')::date
        WHERE cap.limit_micro_usd IS NOT NULL AND (
            coalesce(m.unpriced,false) OR coalesce(m.accounted_micro_usd+m.outstanding_micro_usd,0)+cost>cap.limit_micro_usd)
    ) THEN 'blocked'
    ELSE 'ready' END;
END $$;

-- The two locked claim checks and sources without an explicit physical
-- policy always read live occupancy, independently of the quote snapshot.
CREATE OR REPLACE FUNCTION relay_hosted.text_source_state(src uuid, model_id text, cost bigint, stamp timestamptz)
    RETURNS text LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
BEGIN
    RETURN relay_hosted.text_state_at_capacity(src,model_id,cost,stamp,
        relay_hosted.text_capacity_busy(src) OR relay_hosted.text_probe_in_flight(src));
END $$;

-- A possible lease is not proof of a busy source. Use the two partial
-- indexes to rule out absent leases in the quote snapshot. Resolve any
-- possible match with the same predicate as the claim, including completed
-- checks, finished jobs, superseded leases and expiry at the current clock.
CREATE OR REPLACE FUNCTION relay_hosted.request_text_candidates(
    origin text, rid uuid, aid uuid, kid uuid, tag bytea)
    RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE answer jsonb;
BEGIN
    WITH waiting AS MATERIALIZED (
        SELECT r.* FROM relay_hosted.text_requests r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        JOIN relay_hosted.text_model_rules rule ON rule.id=o.inventory_id AND rule.enabled AND o.revision>=rule.first_live_revision
        JOIN relay_hosted.service_control s ON s.qualification_scope_ref=o.scope_id AND s.admission_epoch=r.authority_epoch
        JOIN relay_hosted.customer_keys k ON k.id=r.key_id
        WHERE (r.id,r.attempt_id,r.key_id,r.send_tag)=($2,$3,$4,$5)
            AND r.execution='reserved' AND r.claim_by>statement_timestamp()
            AND relay_hosted.qualified_key_workspace($1,k.id,k.verifier)=r.workspace_id
            AND relay_hosted.key_allows_model(k.id,o.model)
    ), heartbeat AS (
        UPDATE relay_hosted.text_requests r SET dispatch_wait_until=least(w.claim_by,statement_timestamp()+interval '1 second')
        FROM waiting w WHERE r.id=w.id AND r.execution='reserved'
            AND (r.dispatch_wait_until IS NULL OR r.dispatch_wait_until<=statement_timestamp()+interval '500 milliseconds')
        RETURNING r.dispatch_wait_until
    ), capacity AS MATERIALIZED (
        SELECT relay_hosted.text_workspace_dispatch_full(w.workspace_id) AS busy,
            (w.dispatch_wait_until>statement_timestamp()) IS TRUE AS live,
            coalesce((SELECT dispatch_wait_until FROM heartbeat),w.dispatch_wait_until) AS live_until
        FROM waiting w
    ), occupied AS MATERIALIZED (
        SELECT s.capacity_key,count(*) AS slots
        FROM relay_hosted.text_requests t JOIN relay_hosted.text_offers o ON o.id=t.offer_id
        LEFT JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
        LEFT JOIN relay_hosted.text_inventory i ON i.id=a.item
        JOIN relay_hosted.local_account_sources s ON s.source_id=coalesce(i.source_id,o.source_id)
        WHERE t.closed_at IS NULL AND t.execution IN ('dispatched','uncertain') AND s.capacity_key IS NOT NULL
        GROUP BY s.capacity_key
    )
    SELECT jsonb_build_object('scope',o.scope_id,'mode',coalesce(p.mode,'automatic'),
        'workspace_busy',c.busy,'deferred',c.busy AND c.live,
        'started_us',(extract(epoch FROM r.started_at)*1000000)::bigint,
        'live_ms',floor(extract(epoch FROM c.live_until-statement_timestamp())*1000)::integer,
        'preceded',CASE WHEN c.live AND NOT c.busy AND cardinality(q.ready)=1
            AND EXISTS (SELECT FROM relay_hosted.text_requests t
                WHERE t.execution='reserved' AND t.dispatch_wait_until>statement_timestamp() AND t.id<>r.id)
            THEN relay_hosted.text_dispatch_preceded($1,r,q.ready[1],control.installation_id,statement_timestamp())
            ELSE false END,
        'items',coalesce(q.items,'[]'::jsonb)) INTO answer
    FROM waiting r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
    JOIN relay_hosted.service_control control ON control.qualification_scope_ref=o.scope_id
    LEFT JOIN relay_hosted.text_pool_rotation_changes p ON (p.operation_id,p.scope_id)=(r.rotation_operation_id,o.scope_id)
    CROSS JOIN capacity c
    LEFT JOIN LATERAL (
        WITH transport AS MATERIALIZED (
            SELECT r.websocket_features IS NULL AND r.cache_policy=0 AND r.output_bound>0
                AND EXISTS(SELECT FROM relay_hosted.text_inventory anchor
                    WHERE anchor.id=o.inventory_id AND anchor.wire_api='responses')
                AND NOT EXISTS(SELECT FROM relay_hosted.gemini_cache_inputs x WHERE x.request_id=r.id)
                AS plain_http
        ), priced AS MATERIALIZED (
            SELECT b AS binding,b.id,b.source_id,b.model,
                CASE WHEN t.item IS NOT NULL THEN relay_hosted.text_cache_purchase_bound(
                        b,r.workspace_id,r.streaming,r.input_bound,r.output_bound,r.cache_policy,statement_timestamp())
                    ELSE relay_hosted.text_request_purchase_bound(b,r,statement_timestamp()) END AS cost,
                CASE p.mode
                    WHEN 'round_robin' THEN -coalesce(array_position(p.member_order,b.source_id),129)
                    WHEN 'failover' THEN
                        -(row_number() OVER (ORDER BY array_position(p.member_order,b.source_id) NULLS LAST,b.source_id))::integer
                    ELSE 0 END AS priority
            FROM relay_hosted.text_request_api_supply(r,o,statement_timestamp()) b
            CROSS JOIN transport h
            LEFT JOIN relay_hosted.text_purchase_rates t
                ON h.plain_http AND b.base_url NOT LIKE '%/v1/messages' AND t.context_bands='[]'
                AND (t.item,t.revision)=(b.id,b.rate_revision)
                AND (t.input_rate,t.cached_rate,t.output_rate)=(b.input_rate,b.cached_rate,b.output_rate)
            WHERE NOT (c.busy AND c.live)
        )
        SELECT jsonb_agg(relay_hosted.text_quote_item(
                i.binding,o.max_input_bytes,i.cost,a.state='busy',i.priority,
                g.connection_id IS NOT NULL,g.included,g.plan_connector::text,m.capacity_key,m.policy,
                CASE WHEN (m.policy->>'slots')::integer>1 AND a.state='ready'
                    THEN coalesce(u.slots,0) ELSE 0 END) ORDER BY i.id) AS items,
            array_agg(i.source_id) FILTER (WHERE a.state='ready') AS ready
        FROM priced i
        LEFT JOIN relay_hosted.source_grant_capacity g
            ON (g.installation_id,g.connection_id)=(control.installation_id,i.source_id)
        LEFT JOIN relay_hosted.local_account_supply l ON (l.item,l.source_id)=(i.id,i.source_id)
        LEFT JOIN relay_hosted.local_account_sources s ON s.source_id=l.source_id
        LEFT JOIN relay_hosted.local_account_rotation m ON (m.scope_id,m.capacity_key)=(o.scope_id,s.capacity_key)
            AND (m.routes->>i.model)::uuid=i.source_id
        LEFT JOIN occupied u ON u.capacity_key=m.capacity_key
        CROSS JOIN LATERAL (
            SELECT CASE WHEN m.capacity_key IS NULL
                THEN relay_hosted.text_source_state(i.source_id,i.model,i.cost,clock_timestamp())
                ELSE relay_hosted.text_state_at_capacity(i.source_id,i.model,i.cost,clock_timestamp(),
                    coalesce(u.slots,0)>=coalesce((m.policy->>'slots')::integer,1)
                    OR CASE WHEN EXISTS(SELECT FROM relay_hosted.text_check_attempts j
                            WHERE j.source_id=i.source_id AND j.claimed AND j.expires_at>statement_timestamp())
                        OR EXISTS(SELECT FROM relay_hosted.source_probe_attempts v
                            WHERE v.source_id=i.source_id AND v.finished_at IS NULL)
                        THEN relay_hosted.text_probe_in_flight(i.source_id) ELSE false END) END AS state
        ) a
        WHERE a.state<>'blocked'
    ) q ON true;
    RETURN answer;
END $$;
