ALTER TABLE relay_hosted.text_completion_timings ADD COLUMN first_token_ms integer
    CHECK (first_token_ms IS NULL OR (generation_ms IS NOT NULL AND first_token_ms BETWEEN 0 AND elapsed_ms-generation_ms));

CREATE FUNCTION relay_hosted.capture_text_terminal(oid uuid,rid uuid,aid uuid,kind text,inputs bigint,cached bigint,outputs bigint,
    elapsed integer,generated_ms integer,generated_tokens bigint,cache jsonb,first_token integer)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE seen boolean:=true;
BEGIN
    IF kind='completed' AND first_token>=0 AND generated_ms BETWEEN 1 AND 30000
        AND elapsed BETWEEN generated_ms AND 90000 AND first_token<=elapsed-generated_ms THEN
        PERFORM FROM relay_hosted.text_requests r WHERE (r.id,r.attempt_id,r.offer_id)=(rid,aid,oid)
            AND r.claimed_at IS NOT NULL FOR NO KEY UPDATE;
        IF NOT FOUND THEN RETURN false; END IF;
        SELECT EXISTS(SELECT FROM relay_hosted.text_terminal_evidence e WHERE e.request_id=rid) INTO seen;
    END IF;
    IF NOT relay_hosted.capture_text_terminal(oid,rid,aid,kind,inputs,cached,outputs,elapsed,generated_ms,generated_tokens,cache)
    THEN RETURN false; END IF;
    IF NOT seen THEN
        UPDATE relay_hosted.text_completion_timings SET first_token_ms=first_token
        WHERE request_id=rid AND generation_ms IS NOT NULL;
    END IF;
    RETURN true;
END $$;

ALTER TABLE relay_hosted.usage_report_receipts
    ADD COLUMN generation_ms integer, ADD COLUMN generation_tokens bigint,
    ADD COLUMN generation_elapsed_ms integer, ADD COLUMN first_token_ms integer;

CREATE OR REPLACE FUNCTION relay_hosted.save_usage_report(space uuid,chosen smallint,width integer,anchor timestamptz)
RETURNS uuid LANGUAGE sql SET search_path=pg_catalog AS $$
    WITH bounds AS (
        SELECT anchor-width*interval '1 hour' AS start_at,
            CASE WHEN width=24 THEN 3600 ELSE 86400 END AS seconds
    ), population AS MATERIALIZED (
        SELECT r FROM relay_hosted.text_requests r,bounds b
        WHERE r.workspace_id=space AND r.started_at>=b.start_at AND r.started_at<anchor
        ORDER BY r.started_at DESC,r.id DESC LIMIT 8193
    ), saved AS (
        INSERT INTO relay_hosted.usage_reports(slot,workspace_id,as_of,hours)
            SELECT chosen,space,anchor,width WHERE (SELECT count(*) FROM population)<=8192
            RETURNING id
    ), receipts AS (
        INSERT INTO relay_hosted.usage_report_receipts(report_id,request_id,started_at,bucket,model,receipt,
            generation_ms,generation_tokens,generation_elapsed_ms,first_token_ms)
        SELECT s.id,(p.r).id,(p.r).started_at,floor(extract(epoch FROM (p.r).started_at-b.start_at)/b.seconds)::integer,
            x.receipt->>'model',x.receipt,t.generation_ms,t.generation_tokens,t.elapsed_ms,t.first_token_ms
        FROM saved s CROSS JOIN population p CROSS JOIN bounds b
        CROSS JOIN LATERAL (SELECT relay_hosted.usage_receipt(p.r) AS receipt OFFSET 0) x
        LEFT JOIN relay_hosted.text_completion_timings t ON t.request_id=(p.r).id AND (p.r).execution='completed'
            AND t.generation_ms IS NOT NULL AND t.observed_at>anchor-interval '720 hours' AND t.observed_at<anchor
    )
    SELECT id FROM saved
$$;

-- Raw sums keep ratios weighted and make coverage explicit across buckets.
CREATE FUNCTION relay_hosted.overview_activity(inputs numeric,outputs numeric,cached numeric,cache_inputs numeric,writes numeric,
    speed_samples bigint,generated numeric,generation numeric,elapsed numeric,first_samples bigint,first_ms numeric)
RETURNS jsonb LANGUAGE sql IMMUTABLE SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('input_tokens',inputs::text,'output_tokens',outputs::text,
        'cache_read_tokens',cached::text,'cache_input_tokens',cache_inputs::text,'cache_write_tokens',writes::text,
        'speed_samples',speed_samples::text,'generated_tokens',generated::text,'generation_ms',generation::text,'elapsed_ms',elapsed::text,
        'first_token_samples',first_samples::text,'first_token_ms',first_ms::text)
$$;

CREATE OR REPLACE FUNCTION relay_hosted.usage_report_metrics(report uuid,f relay_hosted.usage_filter)
RETURNS jsonb LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    WITH rows AS (
        SELECT r.*, (receipt->>'total_tokens')::numeric AS tokens,
            (receipt->>'input_tokens')::numeric AS inputs,(receipt->>'output_tokens')::numeric AS outputs,
            (receipt->>'cached_tokens')::numeric AS cached,
            (receipt->'cache_write_usage'->>'write_tokens')::numeric AS writes
        FROM relay_hosted.usage_report_rows(report,f) r
    ), measured AS (
        SELECT r.bucket,count(*) AS requests,count(tokens) AS token_samples,
            count(*) FILTER (WHERE r.receipt->>'usage_quality'='partial') AS partial_tokens,
            sum(tokens) AS tokens,
            sum((r.receipt->>'charge_micro_usd')::numeric
                - coalesce((r.receipt->'credit'->>'amount_micro_usd')::numeric,0))
                FILTER (WHERE r.receipt->>'wallet_receipt_id' IS NOT NULL) AS spend,
            count(*) FILTER (WHERE r.receipt->>'charge_micro_usd' IS NULL) AS unsettled,
            relay_hosted.overview_activity(
                sum(inputs) FILTER (WHERE tokens IS NOT NULL),sum(outputs) FILTER (WHERE tokens IS NOT NULL),
                sum(cached) FILTER (WHERE inputs IS NOT NULL),sum(inputs) FILTER (WHERE cached IS NOT NULL),sum(writes),
                count(generation_ms),sum(generation_tokens::numeric),sum(generation_ms),sum(generation_elapsed_ms),
                count(first_token_ms),sum(first_token_ms)) AS activity
        FROM rows r GROUP BY GROUPING SETS ((),(r.bucket))
    )
    SELECT jsonb_object_agg(coalesce(bucket,-1),jsonb_build_object(
        'requests',requests,'token_samples',token_samples,'partial_tokens',partial_tokens,
        'total_tokens',CASE WHEN requests=0 THEN '0' ELSE tokens::text END,
        'spend_micro_usd',coalesce(spend,0)::text,'unsettled',unsettled,'activity',activity))
    FROM measured
$$;

CREATE OR REPLACE FUNCTION relay_hosted.platform_usage_overview(hours integer,model_filter text,anchor timestamptz)
RETURNS jsonb LANGUAGE plpgsql STABLE SET search_path=pg_catalog AS $$
DECLARE start_at timestamptz; step_ms bigint; span_ms bigint; result jsonb;
    empty_bucket jsonb:='{"requests":"0","token_samples":"0","partial_tokens":"0","total_tokens":"0","spend_micro_usd":"0","unsettled":"0"}'
        ::jsonb||jsonb_build_object('activity',relay_hosted.overview_activity(NULL,NULL,NULL,NULL,NULL,0,NULL,NULL,NULL,0,NULL));
BEGIN
    IF hours=0 THEN
        SELECT date_trunc('milliseconds',min(r.started_at)) INTO start_at
            FROM relay_hosted.text_requests r WHERE r.started_at<anchor;
        start_at:=coalesce(start_at,anchor-interval '24 hours');
    ELSE
        start_at:=anchor-hours*interval '1 hour';
    END IF;
    span_ms:=(extract(epoch FROM anchor-start_at)*1000)::bigint;
    step_ms:=CASE hours WHEN 0 THEN (span_ms+29)/30 WHEN 24 THEN 3600000 ELSE 86400000 END;

    WITH rows AS (
        SELECT floor(extract(epoch FROM r.started_at-start_at)*1000/step_ms)::integer AS bucket,
            o.model,model_filter IS NULL OR o.model=model_filter COLLATE "C" AS picked,
            coalesce(l.input_tokens,r.input_tokens)::numeric AS inputs,
            coalesce(l.output_tokens,r.output_tokens)::numeric AS outputs,
            (CASE WHEN l.request_id IS NOT NULL THEN l.cached_tokens ELSE r.cached_tokens END)::numeric AS cached,
            (e.snapshot->>'write_tokens')::numeric AS writes,
            l.request_id IS NULL AND r.basis IS DISTINCT FROM 'provider_final'
                AND (r.input_tokens IS NOT NULL OR r.output_tokens IS NOT NULL) AS partial,
            r.closed_at IS NULL AS unsettled,
            coalesce(debit.amount_micro_usd,0)::numeric+coalesce(credit.amount_micro_usd,0) AS spend,
            t.generation_ms,t.generation_tokens,t.elapsed_ms,t.first_token_ms
        FROM relay_hosted.text_requests r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        LEFT JOIN relay_hosted.text_late_usage l ON l.request_id=r.id
        LEFT JOIN relay_hosted.journal_transactions j ON j.request_id=r.id AND j.operation_kind='request_close'
        LEFT JOIN relay_hosted.journal_postings debit ON debit.transaction_id=j.id AND debit.sequence=3
        LEFT JOIN relay_hosted.journal_transactions c ON c.request_id=r.id AND c.operation_kind='request_credit'
        LEFT JOIN relay_hosted.journal_postings credit ON credit.transaction_id=c.id AND credit.sequence=3
        LEFT JOIN relay_hosted.text_completion_timings t ON t.request_id=r.id AND r.execution='completed'
            AND t.generation_ms IS NOT NULL AND t.observed_at>anchor-interval '720 hours' AND t.observed_at<anchor
        LEFT JOIN relay_hosted.text_cache_evidence cache ON cache.request_id=r.id
        LEFT JOIN relay_hosted.text_terminal_cache_evidence final_cache ON final_cache.request_id=r.id
        LEFT JOIN relay_hosted.text_terminal_evidence terminal ON final_cache.request_id IS NOT NULL AND terminal.request_id=r.id
        CROSS JOIN LATERAL (SELECT CASE WHEN r.cache_policy=0 THEN cache.snapshot
            WHEN r.basis='provider_final' THEN final_cache.snapshot
            WHEN terminal.observed_at<r.close_by THEN coalesce(final_cache.snapshot,cache.snapshot)
            ELSE coalesce(cache.snapshot,final_cache.snapshot) END snapshot) e
        WHERE r.started_at>=start_at AND r.started_at<anchor
    ), grouped AS (
        SELECT bucket,model,count(*) FILTER (WHERE picked) AS requests,
            count(inputs+outputs) FILTER (WHERE picked) AS token_samples,
            count(*) FILTER (WHERE picked AND partial) AS partial_tokens,
            sum(inputs+outputs) FILTER (WHERE picked) AS tokens,
            coalesce(sum(spend) FILTER (WHERE picked),0) AS spend,
            count(*) FILTER (WHERE picked AND unsettled) AS unsettled,
            relay_hosted.overview_activity(
                sum(inputs) FILTER (WHERE picked AND outputs IS NOT NULL),sum(outputs) FILTER (WHERE picked AND inputs IS NOT NULL),
                sum(cached) FILTER (WHERE picked AND inputs IS NOT NULL),sum(inputs) FILTER (WHERE picked AND cached IS NOT NULL),
                sum(writes) FILTER (WHERE picked),
                count(generation_ms) FILTER (WHERE picked),sum(generation_tokens::numeric) FILTER (WHERE picked),
                sum(generation_ms) FILTER (WHERE picked),sum(elapsed_ms) FILTER (WHERE picked),
                count(first_token_ms) FILTER (WHERE picked),sum(first_token_ms) FILTER (WHERE picked)) AS activity
        FROM rows GROUP BY GROUPING SETS ((),(bucket),(model))
    ), payloads AS (
        SELECT jsonb_object_agg(coalesce(bucket,-1),jsonb_build_object(
            'requests',requests::text,'token_samples',token_samples::text,'partial_tokens',partial_tokens::text,
            'total_tokens',CASE WHEN requests=0 THEN '0' ELSE tokens::text END,
            'spend_micro_usd',spend::text,'unsettled',unsettled::text,'activity',activity)) AS stats
        FROM grouped WHERE model IS NULL
    ), choices AS (
        SELECT coalesce(jsonb_agg(model ORDER BY position) FILTER (WHERE position<=256),'[]') AS models,
            count(*)>256 AS more
        FROM (SELECT model,row_number() OVER (ORDER BY model) AS position
            FROM grouped WHERE model IS NOT NULL ORDER BY model LIMIT 257) m
    )
    SELECT jsonb_build_object('hours',hours,'model',model_filter,'currency','USD','precision',6,
        'from_ms',(extract(epoch FROM start_at)*1000)::bigint,'as_of_ms',(extract(epoch FROM anchor)*1000)::bigint,
        'step_ms',step_ms,'totals',p.stats->'-1','models',c.models,'more_models',c.more,
        'buckets',(SELECT jsonb_agg(coalesce(p.stats->i::text,empty_bucket) ORDER BY i)
            FROM generate_series(0,(span_ms-1)/step_ms) i))
    INTO result FROM payloads p CROSS JOIN choices c;
    RETURN result;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.capture_text_terminal(uuid,uuid,uuid,text,bigint,bigint,bigint,integer,integer,bigint,jsonb,integer),
    relay_hosted.overview_activity(numeric,numeric,numeric,numeric,numeric,bigint,numeric,numeric,numeric,bigint,numeric) FROM PUBLIC;
