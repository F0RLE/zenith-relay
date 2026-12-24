-- Repeated quotes, claims and queue checks can reuse statement plans on
-- the worker connection. No decision or candidate list survives a call.
CREATE OR REPLACE FUNCTION relay_hosted.admitted_account_only(
    r relay_hosted.text_requests, o relay_hosted.text_offers, stamp timestamptz)
    RETURNS boolean LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
BEGIN
    RETURN (r).websocket_features IS NULL AND (r).cache_policy=0
        AND NOT EXISTS(SELECT FROM relay_hosted.text_pool_rotation_changes p
            WHERE (p.operation_id,p.scope_id)=((r).rotation_operation_id,(o).scope_id) AND p.mode<>'automatic')
        AND EXISTS(
            SELECT FROM relay_hosted.text_inventory i
            JOIN relay_hosted.text_inventory anchor ON anchor.id=(o).inventory_id AND anchor.wire_api=i.wire_api
            JOIN relay_hosted.text_model_rules m ON m.id=i.id AND m.admitted
            CROSS JOIN LATERAL (
                SELECT a.installation_id FROM relay_hosted.local_account_supply a
                WHERE a.item=i.id AND a.source_id=i.source_id AND a.configured
                UNION ALL
                SELECT g.installation_id FROM relay_hosted.service_control c
                JOIN relay_hosted.source_grant_capacity g ON g.installation_id=c.installation_id
                WHERE c.qualification_scope_ref=i.scope_id AND g.connection_id=i.source_id AND g.included
            ) member
            LEFT JOIN relay_hosted.source_serving v
                ON (v.installation_id,v.source_id)=(member.installation_id,i.source_id)
            WHERE i.scope_id=(o).scope_id AND i.model=(o).model
                AND (i.tokens_per_byte,i.overhead_tokens,i.close_after_s)
                    =((o).tokens_per_byte,(o).overhead_tokens,(o).close_after_s)
                AND i.max_input_bytes>=(o).max_input_bytes AND i.max_output_tokens>=(o).max_output_tokens
                AND i.valid_until>$3 AND i.inventory_epoch=coalesce(v.inventory_epoch,0)
                AND NOT coalesce(v.paused,false)
                AND NOT EXISTS(SELECT FROM relay_hosted.text_generation_blocks f WHERE f.item=i.id)
                AND NOT EXISTS(SELECT FROM relay_hosted.source_model_blocks b
                    WHERE (b.installation_id,b.source_id,b.model)=(member.installation_id,i.source_id,i.model)));
END $$;

-- The account-only veto still covers the whole model even when the
-- locked claim asks for the current supply of just one source.
CREATE OR REPLACE FUNCTION relay_hosted.authorized_text_request_supply(
    r relay_hosted.text_requests, o relay_hosted.text_offers, stamp timestamptz, target_source uuid)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog' AS $$
BEGIN
    RETURN QUERY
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
            AND relay_hosted.text_backup_budgeted(s.source_id)));
END $$;

-- Keep the heartbeat, capacity snapshot and quote in a single statement.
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
                    coalesce(u.slots,0)>=coalesce((m.policy->>'slots')::integer,1)) END AS state
        ) a
        WHERE a.state<>'blocked'
    ) q ON true;
    RETURN answer;
END $$;
