-- Ordering and occupancy are scoped to a fresh quote. Neither replaces the
-- locked claim. A heartbeat still carries no inventory or prices.
CREATE OR REPLACE FUNCTION relay_hosted.request_text_candidates(origin text, rid uuid, aid uuid, kid uuid, tag bytea) RETURNS jsonb
    LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
    WITH waiting AS MATERIALIZED (
        SELECT r.* FROM relay_hosted.text_requests r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        JOIN relay_hosted.text_model_rules rule ON rule.id=o.inventory_id AND rule.enabled AND o.revision>=rule.first_live_revision
        JOIN relay_hosted.service_control s ON s.qualification_scope_ref=o.scope_id AND s.admission_epoch=r.authority_epoch
        JOIN relay_hosted.customer_keys k ON k.id=r.key_id
        WHERE (r.id,r.attempt_id,r.key_id,r.send_tag)=($2,$3,$4,$5) AND r.execution='reserved' AND r.claim_by>statement_timestamp()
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
        -- Only evaluated for multi-slot account quotes. The partial active-send
        -- index excludes history. All model aliases share one physical count.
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
        -- Only on a contested recheck with one possible route. Otherwise an
        -- earlier waiter can lose the local slot to a later request, which
        -- PostgreSQL must then refuse. Never run this once per supplier.
        'preceded',CASE WHEN c.live AND NOT c.busy AND cardinality(q.ready)=1
            AND EXISTS (SELECT FROM relay_hosted.text_requests t
                WHERE t.execution='reserved' AND t.dispatch_wait_until>statement_timestamp() AND t.id<>r.id)
            THEN relay_hosted.text_dispatch_preceded($1,r,q.ready[1],control.installation_id,statement_timestamp())
            ELSE false END,
        'items',coalesce(q.items,'[]'::jsonb))
    FROM waiting r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
    JOIN relay_hosted.service_control control ON control.qualification_scope_ref=o.scope_id
    LEFT JOIN relay_hosted.text_pool_rotation_changes p ON (p.operation_id,p.scope_id)=(r.rotation_operation_id,o.scope_id)
    CROSS JOIN capacity c
    LEFT JOIN LATERAL (
        SELECT jsonb_agg(jsonb_build_object('item',i.id,'source',i.source_id,'model',i.model,'endpoint',i.base_url,
            'provider_revision',i.provider_revision,'proxy_revision',i.proxy_revision,'uses_proxy',i.uses_proxy,
            'direct_ipv4',host(i.direct_ipv4),'input_bytes',o.max_input_bytes,
            'rate_revision',i.rate_revision,'cost',v.cost,'busy',a.state='busy','priority',i.priority)
            || CASE WHEN m.capacity_key IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('account',
                m.policy||jsonb_build_object('physical',m.capacity_key,'occupied',
                    CASE WHEN (m.policy->>'slots')::integer>1 AND a.state='ready'
                        THEN coalesce((SELECT slots FROM occupied WHERE capacity_key=m.capacity_key),0)
                        ELSE 0 END)) END ORDER BY i.id) AS items,
            array_agg(i.source_id) FILTER (WHERE a.state='ready') AS ready
        FROM (
            SELECT b AS binding,b.*,CASE p.mode
                WHEN 'round_robin' THEN -coalesce(array_position(p.member_order,b.source_id),129)
                WHEN 'failover' THEN
                    -(row_number() OVER (ORDER BY array_position(p.member_order,b.source_id) NULLS LAST,b.source_id))::integer
                ELSE 0 END AS priority
            FROM relay_hosted.text_request_api_supply(r,o,statement_timestamp()) b
            WHERE NOT (c.busy AND c.live)
        ) i
        LEFT JOIN relay_hosted.local_account_supply l ON (l.item,l.source_id)=(i.id,i.source_id)
        LEFT JOIN relay_hosted.local_account_sources s ON s.source_id=l.source_id
        LEFT JOIN relay_hosted.local_account_rotation m ON (m.scope_id,m.capacity_key)=(o.scope_id,s.capacity_key)
            AND (m.routes->>i.model)::uuid=i.source_id
        CROSS JOIN LATERAL (SELECT relay_hosted.text_request_purchase_bound(i.binding,r,statement_timestamp()) cost) v
        CROSS JOIN LATERAL (SELECT relay_hosted.text_source_state(i.source_id,i.model,v.cost,clock_timestamp()) state) a
        WHERE a.state<>'blocked'
    ) q ON true
$$;
