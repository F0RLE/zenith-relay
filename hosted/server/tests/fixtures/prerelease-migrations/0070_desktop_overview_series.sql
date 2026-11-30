CREATE FUNCTION relay_hosted.device_overview_series(origin text,iid uuid,device uuid,proof bytea,hours integer)
RETURNS jsonb LANGUAGE plpgsql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ctx jsonb; result jsonb;
    stamp timestamptz:=date_trunc('milliseconds',statement_timestamp());
    start_at timestamptz; width_hours integer; step interval;
BEGIN
    ctx:=relay_hosted.device_read_context(origin,iid,device,proof,'overview.read');
    IF ctx IS NULL THEN RETURN NULL; END IF;
    IF hours NOT IN (24,168,720) THEN RETURN '{"error":"invalid_filter"}'; END IF;
    start_at:=stamp-hours*interval '1 hour';
    width_hours:=CASE WHEN hours=24 THEN 1 ELSE 24 END;
    step:=width_hours*interval '1 hour';

    -- Use the same paired token evidence as the legacy totals. Late exact
    -- evidence replaces provisional counts; a missing pair is not zero.
    WITH measured AS (
        SELECT date_bin(step,r.started_at,start_at) AS bin,r.execution,
            CASE WHEN l.request_id IS NOT NULL THEN l.input_tokens
                WHEN r.output_tokens IS NOT NULL THEN r.input_tokens END AS inputs,
            CASE WHEN l.request_id IS NOT NULL THEN l.output_tokens
                WHEN r.input_tokens IS NOT NULL THEN r.output_tokens END AS outputs,
            l.request_id IS NULL AND r.basis IS DISTINCT FROM 'provider_final'
                AND (r.input_tokens IS NOT NULL OR r.output_tokens IS NOT NULL) AS partial
        FROM relay_hosted.text_requests r LEFT JOIN relay_hosted.text_late_usage l ON l.request_id=r.id
        WHERE r.started_at>=start_at AND r.started_at<stamp
    ), requests AS (
        SELECT bin,count(*) AS total,count(inputs) AS token_samples,
            count(*) FILTER (WHERE partial) AS partial_tokens,
            count(*) FILTER (WHERE execution IN ('incomplete','failed','uncertain')) AS errors,
            sum(inputs) AS inputs,sum(outputs) AS outputs
        FROM measured GROUP BY ROLLUP(bin)
    ), speeds AS (
        SELECT date_bin(step,observed_at,start_at) AS bin,
            CASE WHEN count(*)>0 THEN jsonb_build_object('samples',count(*)::text,
                'tokens_per_second',round(sum(generation_tokens)*1000/sum(generation_ms)::numeric,2)) END AS generation
        FROM relay_hosted.text_completion_timings
        WHERE generation_ms IS NOT NULL AND observed_at>=start_at AND observed_at<stamp
        GROUP BY ROLLUP(date_bin(step,observed_at,start_at))
    ), active AS (
        SELECT count(*) AS requests,count(*) FILTER (WHERE execution='dispatched' AND claimed_at IS NOT NULL) AS attempts
        FROM relay_hosted.text_requests
        WHERE closed_at IS NULL AND close_by>stamp AND
            (execution='dispatched' OR (execution='reserved' AND claim_by>stamp))
    ), history AS (
        SELECT jsonb_agg(jsonb_build_object('requests',coalesce(r.total,0)::text,
            'input_tokens',r.inputs::text,'output_tokens',r.outputs::text,'generation',s.generation)
            ORDER BY b.bin) AS buckets
        FROM generate_series(start_at,stamp-step,step) b(bin)
        LEFT JOIN requests r USING(bin) LEFT JOIN speeds s USING(bin)
    )
    SELECT jsonb_build_object('hours',hours,'as_of_ms',(extract(epoch FROM stamp)*1000)::bigint,
        'requests',r.total::text,'token_samples',r.token_samples::text,'partial_tokens',r.partial_tokens::text,
        'total_tokens',CASE WHEN r.total=0 THEN '0' ELSE (r.inputs+r.outputs)::text END,'errors',r.errors::text,
        'active_requests',a.requests::text,'active_attempts',a.attempts::text,
        'metrics',jsonb_build_object('pool',relay_hosted.desktop_pool_capacity(iid),
            'generation',(SELECT generation FROM speeds WHERE bin IS NULL)),
        'buckets',h.buckets)
    INTO result FROM requests r CROSS JOIN active a CROSS JOIN history h WHERE r.bin IS NULL;
    RETURN ctx||jsonb_build_object('result',result);
END $$;

REVOKE ALL ON FUNCTION relay_hosted.device_overview_series(text,uuid,uuid,bytea,integer) FROM PUBLIC;
