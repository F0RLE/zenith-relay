ALTER TYPE relay_hosted.usage_filter ADD ATTRIBUTE accounting text;
ALTER TYPE relay_hosted.usage_filter ADD ATTRIBUTE protocol text;
ALTER TYPE relay_hosted.usage_filter ADD ATTRIBUTE transport text;
ALTER TYPE relay_hosted.usage_filter ADD ATTRIBUTE search text;
ALTER TYPE relay_hosted.usage_filter ADD ATTRIBUTE today boolean;

CREATE OR REPLACE FUNCTION relay_hosted.usage_receipt(r relay_hosted.text_requests) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT relay_hosted.text_receipt(r) || jsonb_build_object(
        'started_at_ms',floor(extract(epoch FROM r.started_at)*1000)::bigint,'usage_quality',CASE
        WHEN r.image_generation THEN 'unknown'
        WHEN r.basis='provider_final' THEN 'final'
        WHEN r.input_tokens IS NOT NULL OR r.output_tokens IS NOT NULL THEN 'partial'
        ELSE 'unknown' END,
        'protocol',CASE WHEN r.image_generation THEN 'images' ELSE i.wire_api END,
        'transport',CASE WHEN r.websocket_features IS NULL THEN 'http' ELSE 'websocket' END,
        'elapsed_ms',t.elapsed_ms,'first_token_ms',t.first_token_ms,
        'generation_tokens_per_second',round(t.generation_tokens*1000/t.generation_ms::numeric,2))
    || coalesce((SELECT jsonb_build_object('usage_quality','final','input_tokens',l.input_tokens::text,
        'cached_tokens',l.cached_tokens::text,'output_tokens',l.output_tokens::text,
        'total_tokens',(l.input_tokens::numeric+l.output_tokens)::text)
        FROM relay_hosted.text_late_usage l WHERE l.request_id=r.id),'{}')
    FROM relay_hosted.text_offers o
    LEFT JOIN relay_hosted.text_inventory i ON i.id=o.inventory_id
    LEFT JOIN relay_hosted.text_completion_timings t ON t.request_id=r.id AND r.execution='completed'
        AND t.observed_at>statement_timestamp()-CASE WHEN t.generation_ms IS NULL THEN interval '168 hours' ELSE interval '720 hours' END
    WHERE o.id=r.offer_id
$$;

CREATE OR REPLACE FUNCTION relay_hosted.usage_report_rows(report uuid, f relay_hosted.usage_filter)
    RETURNS SETOF relay_hosted.usage_report_receipts
    LANGUAGE sql STABLE SET search_path TO 'pg_catalog'
    AS $$
    SELECT r.* FROM relay_hosted.usage_report_receipts r WHERE r.report_id=report
        AND ((f).model IS NULL OR r.model=(f).model) AND ((f).bucket IS NULL OR r.bucket=(f).bucket)
        AND ((f).key_id IS NULL OR r.receipt->>'key_id'=(f).key_id::text)
        AND ((f).execution IS NULL OR r.receipt->>'execution'=(f).execution)
        AND ((f).accounting IS NULL OR r.receipt->>'accounting'=(f).accounting)
        AND ((f).protocol IS NULL OR r.receipt->>'protocol'=(f).protocol)
        AND ((f).transport IS NULL OR r.receipt->>'transport'=(f).transport)
        AND ((f).search IS NULL OR strpos(r.request_id::text,lower((f).search COLLATE "C"))>0)
        AND ((f).today IS DISTINCT FROM true OR r.started_at>=(
            SELECT date_trunc('day',h.as_of,'UTC') FROM relay_hosted.usage_reports h WHERE h.id=report))
$$;

CREATE OR REPLACE FUNCTION relay_hosted.usage_report_metrics(report uuid, f relay_hosted.usage_filter) RETURNS jsonb
    LANGUAGE sql STABLE SET search_path TO 'pg_catalog'
    AS $$
    WITH rows AS (
        SELECT r.*, (receipt->>'total_tokens')::numeric AS tokens,
            (receipt->>'input_tokens')::numeric AS inputs,(receipt->>'output_tokens')::numeric AS outputs,
            (receipt->>'cached_tokens')::numeric AS cached,
            (receipt->'cache_write_usage'->>'write_tokens')::numeric AS writes
        FROM relay_hosted.usage_report_rows(report,f) r
    ), measured AS (
        SELECT r.bucket,count(*) AS requests,count(tokens) AS token_samples,
            count(*) FILTER (WHERE r.receipt->>'execution'='completed') AS completed,
            count(*) FILTER (WHERE r.receipt->>'execution' NOT IN ('reserved','dispatched')) AS finished,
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
        'requests',requests,'completed',completed,'finished',finished,
        'token_samples',token_samples,'partial_tokens',partial_tokens,
        'total_tokens',CASE WHEN requests=0 THEN '0' ELSE tokens::text END,
        'spend_micro_usd',coalesce(spend,0)::text,'unsettled',unsettled,'activity',activity))
    FROM measured
$$;

CREATE OR REPLACE FUNCTION relay_hosted.usage_report_payload(
    h relay_hosted.usage_reports, f relay_hosted.usage_filter, before_id uuid, target uuid, view_kind text
) RETURNS jsonb
    LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog'
    AS $$
DECLARE step integer:=CASE h.hours WHEN 24 THEN 1 ELSE 24 END; n integer:=h.hours/step;
    lower_at timestamptz:=h.as_of-h.hours*interval '1 hour'; upper_at timestamptz:=h.as_of; cursor_at timestamptz;
    metrics jsonb; result jsonb; detail jsonb;
    empty_bucket jsonb:='{"requests":0,"completed":0,"finished":0,"token_samples":0,"partial_tokens":0,"total_tokens":"0","spend_micro_usd":"0","unsettled":0}';
BEGIN
    IF f.today IS TRUE THEN
        IF h.hours<>24 OR f.bucket IS NOT NULL THEN RETURN '{"error":"invalid_filter"}'; END IF;
        lower_at:=date_trunc('day',h.as_of,'UTC');
    ELSIF f.bucket IS NOT NULL THEN
        IF f.bucket NOT BETWEEN 0 AND n-1 THEN RETURN '{"error":"invalid_filter"}'; END IF;
        lower_at:=lower_at+f.bucket*step*interval '1 hour';
        upper_at:=lower_at+step*interval '1 hour';
    END IF;
    IF before_id IS NOT NULL THEN
        SELECT r.started_at INTO cursor_at FROM relay_hosted.usage_report_rows(h.id,f) r WHERE r.request_id=before_id;
        IF NOT FOUND THEN RETURN '{"error":"invalid_filter"}'; END IF;
    END IF;
    metrics:=relay_hosted.usage_report_metrics(h.id,f);
    result:=jsonb_build_object(
        'report_id',h.id,'hours',h.hours,'as_of_ms',(extract(epoch FROM h.as_of)*1000)::bigint,
        'from_ms',(extract(epoch FROM lower_at)*1000)::bigint,'to_ms',(extract(epoch FROM upper_at)*1000)::bigint,
        'model',f.model,'bucket',f.bucket,'key_id',f.key_id,'execution',f.execution,
        'accounting',f.accounting,'protocol',f.protocol,'transport',f.transport,'search',f.search,'today',f.today,
        'coverage','complete','currency','USD','precision',6,'totals',metrics->'-1');
    IF view_kind='overview' THEN
        SELECT jsonb_agg(coalesce(metrics->i::text,empty_bucket) ORDER BY i) INTO detail FROM generate_series(0,n-1) i;
        RETURN result || jsonb_build_object('buckets',detail,'keys',relay_hosted.usage_report_keys(h),'models',coalesce(
            (SELECT jsonb_agg(DISTINCT r.model ORDER BY r.model) FROM relay_hosted.usage_report_receipts r WHERE r.report_id=h.id),'[]'),
            'protocols',coalesce((SELECT jsonb_agg(DISTINCT r.receipt->>'protocol' ORDER BY r.receipt->>'protocol')
                FILTER (WHERE r.receipt->>'protocol' IS NOT NULL) FROM relay_hosted.usage_report_receipts r WHERE r.report_id=h.id),'[]'));
    ELSIF view_kind='export' THEN
        result:=result || jsonb_build_object('from_utc',relay_hosted.usage_report_utc(lower_at),
            'to_utc',relay_hosted.usage_report_utc(upper_at),'as_of_utc',relay_hosted.usage_report_utc(h.as_of));
    END IF;
    SELECT coalesce(jsonb_agg(p.receipt || CASE WHEN view_kind='export' THEN
        jsonb_build_object('started_at_utc',relay_hosted.usage_report_utc(p.started_at)) ELSE '{}' END
        ORDER BY p.started_at DESC,p.request_id DESC),'[]') INTO detail
    FROM (SELECT r.receipt,r.started_at,r.request_id FROM relay_hosted.usage_report_rows(h.id,f) r
        WHERE (target IS NULL OR r.request_id=target)
            AND (before_id IS NULL OR (r.started_at,r.request_id)<(cursor_at,before_id))
        ORDER BY r.started_at DESC,r.request_id DESC LIMIT CASE WHEN view_kind='export' THEN 8193 ELSE 33 END) p;
    RETURN result || jsonb_build_object('items',detail);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.read_usage_report(
    origin text, provider uuid, binding bytea, token bytea, report uuid, f relay_hosted.usage_filter,
    before_id uuid, target uuid, view_kind text
) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE space uuid; result jsonb;
BEGIN
    SELECT a.workspace_id INTO space FROM relay_hosted.customer_account(origin,provider,binding,token) a;
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF view_kind IS NULL OR view_kind NOT IN ('overview','page','export')
        OR (view_kind<>'page' AND (report IS NULL OR before_id IS NOT NULL OR target IS NOT NULL))
        OR (view_kind='overview' AND coalesce(f.bucket::text,f.key_id::text,f.execution,
            f.accounting,f.protocol,f.transport,f.search,f.today::text) IS NOT NULL)
        OR (before_id IS NOT NULL AND target IS NOT NULL)
        OR (f.model IS NOT NULL AND (f.model COLLATE "C") !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$')
        OR f.execution NOT IN ('reserved','dispatched','completed','incomplete','failed','uncertain')
        OR f.accounting NOT IN ('held','pending','settled','released')
        OR f.protocol NOT IN ('responses','messages','gemini','images')
        OR f.transport NOT IN ('http','websocket')
        OR (f.search IS NOT NULL AND (char_length(f.search) NOT BETWEEN 1 AND 64 OR f.search COLLATE "C" ~ '[[:cntrl:]]'))
        OR f.today IS FALSE
    THEN RETURN '{"error":"invalid_filter"}'; END IF;
    IF report IS NULL THEN
        IF target IS NULL OR before_id IS NOT NULL OR NOT (f IS NULL) THEN RETURN '{"error":"invalid_filter"}'; END IF;
        SELECT jsonb_build_object('items',jsonb_build_array(relay_hosted.usage_receipt(r)),
            'diagnostic',relay_hosted.customer_request_diagnostic(r)) INTO result
        FROM relay_hosted.text_requests r WHERE r.workspace_id=space AND r.id=target;
        RETURN coalesce(result,'{"items":[],"diagnostic":null}');
    END IF;
    SELECT relay_hosted.usage_report_payload(h,f,before_id,target,view_kind) INTO result
    FROM relay_hosted.usage_reports h WHERE h.id=report AND h.workspace_id=space AND h.expires_at>clock_timestamp();
    RETURN coalesce(result,'{"error":"report_not_found"}');
END $$;
