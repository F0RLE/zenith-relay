-- Both readers use the same rolling UTC windows and completed observations.
-- The public reader never opens the workspace receipt or session paths.
CREATE FUNCTION relay_hosted.model_status_bins(width integer, anchor timestamptz)
    RETURNS TABLE(bin integer, lo timestamptz, hi timestamptz, span_ms integer)
    LANGUAGE sql STABLE ROWS 48 AS $$
    SELECT n,start_at+n*step_s*interval '1 second',start_at+(n+1)*step_s*interval '1 second',step_s*1000
    FROM (SELECT anchor-width*interval '1 hour' AS start_at,
        CASE width WHEN 24 THEN 1800 WHEN 168 THEN 21600 END AS step_s) b
    CROSS JOIN LATERAL generate_series(0,width*3600/b.step_s-1) n
$$;

CREATE FUNCTION relay_hosted.model_status_window(width integer, anchor timestamptz)
    RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT jsonb_build_object('hours',width,'as_of_ms',(extract(epoch FROM anchor)*1000)::bigint,
        'intervals',jsonb_agg(jsonb_build_object('from_ms',(extract(epoch FROM b.lo)*1000)::bigint,
            'to_ms',(extract(epoch FROM b.hi)*1000)::bigint) ORDER BY b.bin))
    FROM relay_hosted.model_status_bins(width,anchor) b
$$;

CREATE FUNCTION relay_hosted.model_status_coverage(publication uuid, published timestamptz,
        lo timestamptz, hi timestamptz, anchor timestamptz)
    RETURNS TABLE(monitored_ms numeric, operational_ms numeric, unavailable_ms numeric)
    LANGUAGE sql STABLE ROWS 1 AS $$
    SELECT coalesce(sum(o.ms),0),coalesce(sum(o.ms) FILTER (WHERE o.state='operational'),0),
        coalesce(sum(o.ms) FILTER (WHERE o.state='unavailable'),0)
    FROM (SELECT s.state,extract(epoch FROM
        least(hi,s.slot_at+interval '30 minutes')-greatest(lo,s.slot_at))*1000 AS ms
        FROM relay_hosted.model_status_observations s WHERE s.publication_id=publication
        AND s.slot_at>lo-interval '30 minutes' AND s.slot_at<hi
        AND s.slot_at>=published AND s.slot_at+interval '30 minutes'<=anchor) o
$$;

CREATE FUNCTION relay_hosted.model_status_availability(span numeric, monitored numeric,
        operational numeric, unavailable numeric)
    RETURNS jsonb LANGUAGE sql IMMUTABLE SET search_path TO 'pg_catalog' AS $$
    SELECT jsonb_build_object(
        'state',CASE WHEN coalesce(monitored,0)=0 OR monitored<span THEN 'unknown'
            WHEN operational=span THEN 'operational'
            WHEN unavailable=span THEN 'unavailable' ELSE 'degraded' END,
        'span_ms',coalesce(span,0),'monitored_ms',coalesce(monitored,0)::bigint,
        'operational_ms',coalesce(operational,0)::bigint)
$$;

-- Route readiness overrides the latest measurement, never the history.
CREATE FUNCTION relay_hosted.model_status_current(offer uuid, publication uuid, published timestamptz,
        paused boolean, listed boolean, anchor timestamptz)
    RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    WITH latest AS (
        SELECT date_bin(interval '30 minutes',anchor,timestamptz 'epoch') AS until
    ), condition AS MATERIALIZED (
        SELECT l.until,s.state AS observed,
            CASE WHEN paused THEN 'paused'
                WHEN NOT listed OR NOT EXISTS (
                    SELECT FROM relay_hosted.text_offers o
                    CROSS JOIN LATERAL relay_hosted.affordable_text_offer_supply(o) b
                    WHERE o.id=$1 AND relay_hosted.text_supplier_binding_ready(b)
                ) THEN 'unavailable'
                ELSE coalesce(s.state,'unknown') END AS state
        FROM latest l LEFT JOIN relay_hosted.model_status_observations s
            ON s.publication_id=publication AND s.slot_at=l.until-interval '30 minutes' AND s.slot_at>=published
    )
    SELECT jsonb_build_object('state',c.state,'observed_until_ms',
        CASE WHEN c.state=c.observed THEN (extract(epoch FROM c.until)*1000)::bigint END)
    FROM condition c
$$;

CREATE FUNCTION relay_hosted.public_model_status(origin text, allowed_models text[], width integer)
    RETURNS jsonb LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE anchor timestamptz:=date_trunc('milliseconds',statement_timestamp());
BEGIN
    IF width NOT IN (24,168) THEN RETURN NULL; END IF;
    IF cardinality(allowed_models)=0 THEN
        RETURN '{"items":[]}'::jsonb || coalesce(relay_hosted.model_status_window(width,anchor),'{}'::jsonb);
    END IF;
    RETURN (WITH catalog AS MATERIALIZED (
        SELECT c.model,c.publisher,c.ordinal,c.publication,c.published_at,
            relay_hosted.model_status_current(c.offer_id,c.publication,c.published_at,c.paused,c.listed,anchor) AS current
        FROM relay_hosted.public_text_catalog(origin) c
        WHERE allowed_models IS NULL OR (cardinality(allowed_models)<=64 AND c.model=ANY(allowed_models))
    ), bins AS MATERIALIZED (
        SELECT * FROM relay_hosted.model_status_bins(width,anchor)
    )
    SELECT CASE WHEN width IS NULL THEN '{}'::jsonb ELSE relay_hosted.model_status_window(width,anchor) END
        || jsonb_build_object('items',coalesce(jsonb_agg(jsonb_build_object('model',c.model) || c.current ||
            CASE WHEN width IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('publisher',c.publisher,
                'metrics',h.metrics,'history',h.history) END
            ORDER BY array_position(allowed_models,c.model),c.ordinal),'[]'))
    FROM catalog c LEFT JOIN LATERAL (
        SELECT relay_hosted.model_status_availability(sum(b.span_ms),sum(v.monitored_ms),sum(v.operational_ms),
            sum(v.unavailable_ms)) AS metrics,
            jsonb_agg(relay_hosted.model_status_availability(b.span_ms,v.monitored_ms,v.operational_ms,
                v.unavailable_ms) ORDER BY b.bin) AS history
        FROM bins b CROSS JOIN LATERAL relay_hosted.model_status_coverage(
            c.publication,c.published_at,b.lo,b.hi,anchor) v
    ) h ON width IS NOT NULL);
END $$;

-- Keep the existing compact, current-only contract for callers without a period.
CREATE OR REPLACE FUNCTION relay_hosted.public_model_status(origin text, allowed_models text[])
    RETURNS jsonb LANGUAGE sql STABLE SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
    SELECT relay_hosted.public_model_status($1,$2,NULL)
$$;

CREATE OR REPLACE FUNCTION relay_hosted.model_status_snapshot(origin text, space uuid, width integer, anchor timestamptz)
    RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    WITH bins AS MATERIALIZED (
        SELECT * FROM relay_hosted.model_status_bins(width,anchor)
    ), bounds AS (
        SELECT lo AS from_at,span_ms/1000 AS step_s FROM bins WHERE bin=0
    ), catalog AS MATERIALIZED (
        SELECT l.model,l.item,m.publisher,m.display_index,l.publication,l.first_revision,
            l.published_at,greatest(l.published_at,w.created_at) AS receipt_start,
            relay_hosted.model_status_current(r.last_offer,l.publication,l.published_at,
                a.enabled IS FALSE,t.id IS NOT NULL,anchor) AS current
        FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.model_display_layout d ON d.installation_id=h.id
        CROSS JOIN LATERAL relay_hosted.model_display_rows(h.id,s.qualification_scope_ref,d.model_order) m
        JOIN relay_hosted.text_status_publications l ON l.model=m.model AND l.scope_id=s.qualification_scope_ref
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id AND q.workspace_id=space
        JOIN relay_hosted.workspaces w ON w.id=q.workspace_id
        JOIN relay_hosted.text_model_rules r ON r.id=l.item
        LEFT JOIN relay_hosted.text_pool_model_access a ON (a.installation_id,a.model)=(h.id,l.model)
        LEFT JOIN relay_hosted.active_text_listings t ON t.id=r.last_offer AND t.public_origin=h.public_origin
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
        CROSS JOIN LATERAL relay_hosted.model_status_coverage(c.publication,c.published_at,b.lo,b.hi,anchor) h
        WHERE f.fits
    ), metrics AS MATERIALIZED (
        SELECT item,bin,relay_hosted.model_status_availability(sum(span_ms),sum(monitored_ms),
            sum(operational_ms),sum(unavailable_ms)) || jsonb_build_object(
            'request_ms',coalesce(sum(request_ms),0),'requests',sum(requests) FILTER (WHERE request_ms>0),
            'completed',sum(completed) FILTER (WHERE request_ms>0),
            'latency_ms',round(sum(latency_sum)/nullif(sum(latency_samples),0)),
            'latency_samples',coalesce(sum(latency_samples),0),
            'cache_samples',coalesce(sum(cache_samples),0),
            'cache_bps',round(sum(cached)*10000/nullif(sum(inputs),0))) AS value
        FROM cells GROUP BY GROUPING SETS ((item,bin),(item),())
    )
    SELECT CASE WHEN NOT f.fits THEN '{"error":"status_capacity"}'::jsonb ELSE
        relay_hosted.model_status_window(width,anchor) || jsonb_build_object(
        'summary',(SELECT m.value FROM metrics m WHERE m.item IS NULL),
        'items',coalesce((SELECT jsonb_agg(jsonb_build_object('model',c.model,'publisher',c.publisher,
            'current',c.current,'metrics',(SELECT m.value FROM metrics m WHERE m.item=c.item AND m.bin IS NULL),
            'history',(SELECT jsonb_agg(m.value ORDER BY m.bin) FROM metrics m WHERE m.item=c.item AND m.bin IS NOT NULL))
            ORDER BY c.display_index) FROM catalog c),'[]')) END
    FROM limits f
$$;

REVOKE ALL ON FUNCTION relay_hosted.model_status_bins(integer,timestamptz),
    relay_hosted.model_status_window(integer,timestamptz),
    relay_hosted.model_status_coverage(uuid,timestamptz,timestamptz,timestamptz,timestamptz),
    relay_hosted.model_status_availability(numeric,numeric,numeric,numeric),
    relay_hosted.model_status_current(uuid,uuid,timestamptz,boolean,boolean,timestamptz),
    relay_hosted.public_model_status(text,text[],integer) FROM PUBLIC;
