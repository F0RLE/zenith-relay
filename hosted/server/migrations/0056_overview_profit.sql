-- Overview windows roll to the millisecond. UTC day totals cannot resolve
-- their edges, a late credit or the hourly view.
CREATE INDEX overview_posting_time ON relay_hosted.journal_transactions(created_at)
    WHERE operation_kind IN ('request_close','request_credit');
CREATE INDEX overview_purchase_time ON relay_hosted.text_requests(claimed_at)
    WHERE closed_at IS NOT NULL AND claimed_at IS NOT NULL;
CREATE INDEX overview_probe_time ON relay_hosted.source_probe_attempts(claimed_at)
    WHERE finished_at IS NOT NULL;
CREATE INDEX overview_image_time ON relay_hosted.image_purchase_attempts(claimed_at);

-- Keep a missing purchase distinct from a confirmed zero. A probe or a failed
-- attempt is a purchase, never a second charge on top of the same purchase.
CREATE VIEW relay_hosted.overview_financial_events AS
SELECT t.created_at AS stamp,o.model,p.amount_micro_usd::numeric AS revenue,0::numeric AS expense
FROM relay_hosted.journal_transactions t
JOIN relay_hosted.journal_postings p ON p.transaction_id=t.id AND p.sequence=3
JOIN relay_hosted.text_requests r ON r.id=t.request_id
JOIN relay_hosted.text_offers o ON o.id=r.offer_id
WHERE t.operation_kind IN ('request_close','request_credit')
UNION ALL
SELECT r.claimed_at,i.model,0,p.valued_micro_usd
FROM relay_hosted.text_requests r
JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
JOIN relay_hosted.text_inventory i ON i.id=a.item
LEFT JOIN relay_hosted.text_purchase_results p USING(attempt_id)
WHERE r.closed_at IS NOT NULL AND r.claimed_at IS NOT NULL
UNION ALL
SELECT a.claimed_at,i.model,0,a.valued_micro_usd
FROM relay_hosted.source_probe_attempts a JOIN relay_hosted.text_inventory i ON i.id=a.item
WHERE a.finished_at IS NOT NULL
UNION ALL
SELECT a.claimed_at,coalesce(o.model,'image-probe'),0,p.actual_micro_usd::numeric
FROM relay_hosted.image_purchase_attempts a
LEFT JOIN relay_hosted.text_offers o ON o.id=coalesce(a.offer_id,a.id)
LEFT JOIN relay_hosted.image_purchase_results p ON p.attempt_id=a.id
WHERE a.claimed_at IS NOT NULL AND (a.offer_id IS NOT NULL OR p.attempt_id IS NOT NULL)
UNION ALL
-- Images purchased before 0051 have no claim timestamp on the attempt.
SELECT coalesce(r.claimed_at,o.created_at,a.month_utc::timestamp AT TIME ZONE 'UTC'),
    coalesce(o.model,'image-probe'),0,p.actual_micro_usd::numeric
FROM relay_hosted.image_purchase_attempts a
LEFT JOIN relay_hosted.text_requests r ON r.id=a.id AND a.offer_id IS NOT NULL
LEFT JOIN relay_hosted.text_offers o ON o.id=coalesce(a.offer_id,a.id)
LEFT JOIN relay_hosted.image_purchase_results p ON p.attempt_id=a.id
WHERE a.claimed_at IS NULL AND (a.offer_id IS NOT NULL OR p.attempt_id IS NOT NULL);
REVOKE ALL ON relay_hosted.overview_financial_events FROM PUBLIC;

CREATE FUNCTION relay_hosted.overview_finances(start_at timestamptz, anchor timestamptz, step_ms bigint, model_filter text)
    RETURNS jsonb LANGUAGE sql STABLE SET search_path TO 'pg_catalog' AS $$
    WITH bounds AS (
        SELECT n, start_at+n*step_ms*interval '1 millisecond' lo,
            least(anchor,start_at+(n+1)*step_ms*interval '1 millisecond') hi
        FROM generate_series(0,(extract(epoch FROM anchor-start_at)*1000-1)::bigint/step_ms) n
    ), postings AS (
        SELECT floor(extract(epoch FROM stamp-start_at)*1000/step_ms)::bigint n,
            sum(revenue) revenue,sum(expense) expense,bool_or(expense IS NULL) missing
        FROM relay_hosted.overview_financial_events
        WHERE stamp>=start_at AND stamp<anchor AND (model_filter IS NULL OR model=model_filter COLLATE "C")
        GROUP BY 1
    ), months AS (
        SELECT month_utc::timestamp AT TIME ZONE 'UTC' lo,
            (month_utc+interval '1 month') AT TIME ZONE 'UTC' hi,sum(amount_micro_usd) cost
        FROM relay_hosted.subscription_expenses
        WHERE model_filter IS NULL AND month_utc BETWEEN date_trunc('month',start_at AT TIME ZONE 'UTC')::date
            AND (anchor AT TIME ZONE 'UTC')::date
        GROUP BY month_utc
    ), subscriptions AS (
        -- Difference of cumulative integer shares: no rounding drift when
        -- splitting a month, including leap days and partial final buckets.
        SELECT b.n,sum(div(m.cost*extract(epoch FROM least(b.hi,m.hi)-m.lo),extract(epoch FROM m.hi-m.lo))
            -div(m.cost*extract(epoch FROM greatest(b.lo,m.lo)-m.lo),extract(epoch FROM m.hi-m.lo))) cost
        FROM bounds b JOIN months m ON b.lo<m.hi AND b.hi>m.lo GROUP BY b.n
    )
    SELECT jsonb_agg(CASE WHEN p.n IS NOT NULL OR s.n IS NOT NULL THEN jsonb_build_object(
        'revenue',coalesce(p.revenue,0)::text,
        'expense',CASE WHEN NOT coalesce(p.missing,false) THEN (coalesce(p.expense,0)+coalesce(s.cost,0))::text END)
        END ORDER BY b.n)
    FROM bounds b LEFT JOIN postings p USING(n) LEFT JOIN subscriptions s USING(n)
$$;
REVOKE ALL ON FUNCTION relay_hosted.overview_finances(timestamptz,timestamptz,bigint,text) FROM PUBLIC;

-- Preserve the existing request-start metrics (including spend) and add
-- owner-only financial buckets on exactly the same snapshot and boundaries.
CREATE OR REPLACE FUNCTION relay_hosted.platform_usage_overview(hours integer, model_filter text, anchor timestamp with time zone) RETURNS jsonb
    LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog' AS $$
DECLARE start_at timestamptz; step_ms bigint; span_ms bigint; result jsonb;
    empty_bucket jsonb:='{"requests":"0","token_samples":"0","partial_tokens":"0","total_tokens":"0","spend_micro_usd":"0","unsettled":"0"}'
        ::jsonb||jsonb_build_object('activity',relay_hosted.overview_activity(NULL,NULL,NULL,NULL,NULL,0,NULL,NULL,NULL,0,NULL));
BEGIN
    anchor:=date_trunc('milliseconds',anchor);
    IF hours=0 THEN
        SELECT date_trunc('milliseconds',least(
            (SELECT min(started_at) FROM relay_hosted.text_requests WHERE started_at<anchor),
            (SELECT min(stamp) FROM relay_hosted.overview_financial_events WHERE stamp<anchor),
            (SELECT min(month_utc)::timestamp AT TIME ZONE 'UTC' FROM relay_hosted.subscription_expenses
                WHERE model_filter IS NULL AND month_utc::timestamp AT TIME ZONE 'UTC'<anchor)
        )) INTO start_at;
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
        'finance',relay_hosted.overview_finances(start_at,anchor,step_ms,model_filter),
        'buckets',(SELECT jsonb_agg(coalesce(p.stats->i::text,empty_bucket) ORDER BY i)
            FROM generate_series(0,(span_ms-1)/step_ms) i))
    INTO result FROM payloads p CROSS JOIN choices c;
    RETURN result;
END $$;
