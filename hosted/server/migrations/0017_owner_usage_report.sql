CREATE OR REPLACE FUNCTION relay_hosted.owner_request_page(origin text, tag bytea, width integer, lo_ms bigint, hi_ms bigint, f relay_hosted.owner_request_filter, before_id uuid, errors boolean) RETURNS jsonb
    LANGUAGE plpgsql STABLE SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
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
    IF lo_ms IS NULL AND hi_ms IS NULL AND before_id IS NULL AND coalesce(width,168) IN (0,24,168,720) THEN
        IF width=0 THEN
            SELECT floor(extract(epoch FROM min(r.started_at))*1000)::bigint INTO lo_ms
                FROM relay_hosted.text_requests r WHERE r.started_at<stamp;
            lo_ms:=greatest(1,coalesce(lo_ms,now_ms-86400000));
        ELSE
            lo_ms:=now_ms-coalesce(width,168)*3600000::bigint;
        END IF;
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

    -- Let the cursor page use the history index independently of the first page's aggregate.
    WITH matching AS NOT MATERIALIZED (
        SELECT r.id,r.started_at,o.model,r.workspace_id,r.key_id,i.source_id,i.source_label,r.execution,r.accounting,
            r.cache_policy,r.basis,r.close_by,r.closed_at,issue.codes,
            CASE WHEN debit.id IS NOT NULL THEN r.charged+coalesce(c.amount_micro_usd,0) END AS posted,
            coalesce(l.input_tokens,r.input_tokens)::numeric AS inputs,
            coalesce(l.output_tokens,r.output_tokens)::numeric AS outputs,
            (CASE WHEN l.request_id IS NOT NULL THEN l.cached_tokens ELSE r.cached_tokens END)::numeric AS cached,
            l.request_id IS NULL AND r.basis IS DISTINCT FROM 'provider_final'
                AND (r.input_tokens IS NOT NULL OR r.output_tokens IS NOT NULL) AS partial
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
            AND (f.model IS NULL OR o.model=f.model COLLATE "C")
            AND (f.workspace IS NULL OR r.workspace_id=f.workspace)
            AND (f.key_id IS NULL OR r.key_id=f.key_id)
            AND (f.source_id IS NULL OR i.source_id=f.source_id)
            AND (f.execution IS NULL OR r.execution=f.execution)
            AND (f.accounting IS NULL OR r.accounting=f.accounting)
            AND (NOT errors OR cardinality(issue.codes)>0)
            AND (NOT diagnostic_filter OR EXISTS(
                SELECT FROM relay_hosted.request_diagnostics d JOIN relay_hosted.request_diagnostic_kinds k USING(code)
                WHERE d.request_id=r.id AND d.expires_at>stamp AND relay_hosted.request_diagnostic_matches(k,f)))
    ), numbered AS (
        SELECT p.*,row_number() OVER (ORDER BY p.started_at DESC,p.id DESC) AS position
        FROM (SELECT * FROM matching m WHERE cursor_at IS NULL OR (m.started_at,m.id)<(cursor_at,before_id)
            ORDER BY m.started_at DESC,m.id DESC LIMIT 33) p
    )
    SELECT jsonb_build_object('version',1,'from_ms',lo_ms,'to_ms',hi_ms,'as_of_ms',now_ms,'errors',errors,
        'items',coalesce(jsonb_agg(jsonb_build_object(
            'request_id',n.id,'started_at_ms',floor(extract(epoch FROM n.started_at)*1000)::bigint,
            'model',n.model,'workspace_id',n.workspace_id,'key_id',n.key_id,'source_id',n.source_id,
            'source_name',n.source_label,'key_name',key.label,'total_tokens',(n.inputs+n.outputs)::text,
            'elapsed_ms',timing.elapsed_ms,'first_token_ms',timing.first_token_ms,
            'generation_tokens_per_second',round(timing.generation_tokens*1000/timing.generation_ms::numeric,2),
            'execution',n.execution,'accounting',n.accounting,'issues',n.codes,'posted_micro_usd',n.posted::text,
            'diagnostic',(SELECT relay_hosted.request_diagnostic_payload(d,k)
                FROM relay_hosted.request_diagnostics d JOIN relay_hosted.request_diagnostic_kinds k USING(code)
                WHERE d.request_id=n.id AND d.expires_at>stamp AND relay_hosted.request_diagnostic_matches(k,f)
                ORDER BY d.sequence DESC LIMIT 1)
        ) ORDER BY n.position) FILTER (WHERE n.position<=32),'[]'),
        'next_before',CASE WHEN count(*)>32 THEN min(n.id::text) FILTER (WHERE n.position=32) END,
        'totals',CASE WHEN before_id IS NULL THEN (
            SELECT jsonb_build_object(
                'requests',count(*)::text,
                'completed',(count(*) FILTER (WHERE m.execution='completed'))::text,
                'finished',(count(*) FILTER (WHERE m.execution NOT IN ('reserved','dispatched')))::text,
                'token_samples',count(m.inputs+m.outputs)::text,
                'partial_tokens',(count(*) FILTER (WHERE m.partial))::text,
                'total_tokens',CASE WHEN count(*)=0 THEN '0' ELSE sum(m.inputs+m.outputs)::text END,
                'spend_micro_usd',coalesce(sum(m.posted::numeric),0)::text,
                'unsettled',(count(*) FILTER (WHERE m.closed_at IS NULL))::text,
                'activity',relay_hosted.overview_activity(
                    sum(m.inputs) FILTER (WHERE m.outputs IS NOT NULL),sum(m.outputs) FILTER (WHERE m.inputs IS NOT NULL),
                    sum(m.cached) FILTER (WHERE m.inputs IS NOT NULL),sum(m.inputs) FILTER (WHERE m.cached IS NOT NULL),
                    sum((e.snapshot->>'write_tokens')::numeric),
                    count(t.generation_ms),sum(t.generation_tokens::numeric),sum(t.generation_ms),sum(t.elapsed_ms),
                    count(t.first_token_ms),sum(t.first_token_ms)))
            FROM matching m
            LEFT JOIN relay_hosted.text_completion_timings t ON t.request_id=m.id AND m.execution='completed'
                AND t.generation_ms IS NOT NULL AND t.observed_at>stamp-interval '720 hours' AND t.observed_at<stamp
            LEFT JOIN relay_hosted.text_cache_evidence cache ON cache.request_id=m.id
            LEFT JOIN relay_hosted.text_terminal_cache_evidence final_cache ON final_cache.request_id=m.id
            LEFT JOIN relay_hosted.text_terminal_evidence terminal ON final_cache.request_id IS NOT NULL AND terminal.request_id=m.id
            CROSS JOIN LATERAL (SELECT CASE WHEN m.cache_policy=0 THEN cache.snapshot
                WHEN m.basis='provider_final' THEN final_cache.snapshot
                WHEN terminal.observed_at<m.close_by THEN coalesce(final_cache.snapshot,cache.snapshot)
                ELSE coalesce(cache.snapshot,final_cache.snapshot) END snapshot) e
        ) END,
        'choices',CASE WHEN before_id IS NULL THEN jsonb_build_object(
            'models',(SELECT coalesce(jsonb_agg(x.model ORDER BY x.model COLLATE "C"),'[]') FROM (
                SELECT DISTINCT o.model COLLATE "C" AS model FROM relay_hosted.text_offers o ORDER BY model LIMIT 256) x),
            'sources',(SELECT coalesce(jsonb_agg(jsonb_build_object('id',x.source_id,'name',x.source_label)
                ORDER BY x.source_id),'[]') FROM (
                SELECT DISTINCT ON (i.source_id) i.source_id,i.source_label FROM relay_hosted.text_inventory i
                ORDER BY i.source_id,i.checked_at DESC,i.id DESC LIMIT 256) x)
        ) END)
    INTO result FROM numbered n
    LEFT JOIN relay_hosted.customer_keys key ON (key.id,key.workspace_id)=(n.key_id,n.workspace_id)
    LEFT JOIN relay_hosted.text_completion_timings timing ON timing.request_id=n.id AND n.execution='completed'
        AND timing.observed_at>stamp-CASE WHEN timing.generation_ms IS NULL THEN interval '168 hours' ELSE interval '720 hours' END;
    RETURN result;
END $$;
