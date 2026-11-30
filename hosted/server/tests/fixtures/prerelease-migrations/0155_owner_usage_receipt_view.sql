CREATE OR REPLACE FUNCTION relay_hosted.owner_request_page(origin text,tag bytea,width integer,lo_ms bigint,hi_ms bigint,
    f relay_hosted.owner_request_filter,before_id uuid,errors boolean)
RETURNS jsonb LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE stamp timestamptz:=date_trunc('milliseconds',statement_timestamp()); start_at timestamptz;
    end_at timestamptz; cursor_at timestamptz; now_ms bigint:=(extract(epoch FROM stamp)*1000)::bigint;
    diagnostic_filter boolean:=coalesce(f.stage,f.origin,f.category,f.severity,f.code) IS NOT NULL;
    result jsonb;
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    IF errors IS NULL OR (f.model IS NOT NULL AND f.model COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$')
        OR f.execution NOT IN ('reserved','dispatched','completed','incomplete','failed','uncertain')
        OR f.accounting NOT IN ('held','pending','settled','released')
        OR f.stage NOT IN ('dispatch','upstream_read','protocol_conversion','client_delivery','checkpoint','settlement','unknown')
        OR f.origin NOT IN ('relay','provider','account')
        OR f.category NOT IN ('policy','timeout','transport','protocol','cancellation','accounting','storage','unknown')
        OR f.severity NOT IN ('info','warning','error','critical')
        OR (f.code IS NOT NULL AND f.code COLLATE "C" !~ '^[a-z][a-z0-9_]{0,63}$') THEN
        RETURN '{"error":"invalid_filter"}';
    END IF;
    IF lo_ms IS NULL AND hi_ms IS NULL AND before_id IS NULL AND coalesce(width,168) IN (24,168,720) THEN
        lo_ms:=now_ms-coalesce(width,168)*3600000::bigint;
        hi_ms:=now_ms;
    ELSIF width IS NOT NULL OR lo_ms IS NULL OR hi_ms IS NULL OR NOT (0<lo_ms AND lo_ms<hi_ms AND hi_ms<=now_ms) THEN
        RETURN '{"error":"invalid_filter"}';
    END IF;
    start_at:=timestamptz '1970-01-01 00:00:00+00'+(lo_ms/1000)*interval '1 second'+(lo_ms%1000)*interval '1 millisecond';
    end_at:=timestamptz '1970-01-01 00:00:00+00'+(hi_ms/1000)*interval '1 second'+(hi_ms%1000)*interval '1 millisecond';
    IF before_id IS NOT NULL THEN
        SELECT r.started_at INTO cursor_at FROM relay_hosted.text_requests r
            WHERE r.id=before_id AND r.started_at>=start_at AND r.started_at<end_at;
        IF NOT FOUND THEN RETURN '{"error":"cursor_unavailable"}'; END IF;
    END IF;
    WITH selected AS MATERIALIZED (
        SELECT r.id,r.started_at,o.model,r.workspace_id,r.key_id,i.source_id,r.execution,r.accounting,
            c.amount_micro_usd AS credit, debit.id IS NOT NULL AS closed,r.charged,issue.codes,
            CASE WHEN l.request_id IS NOT NULL THEN l.input_tokens::numeric+l.output_tokens
                ELSE r.input_tokens::numeric+r.output_tokens END AS total_tokens
        FROM relay_hosted.text_requests r
        JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        LEFT JOIN relay_hosted.text_purchase_attempts a ON a.attempt_id=r.attempt_id
        LEFT JOIN relay_hosted.text_inventory i ON i.id=a.item
        LEFT JOIN relay_hosted.text_late_usage l ON l.request_id=r.id
        LEFT JOIN relay_hosted.journal_transactions debit ON debit.request_id=r.id AND debit.operation_kind='request_close'
        LEFT JOIN relay_hosted.journal_transactions j ON j.request_id=r.id AND j.operation_kind='request_credit'
        LEFT JOIN relay_hosted.journal_postings c ON c.transaction_id=j.id AND c.sequence=3
        CROSS JOIN LATERAL (SELECT relay_hosted.owner_request_issues(r.execution,r.basis,r.closed_at IS NOT NULL,
            l.request_id IS NOT NULL,r.basis='provider_partial' AND r.charged>l.valued_micro_usd AND j.id IS NULL) AS codes) issue
        WHERE r.started_at>=start_at AND r.started_at<end_at
            AND (cursor_at IS NULL OR (r.started_at,r.id)<(cursor_at,before_id))
            AND (f.model IS NULL OR o.model=f.model COLLATE "C")
            AND (f.workspace IS NULL OR r.workspace_id=f.workspace)
            AND (f.key_id IS NULL OR r.key_id=f.key_id)
            AND (f.source_id IS NULL OR i.source_id=f.source_id)
            AND (f.execution IS NULL OR r.execution=f.execution)
            AND (f.accounting IS NULL OR r.accounting=f.accounting)
            AND (NOT errors OR cardinality(issue.codes)>0)
            AND (NOT diagnostic_filter OR EXISTS(
                SELECT FROM relay_hosted.request_diagnostics d JOIN relay_hosted.request_diagnostic_kinds k USING(code)
                WHERE d.request_id=r.id AND d.expires_at>statement_timestamp() AND relay_hosted.request_diagnostic_matches(k,f)))
        ORDER BY r.started_at DESC,r.id DESC LIMIT 33
    ), numbered AS (
        SELECT s.*,row_number() OVER (ORDER BY s.started_at DESC,s.id DESC) AS position FROM selected s
    )
    SELECT jsonb_build_object('version',1,'from_ms',lo_ms,'to_ms',hi_ms,'as_of_ms',now_ms,'errors',errors,
        'items',coalesce(jsonb_agg(jsonb_build_object(
            'request_id',n.id,'started_at_ms',floor(extract(epoch FROM n.started_at)*1000)::bigint,
            'model',n.model,'workspace_id',n.workspace_id,'key_id',n.key_id,'source_id',n.source_id,
            'key_name',key.label,'total_tokens',n.total_tokens::text,'elapsed_ms',timing.elapsed_ms,'first_token_ms',timing.first_token_ms,
            'execution',n.execution,'accounting',n.accounting,'issues',n.codes,
            'posted_micro_usd',CASE WHEN n.closed THEN (n.charged+coalesce(n.credit,0))::text END,
            'diagnostic',(SELECT relay_hosted.request_diagnostic_payload(d,k)
                FROM relay_hosted.request_diagnostics d JOIN relay_hosted.request_diagnostic_kinds k USING(code)
                WHERE d.request_id=n.id AND d.expires_at>statement_timestamp() AND relay_hosted.request_diagnostic_matches(k,f)
                ORDER BY d.sequence DESC LIMIT 1)
        ) ORDER BY n.position) FILTER (WHERE n.position<=32),'[]'),
        'next_before',CASE WHEN count(*)>32 THEN min(n.id::text) FILTER (WHERE n.position=32) END)
    INTO result FROM numbered n
    LEFT JOIN relay_hosted.customer_keys key ON (key.id,key.workspace_id)=(n.key_id,n.workspace_id)
    LEFT JOIN relay_hosted.text_completion_timings timing ON timing.request_id=n.id AND n.execution='completed'
        AND timing.observed_at>statement_timestamp()-CASE WHEN timing.generation_ms IS NULL THEN interval '168 hours' ELSE interval '720 hours' END;
    RETURN result;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.owner_request_detail(origin text,tag bytea,target uuid)
RETURNS jsonb LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE result jsonb;
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    SELECT jsonb_build_object(
        'version',1,'as_of_ms',floor(extract(epoch FROM statement_timestamp())*1000)::bigint,
        'receipt',relay_hosted.usage_receipt(r),'workspace_id',r.workspace_id,'streaming',r.streaming,
        'key_name',key.label,'first_token_ms',timing.first_token_ms,
        'protocol',coalesce(anchor.wire_api,'responses'),
        'issues',relay_hosted.owner_request_issues(r.execution,r.basis,r.closed_at IS NOT NULL,
            l.request_id IS NOT NULL,r.basis='provider_partial' AND r.charged>l.valued_micro_usd AND j.id IS NULL),
        'attempt',CASE WHEN r.claimed_at IS NOT NULL THEN jsonb_build_object(
            'id',r.attempt_id,'source_id',i.source_id,'purchase_revision',a.rate_revision::text,
            'valued_micro_usd',v.valued_micro_usd::text,'terminal',t.outcome)
            || CASE WHEN a.backup_policy_revision IS NULL THEN '{}'::jsonb ELSE jsonb_build_object(
                'backup',jsonb_build_object('policy_revision',a.backup_policy_revision::text,'observations',(
                    SELECT jsonb_agg(e.row->'observation' ORDER BY e.position)
                    FROM jsonb_array_elements(a.backup_exhaustion) WITH ORDINALITY e(row,position)
                ))) END END,
        'timeline',(SELECT jsonb_agg(jsonb_build_object('event',e.kind,
            'at_ms',floor(extract(epoch FROM e.at)*1000)::bigint) ORDER BY e.at,e.position)
            FROM (VALUES (1,'reserved',r.started_at),(2,'dispatch_permitted',r.claimed_at),
                (3,'terminal_observed',t.observed_at),(4,'terminal_applied',t.applied_at),
                (5,'hold_closed',r.closed_at),(6,'late_usage',l.observed_at),
                (7,'credit_posted',j.created_at)) e(position,kind,at) WHERE e.at IS NOT NULL),
        'diagnostics',coalesce(d.events,'[]'),
        'diagnostic_coverage',CASE WHEN d.events IS NULL THEN 'unavailable' ELSE 'partial' END
    ) INTO result FROM relay_hosted.text_requests r
    JOIN relay_hosted.text_offers o ON o.id=r.offer_id
    LEFT JOIN relay_hosted.customer_keys key ON (key.id,key.workspace_id)=(r.key_id,r.workspace_id)
    LEFT JOIN relay_hosted.text_completion_timings timing ON timing.request_id=r.id AND r.execution='completed'
        AND timing.first_token_ms IS NOT NULL AND timing.observed_at>statement_timestamp()-interval '720 hours'
    LEFT JOIN relay_hosted.text_inventory anchor ON anchor.id=o.inventory_id
    LEFT JOIN relay_hosted.text_purchase_attempts a ON a.attempt_id=r.attempt_id
    LEFT JOIN relay_hosted.text_inventory i ON i.id=a.item
    LEFT JOIN relay_hosted.text_purchase_results v ON v.attempt_id=r.attempt_id
    LEFT JOIN relay_hosted.text_terminal_evidence t ON t.request_id=r.id
    LEFT JOIN relay_hosted.text_late_usage l ON l.request_id=r.id
    LEFT JOIN relay_hosted.journal_transactions j ON j.request_id=r.id AND j.operation_kind='request_credit'
    LEFT JOIN LATERAL (
        SELECT jsonb_agg(relay_hosted.request_diagnostic_payload(d,k) ORDER BY d.sequence) AS events
        FROM relay_hosted.request_diagnostics d JOIN relay_hosted.request_diagnostic_kinds k USING(code)
        WHERE d.request_id=r.id AND d.expires_at>statement_timestamp()
    ) d ON true WHERE r.id=target;
    RETURN coalesce(result,'{"error":"not_found"}');
END $$;
