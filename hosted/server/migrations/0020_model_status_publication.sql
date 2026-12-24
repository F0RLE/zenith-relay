-- Status follows the publication, not the current set of usable suppliers.
CREATE VIEW relay_hosted.text_status_publications AS
SELECT h.public_origin,o.scope_id,r.id AS item,o.model,p.id AS publication,
    p.revision AS first_revision,p.created_at AS published_at
FROM relay_hosted.installations h
JOIN relay_hosted.service_control s ON s.installation_id=h.id
JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
JOIN relay_hosted.text_model_rules r ON r.scope_id=q.id AND r.admitted AND r.enabled
JOIN relay_hosted.text_offers o ON o.id=r.last_offer AND o.inventory_id=r.id
JOIN relay_hosted.text_offers p ON p.inventory_id=r.id AND (p.scope_id,p.source_id,p.model,p.revision)=
    (o.scope_id,o.source_id,o.model,r.first_live_revision)
WHERE s.mode='qualification' AND s.restore_operation IS NULL
    AND q.expires_at>statement_timestamp()
    AND NOT relay_hosted.model_publication_due(h.id,o.model,true,statement_timestamp());

CREATE OR REPLACE FUNCTION relay_hosted.model_monitor_targets(origin text) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
    WITH targets AS (
        SELECT publication,model,published_at FROM relay_hosted.text_status_publications
        WHERE public_origin=$1 ORDER BY model LIMIT 65
    )
    SELECT CASE WHEN count(*)>64 THEN '{"error":"status_capacity"}'::jsonb ELSE jsonb_build_object('items',
        coalesce(jsonb_agg(jsonb_build_object('publication_id',publication,'model',model,
            'published_at_ms',ceil(extract(epoch FROM published_at)*1000)::bigint) ORDER BY model),'[]')) END
    FROM targets
$$;

CREATE OR REPLACE FUNCTION relay_hosted.model_status_snapshot(origin text, space uuid, width integer, anchor timestamptz)
    RETURNS jsonb LANGUAGE sql STABLE STRICT
    SET search_path TO 'pg_catalog'
    AS $$
    WITH bounds AS (
        SELECT anchor-width*interval '1 hour' AS from_at,
            CASE width WHEN 24 THEN 1800 ELSE 21600 END AS step_s
    ), bins AS (
        SELECT n AS bin,b.from_at+n*b.step_s*interval '1 second' AS lo,
            b.from_at+(n+1)*b.step_s*interval '1 second' AS hi,b.step_s*1000 AS span_ms
        FROM bounds b CROSS JOIN LATERAL generate_series(0,width*3600/b.step_s-1) n
    ), catalog AS MATERIALIZED (
        SELECT l.model,l.item,m.publisher,m.display_index,l.publication,l.first_revision,
            l.published_at,greatest(l.published_at,w.created_at) AS receipt_start
        FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.model_display_layout d ON d.installation_id=h.id
        CROSS JOIN LATERAL relay_hosted.model_display_rows(h.id,s.qualification_scope_ref,d.model_order) m
        JOIN relay_hosted.text_status_publications l ON l.model=m.model AND l.scope_id=s.qualification_scope_ref
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id AND q.workspace_id=space
        JOIN relay_hosted.workspaces w ON w.id=q.workspace_id
        WHERE l.public_origin=origin AND h.public_origin=origin ORDER BY m.display_index LIMIT 65
    ), receipts AS MATERIALIZED (
        SELECT t.id,t.offer_id,t.started_at,t.close_by,t.input_tokens,t.cached_tokens
        FROM relay_hosted.text_requests t,bounds b
        WHERE t.workspace_id=space AND t.started_at>=b.from_at AND t.started_at<anchor
        ORDER BY t.started_at DESC,t.id DESC LIMIT 8193
    ), limits AS (
        SELECT (SELECT count(*) FROM receipts)<=8192 AS complete,(SELECT count(*) FROM catalog)<=64 AS fits
    ), own_usage AS (
        SELECT c.item,floor(extract(epoch FROM r.started_at-b.from_at)/b.step_s)::integer AS bin,
            count(*) AS requests,count(e.request_id) AS completed,
            count(usage.cached) FILTER (WHERE usage.inputs>0) AS cache_samples,
            sum(usage.cached) FILTER (WHERE usage.inputs>0 AND usage.cached IS NOT NULL) AS cached,
            sum(usage.inputs) FILTER (WHERE usage.inputs>0 AND usage.cached IS NOT NULL) AS inputs,
            count(t.elapsed_ms) AS latency_samples,sum(t.elapsed_ms) AS latency_sum
        FROM receipts r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        JOIN catalog c ON c.item=o.inventory_id AND o.revision>=c.first_revision AND r.started_at>=c.receipt_start
        LEFT JOIN relay_hosted.text_terminal_evidence e
            ON e.request_id=r.id AND e.outcome='completed' AND e.observed_at<least(r.close_by,anchor)
        LEFT JOIN relay_hosted.text_completion_timings t ON t.request_id=e.request_id
        LEFT JOIN relay_hosted.text_late_usage late ON late.request_id=r.id
        CROSS JOIN LATERAL (SELECT
            CASE WHEN late.request_id IS NULL THEN r.input_tokens ELSE late.input_tokens END AS inputs,
            CASE WHEN late.request_id IS NULL THEN r.cached_tokens ELSE late.cached_tokens END AS cached) usage
        CROSS JOIN bounds b CROSS JOIN limits f
        WHERE f.complete AND f.fits GROUP BY c.item,bin
    ), cells AS (
        SELECT c.item,b.bin,b.span_ms,h.monitored_ms,h.operational_ms,h.unavailable_ms,
            CASE WHEN f.complete THEN greatest(0,ceil(extract(epoch FROM b.hi-greatest(b.lo,c.receipt_start))*1000))
                ELSE 0 END AS request_ms,
            coalesce(u.requests,0) AS requests,coalesce(u.completed,0) AS completed,
            coalesce(u.cache_samples,0) AS cache_samples,u.cached,u.inputs,u.latency_samples,u.latency_sum
        FROM catalog c CROSS JOIN bins b CROSS JOIN limits f
        LEFT JOIN own_usage u ON (u.item,u.bin)=(c.item,b.bin)
        CROSS JOIN LATERAL (
            SELECT coalesce(sum(o.ms),0) AS monitored_ms,
                coalesce(sum(o.ms) FILTER (WHERE o.state='operational'),0) AS operational_ms,
                coalesce(sum(o.ms) FILTER (WHERE o.state='unavailable'),0) AS unavailable_ms
            FROM (SELECT s.state,extract(epoch FROM
                least(b.hi,s.slot_at+interval '30 minutes')-greatest(b.lo,s.slot_at))*1000 AS ms
                FROM relay_hosted.model_status_observations s WHERE s.publication_id=c.publication
                AND s.slot_at>b.lo-interval '30 minutes' AND s.slot_at<b.hi
                AND s.slot_at>=c.published_at AND s.slot_at+interval '30 minutes'<=anchor) o
        ) h WHERE f.fits
    ), metrics AS MATERIALIZED (
        SELECT item,bin,jsonb_build_object(
            'state',CASE WHEN coalesce(sum(monitored_ms),0)=0 OR sum(monitored_ms)<sum(span_ms) THEN 'unknown'
                WHEN sum(operational_ms)=sum(span_ms) THEN 'operational'
                WHEN sum(unavailable_ms)=sum(span_ms) THEN 'unavailable' ELSE 'degraded' END,
            'span_ms',coalesce(sum(span_ms),0),'monitored_ms',coalesce(sum(monitored_ms),0)::bigint,
            'operational_ms',coalesce(sum(operational_ms),0)::bigint,
            'request_ms',coalesce(sum(request_ms),0)::bigint,'requests',sum(requests) FILTER (WHERE request_ms>0),
            'completed',sum(completed) FILTER (WHERE request_ms>0),
            'latency_ms',round(sum(latency_sum)/nullif(sum(latency_samples),0)),
            'latency_samples',coalesce(sum(latency_samples),0),
            'cache_samples',coalesce(sum(cache_samples),0),
            'cache_bps',round(sum(cached)*10000/nullif(sum(inputs),0))) AS value
        FROM cells GROUP BY GROUPING SETS ((item,bin),(item),())
    )
    SELECT CASE WHEN NOT f.fits THEN '{"error":"status_capacity"}'::jsonb ELSE jsonb_build_object(
        'hours',width,'as_of_ms',(extract(epoch FROM anchor)*1000)::bigint,
        'intervals',(SELECT jsonb_agg(jsonb_build_object('from_ms',(extract(epoch FROM b.lo)*1000)::bigint,
            'to_ms',(extract(epoch FROM b.hi)*1000)::bigint) ORDER BY b.bin) FROM bins b),
        'summary',(SELECT m.value FROM metrics m WHERE m.item IS NULL),
        'items',coalesce((SELECT jsonb_agg(jsonb_build_object('model',c.model,'publisher',c.publisher,
            'metrics',(SELECT m.value FROM metrics m WHERE m.item=c.item AND m.bin IS NULL),
            'history',(SELECT jsonb_agg(m.value ORDER BY m.bin) FROM metrics m WHERE m.item=c.item AND m.bin IS NOT NULL))
            ORDER BY c.display_index) FROM catalog c),'[]')) END
    FROM limits f
$$;

