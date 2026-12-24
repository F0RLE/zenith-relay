-- Only disposable report IDs and their cached receipts expire on upgrade.
TRUNCATE relay_hosted.usage_report_receipts, relay_hosted.usage_reports;
ALTER TABLE relay_hosted.usage_reports ADD COLUMN visibility pg_snapshot NOT NULL;

-- The same report/filter always sees the same metrics until its header expires.
-- Cache summaries only; request rows are read using the history cursor.
CREATE UNLOGGED TABLE relay_hosted.usage_report_totals (
    report_id uuid NOT NULL REFERENCES relay_hosted.usage_reports(id) ON DELETE CASCADE,
    slot integer NOT NULL CHECK (slot BETWEEN 0 AND 15),
    selection jsonb NOT NULL,
    metrics jsonb NOT NULL,
    PRIMARY KEY (report_id,slot)
);

-- Do not rewrite the request table. Existing rows predate every new report.
ALTER TABLE relay_hosted.text_requests ADD COLUMN usage_admission_xid xid8;
ALTER TABLE relay_hosted.text_requests ALTER COLUMN usage_admission_xid SET DEFAULT pg_current_xact_id();

CREATE INDEX usage_report_workspace ON relay_hosted.usage_reports(workspace_id,expires_at);
DROP INDEX relay_hosted.usage_report_bucket_order;

CREATE FUNCTION relay_hosted.usage_bucket(h relay_hosted.usage_reports, started timestamptz) RETURNS integer
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT floor(extract(epoch FROM started-(h.as_of-h.hours*interval '1 hour'))
        / CASE WHEN h.hours=24 THEN 3600 ELSE 86400 END)::integer
$$;

CREATE VIEW relay_hosted.usage_evidence AS
    SELECT r.id AS request_id,r.workspace_id,r.started_at,r.usage_admission_xid,r AS request,
        r.key_id,r.execution,r.accounting,r.basis,r.image_generation,r.charged,
        o.model,CASE WHEN r.image_generation THEN 'images' ELSE i.wire_api END AS protocol,
        CASE WHEN r.websocket_features IS NULL THEN 'http' ELSE 'websocket' END AS transport,
        debit.id AS close_id,
        CASE WHEN credit.id IS NOT NULL AND r.basis='provider_partial' AND r.charged>l.valued_micro_usd
            THEN (r.charged-l.valued_micro_usd)::bigint END AS credit,
        l.request_id IS NOT NULL AS late,
        CASE WHEN l.request_id IS NOT NULL THEN l.input_tokens ELSE r.input_tokens END AS inputs,
        CASE WHEN l.request_id IS NOT NULL THEN l.cached_tokens ELSE r.cached_tokens END AS cached,
        CASE WHEN l.request_id IS NOT NULL THEN l.output_tokens ELSE r.output_tokens END AS outputs,
        CASE WHEN r.cache_policy=0 THEN c.snapshot WHEN r.basis='provider_final' THEN t.snapshot
            WHEN e.observed_at<r.close_by THEN coalesce(t.snapshot,c.snapshot)
            ELSE coalesce(c.snapshot,t.snapshot) END AS cache
    FROM relay_hosted.text_requests r
    JOIN relay_hosted.text_offers o ON o.id=r.offer_id
    LEFT JOIN relay_hosted.text_inventory i ON i.id=o.inventory_id
    LEFT JOIN relay_hosted.text_late_usage l ON l.request_id=r.id
    LEFT JOIN relay_hosted.journal_transactions debit ON debit.request_id=r.id AND debit.operation_kind='request_close'
    LEFT JOIN relay_hosted.journal_transactions credit ON credit.request_id=r.id AND credit.operation_kind='request_credit'
    LEFT JOIN relay_hosted.text_cache_evidence c ON c.request_id=r.id
    LEFT JOIN relay_hosted.text_terminal_cache_evidence t ON t.request_id=r.id
    LEFT JOIN relay_hosted.text_terminal_evidence e ON e.request_id=r.id;

CREATE FUNCTION relay_hosted.usage_receipt_at(rid uuid, anchor timestamptz) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT relay_hosted.text_receipt(e.request) || jsonb_build_object(
        'started_at_ms',floor(extract(epoch FROM e.started_at)*1000)::bigint,'usage_quality',CASE
        WHEN e.late THEN 'final'
        WHEN (e.request).image_generation THEN 'unknown'
        WHEN (e.request).basis='provider_final' THEN 'final'
        WHEN e.inputs IS NOT NULL OR e.outputs IS NOT NULL THEN 'partial'
        ELSE 'unknown' END,
        'protocol',e.protocol,'transport',e.transport,
        'elapsed_ms',t.elapsed_ms,'first_token_ms',t.first_token_ms,
        'generation_tokens_per_second',round(t.generation_tokens*1000/t.generation_ms::numeric,2))
    || CASE WHEN e.late THEN jsonb_build_object(
        'input_tokens',e.inputs::text,'cached_tokens',e.cached::text,'output_tokens',e.outputs::text,
        'total_tokens',(e.inputs::numeric+e.outputs)::text) ELSE '{}'::jsonb END
    FROM relay_hosted.usage_evidence e
    LEFT JOIN relay_hosted.text_completion_timings t ON t.request_id=e.request_id AND e.execution='completed'
        AND t.observed_at<anchor
        AND t.observed_at>anchor-CASE WHEN t.generation_ms IS NULL THEN interval '168 hours' ELSE interval '720 hours' END
    WHERE e.request_id=rid
$$;

CREATE OR REPLACE FUNCTION relay_hosted.usage_receipt(r relay_hosted.text_requests) RETURNS jsonb
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$ SELECT relay_hosted.usage_receipt_at(r.id,statement_timestamp()) $$;

CREATE OR REPLACE FUNCTION relay_hosted.save_usage_report(space uuid, chosen smallint, width integer, anchor timestamptz)
    RETURNS uuid LANGUAGE plpgsql SET search_path TO 'pg_catalog'
    AS $$
DECLARE report uuid;
BEGIN
    -- The same lock is taken by start_usage_report before choosing/reusing a slot.
    PERFORM pg_advisory_xact_lock(hashtextextended(space::text,29029));
    INSERT INTO relay_hosted.usage_reports(slot,workspace_id,as_of,hours,visibility)
        VALUES(chosen,space,anchor,width,pg_current_snapshot()) RETURNING id INTO report;
    RETURN report;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.start_usage_report(
    origin text, provider uuid, binding bytea, token bytea, width integer, refresh boolean DEFAULT false
) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    fresh_for constant interval := interval '2 minutes';
    space uuid;
    chosen smallint;
    expired uuid;
    report uuid;
    now_at timestamptz;
    stamp timestamptz;
    utc_day timestamptz;
BEGIN
    SELECT a.workspace_id INTO space FROM relay_hosted.customer_account(origin,provider,binding,token) a;
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF width IS NULL OR width NOT IN (24,168,720) OR refresh IS NULL THEN RETURN '{"error":"invalid_filter"}'; END IF;

    -- Keep this lock until commit so writers cannot miss the new report.
    BEGIN
        PERFORM pg_advisory_xact_lock(hashtextextended(space::text,29029));
    EXCEPTION WHEN lock_not_available THEN
        RETURN '{"error":"report_busy"}';
    END;
    now_at:=clock_timestamp();
    stamp:=date_trunc('milliseconds',now_at);
    utc_day:=date_trunc('day',stamp,'UTC');
    IF NOT refresh THEN
        SELECT r.id INTO report FROM relay_hosted.usage_reports r
        WHERE r.workspace_id=space AND r.hours=width AND r.expires_at>now_at
            AND r.as_of>now_at-fresh_for AND (width<>24 OR r.as_of>=utc_day)
        ORDER BY r.as_of DESC,r.expires_at DESC,r.id DESC LIMIT 1;
    END IF;
    IF report IS NULL THEN
        IF (SELECT count(*) FROM relay_hosted.usage_reports r WHERE r.workspace_id=space AND r.expires_at>now_at)>=16
        THEN RETURN '{"error":"report_busy"}'; END IF;
        SELECT s.slot INTO chosen FROM relay_hosted.usage_report_slots s
        WHERE NOT EXISTS (SELECT FROM relay_hosted.usage_reports r WHERE r.slot=s.slot)
        ORDER BY s.slot LIMIT 1 FOR UPDATE OF s SKIP LOCKED;
        IF NOT FOUND THEN
            -- Reuse one expired slot without waiting for a page that pinned it.
            SELECT s.slot,r.id INTO chosen,expired
            FROM relay_hosted.usage_report_slots s JOIN relay_hosted.usage_reports r USING(slot)
            WHERE r.expires_at<=now_at ORDER BY r.expires_at LIMIT 1 FOR UPDATE OF s,r SKIP LOCKED;
            IF NOT FOUND THEN RETURN '{"error":"report_busy"}'; END IF;
            DELETE FROM relay_hosted.usage_reports r WHERE r.id=expired;
        END IF;
        report:=relay_hosted.save_usage_report(space,chosen,width,stamp);
    END IF;

    RETURN (SELECT jsonb_build_object('report_id',r.id,'reuse_for_ms',greatest(0,floor(extract(epoch FROM (
        least(r.as_of+fresh_for,r.expires_at,CASE WHEN width=24 THEN utc_day+interval '24 hours' END)
        -clock_timestamp()))*1000)::integer)) FROM relay_hosted.usage_reports r WHERE r.id=report);
END $$;

CREATE FUNCTION relay_hosted.freeze_usage_receipt() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE rid uuid; space uuid; started timestamptz;
BEGIN
    IF TG_TABLE_NAME='text_requests' THEN
        rid:=OLD.id;
        space:=OLD.workspace_id;
        started:=OLD.started_at;
    ELSE
        rid:=CASE WHEN TG_OP='DELETE' THEN OLD.request_id ELSE NEW.request_id END;
        SELECT r.workspace_id,r.started_at INTO space,started FROM relay_hosted.text_requests r WHERE r.id=rid;
    END IF;
    IF space IS NOT NULL THEN
        -- Prevent an active-report lookup from racing report registration.
        PERFORM pg_advisory_xact_lock_shared(hashtextextended(space::text,29029));
        -- An in-flight read can hold an expired header for at most the
        -- runtime's maximum statement timeout (60s).
        WITH active AS MATERIALIZED (
            SELECT h.* FROM relay_hosted.usage_reports h
            WHERE h.workspace_id=space AND h.expires_at>statement_timestamp()-interval '60 seconds'
                AND started>=h.as_of-h.hours*interval '1 hour' AND started<h.as_of
                AND NOT EXISTS(SELECT FROM relay_hosted.usage_report_receipts s WHERE s.report_id=h.id AND s.request_id=rid)
            ORDER BY h.id FOR KEY SHARE OF h SKIP LOCKED
        )
        INSERT INTO relay_hosted.usage_report_receipts(report_id,request_id,started_at,bucket,model,receipt,
            generation_ms,generation_tokens,generation_elapsed_ms,first_token_ms)
        SELECT h.id,r.id,r.started_at,relay_hosted.usage_bucket(h,r.started_at),
            o.model,relay_hosted.usage_receipt_at(r.id,h.as_of),t.generation_ms,t.generation_tokens,t.elapsed_ms,t.first_token_ms
        FROM active h
        JOIN relay_hosted.text_requests r ON r.id=rid AND r.workspace_id=space
        JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        LEFT JOIN relay_hosted.text_completion_timings t ON t.request_id=r.id AND r.execution='completed'
            AND t.generation_ms IS NOT NULL AND t.observed_at>h.as_of-interval '720 hours' AND t.observed_at<h.as_of
        WHERE r.usage_admission_xid IS NULL OR pg_visible_in_snapshot(r.usage_admission_xid,h.visibility)
        ON CONFLICT (report_id,request_id) DO NOTHING;
    END IF;
    IF TG_OP='DELETE' THEN RETURN OLD; END IF;
    RETURN NEW;
END $$;

CREATE TRIGGER freeze_usage_request BEFORE UPDATE ON relay_hosted.text_requests FOR EACH ROW
    WHEN ((OLD.execution,OLD.accounting,OLD.basis,OLD.input_tokens,OLD.cached_tokens,OLD.output_tokens,OLD.charged,OLD.cache_priced)
        IS DISTINCT FROM
        (NEW.execution,NEW.accounting,NEW.basis,NEW.input_tokens,NEW.cached_tokens,NEW.output_tokens,NEW.charged,NEW.cache_priced))
    EXECUTE FUNCTION relay_hosted.freeze_usage_receipt();
CREATE TRIGGER freeze_usage_late BEFORE INSERT ON relay_hosted.text_late_usage FOR EACH ROW
    EXECUTE FUNCTION relay_hosted.freeze_usage_receipt();
CREATE TRIGGER freeze_usage_credit BEFORE INSERT ON relay_hosted.journal_transactions FOR EACH ROW
    WHEN (NEW.operation_kind='request_credit') EXECUTE FUNCTION relay_hosted.freeze_usage_receipt();
CREATE TRIGGER freeze_usage_cache BEFORE INSERT OR UPDATE OR DELETE ON relay_hosted.text_cache_evidence FOR EACH ROW
    EXECUTE FUNCTION relay_hosted.freeze_usage_receipt();
CREATE TRIGGER freeze_usage_terminal_cache BEFORE INSERT ON relay_hosted.text_terminal_cache_evidence FOR EACH ROW
    EXECUTE FUNCTION relay_hosted.freeze_usage_receipt();
CREATE TRIGGER freeze_usage_storage BEFORE INSERT ON relay_hosted.gemini_cache_usage FOR EACH ROW
    EXECUTE FUNCTION relay_hosted.freeze_usage_receipt();
CREATE TRIGGER freeze_usage_timings BEFORE INSERT OR UPDATE OR DELETE ON relay_hosted.text_completion_timings FOR EACH ROW
    EXECUTE FUNCTION relay_hosted.freeze_usage_receipt();

CREATE OR REPLACE FUNCTION relay_hosted.prune_usage_reports() RETURNS void
    LANGUAGE sql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    WITH expired AS MATERIALIZED (
        SELECT s.slot FROM relay_hosted.usage_report_slots s JOIN relay_hosted.usage_reports r USING(slot)
        WHERE r.expires_at<=statement_timestamp() ORDER BY r.expires_at LIMIT 8 FOR UPDATE OF s,r SKIP LOCKED
    )
    DELETE FROM relay_hosted.usage_reports r USING expired e
        WHERE r.slot=e.slot AND r.expires_at<=statement_timestamp()
$$;

CREATE TYPE relay_hosted.usage_report_row AS (
    request_id uuid, started_at timestamptz, bucket integer, model text, protocol text, key_id uuid,
    execution text, accounting text, partial boolean, charged bigint, inputs bigint, cached bigint, outputs bigint,
    writes bigint, spend numeric, generation integer, generated bigint, elapsed integer, first_token integer, saved jsonb
);

-- Inlineable so the history index sees the time bounds, cursor and LIMIT.
CREATE FUNCTION relay_hosted.usage_report_live(
    h relay_hosted.usage_reports, f relay_hosted.usage_filter, lo timestamptz, hi timestamptz,
    cursor_at timestamptz, cursor_id uuid, target uuid
) RETURNS SETOF relay_hosted.usage_report_row
    LANGUAGE sql STABLE
    AS $$
    SELECT e.request_id,e.started_at,relay_hosted.usage_bucket(h,e.started_at),e.model,e.protocol,e.key_id,
        e.execution,e.accounting,
        NOT e.image_generation AND NOT e.late AND e.basis IS DISTINCT FROM 'provider_final'
            AND (e.inputs IS NOT NULL OR e.outputs IS NOT NULL),
        e.charged,e.inputs,e.cached,e.outputs,(e.cache->>'write_tokens')::bigint,
        CASE WHEN e.close_id IS NOT NULL THEN e.charged::numeric-coalesce(e.credit,0) END,
        t.generation_ms,t.generation_tokens,t.elapsed_ms,t.first_token_ms,NULL::jsonb
    FROM relay_hosted.usage_evidence e
    LEFT JOIN relay_hosted.text_completion_timings t ON t.request_id=e.request_id AND e.execution='completed'
        AND t.generation_ms IS NOT NULL AND t.observed_at>h.as_of-interval '720 hours' AND t.observed_at<h.as_of
    WHERE e.workspace_id=h.workspace_id AND e.started_at>=lo AND e.started_at<hi
        AND (target IS NULL OR e.request_id=target)
        AND (cursor_id IS NULL OR (e.started_at,e.request_id)<(cursor_at,cursor_id))
        AND (e.usage_admission_xid IS NULL OR pg_visible_in_snapshot(e.usage_admission_xid,h.visibility))
        AND (f.model IS NULL OR e.model=f.model) AND (f.key_id IS NULL OR e.key_id=f.key_id)
        AND (f.execution IS NULL OR e.execution=f.execution)
        AND (f.accounting IS NULL OR e.accounting=f.accounting)
        AND (f.protocol IS NULL OR e.protocol=f.protocol) AND (f.transport IS NULL OR e.transport=f.transport)
        AND (f.search IS NULL OR strpos(e.request_id::text,lower(f.search COLLATE "C"))>0)
        AND NOT EXISTS(SELECT FROM relay_hosted.usage_report_receipts s WHERE s.report_id=h.id AND s.request_id=e.request_id)
$$;

CREATE FUNCTION relay_hosted.usage_report_frozen(
    h relay_hosted.usage_reports, f relay_hosted.usage_filter, lo timestamptz, hi timestamptz,
    cursor_at timestamptz, cursor_id uuid, target uuid
) RETURNS SETOF relay_hosted.usage_report_row
    LANGUAGE sql STABLE
    AS $$
    SELECT s.request_id,s.started_at,s.bucket,s.model,s.receipt->>'protocol',(s.receipt->>'key_id')::uuid,
        s.receipt->>'execution',s.receipt->>'accounting',s.receipt->>'usage_quality'='partial',
        (s.receipt->>'charge_micro_usd')::bigint,(s.receipt->>'input_tokens')::bigint,
        (s.receipt->>'cached_tokens')::bigint,(s.receipt->>'output_tokens')::bigint,
        (s.receipt->'cache_write_usage'->>'write_tokens')::bigint,
        CASE WHEN s.receipt->>'wallet_receipt_id' IS NOT NULL THEN
            (s.receipt->>'charge_micro_usd')::numeric-coalesce((s.receipt->'credit'->>'amount_micro_usd')::numeric,0) END,
        s.generation_ms,s.generation_tokens,s.generation_elapsed_ms,s.first_token_ms,s.receipt
    FROM relay_hosted.usage_report_receipts s
    WHERE s.report_id=h.id AND s.started_at>=lo AND s.started_at<hi
        AND (target IS NULL OR s.request_id=target)
        AND (cursor_id IS NULL OR (s.started_at,s.request_id)<(cursor_at,cursor_id))
        AND (f.model IS NULL OR s.model=f.model) AND (f.key_id IS NULL OR s.receipt->>'key_id'=f.key_id::text)
        AND (f.execution IS NULL OR s.receipt->>'execution'=f.execution)
        AND (f.accounting IS NULL OR s.receipt->>'accounting'=f.accounting)
        AND (f.protocol IS NULL OR s.receipt->>'protocol'=f.protocol)
        AND (f.transport IS NULL OR s.receipt->>'transport'=f.transport)
        AND (f.search IS NULL OR strpos(s.request_id::text,lower(f.search COLLATE "C"))>0)
$$;

CREATE FUNCTION relay_hosted.usage_report_matching(
    h relay_hosted.usage_reports, f relay_hosted.usage_filter, lo timestamptz, hi timestamptz,
    target uuid DEFAULT NULL
) RETURNS SETOF relay_hosted.usage_report_row
    LANGUAGE sql STABLE
    AS $$
    SELECT * FROM relay_hosted.usage_report_live(h,f,lo,hi,NULL,NULL,target)
    UNION ALL
    SELECT * FROM relay_hosted.usage_report_frozen(h,f,lo,hi,NULL,NULL,target)
$$;

CREATE FUNCTION relay_hosted.usage_report_window(h relay_hosted.usage_reports, f relay_hosted.usage_filter)
    RETURNS TABLE(lo timestamptz, hi timestamptz)
    LANGUAGE sql STABLE SET search_path TO 'pg_catalog'
    AS $$
    SELECT CASE WHEN f.today IS TRUE THEN date_trunc('day',h.as_of,'UTC')
                ELSE h.as_of-h.hours*interval '1 hour'+coalesce(f.bucket,0)*step END,
        CASE WHEN f.bucket IS NULL THEN h.as_of ELSE h.as_of-h.hours*interval '1 hour'+(f.bucket+1)*step END
    FROM (SELECT CASE WHEN h.hours=24 THEN interval '1 hour' ELSE interval '24 hours' END AS step) s
$$;

CREATE OR REPLACE FUNCTION relay_hosted.usage_report_rows(report uuid, f relay_hosted.usage_filter)
    RETURNS SETOF relay_hosted.usage_report_receipts
    LANGUAGE sql STABLE SET search_path TO 'pg_catalog'
    AS $$
    SELECT report,r.request_id,r.started_at,r.bucket,r.model,
        coalesce(r.saved,relay_hosted.usage_receipt_at(r.request_id,h.as_of)),
        r.generation,r.generated,r.elapsed,r.first_token
    FROM relay_hosted.usage_reports h
    CROSS JOIN LATERAL relay_hosted.usage_report_window(h,f) w
    CROSS JOIN LATERAL relay_hosted.usage_report_matching(h,f,w.lo,w.hi) r
    WHERE h.id=report
$$;

CREATE OR REPLACE FUNCTION relay_hosted.usage_report_metrics(report uuid, f relay_hosted.usage_filter) RETURNS jsonb
    LANGUAGE sql STABLE SET search_path TO 'pg_catalog'
    AS $$
    WITH measured AS (
        SELECT r.bucket,count(*) AS requests,count(*) FILTER (WHERE r.inputs IS NOT NULL AND r.outputs IS NOT NULL) AS token_samples,
            count(*) FILTER (WHERE r.execution='completed') AS completed,
            count(*) FILTER (WHERE r.execution NOT IN ('reserved','dispatched')) AS finished,
            count(*) FILTER (WHERE r.partial) AS partial_tokens,
            sum(r.inputs::numeric+r.outputs) AS tokens,sum(r.spend) AS spend,
            count(*) FILTER (WHERE r.charged IS NULL) AS unsettled,
            relay_hosted.overview_activity(sum(r.inputs) FILTER (WHERE r.outputs IS NOT NULL),
                sum(r.outputs) FILTER (WHERE r.inputs IS NOT NULL),
                sum(r.cached) FILTER (WHERE r.inputs IS NOT NULL),sum(r.inputs) FILTER (WHERE r.cached IS NOT NULL),sum(r.writes),
                count(r.generation),sum(r.generated),sum(r.generation),sum(r.elapsed),count(r.first_token),sum(r.first_token)) AS activity,
            array_agg(DISTINCT r.key_id) FILTER (WHERE f IS NULL) AS keys,
            array_agg(DISTINCT r.model ORDER BY r.model) FILTER (WHERE f IS NULL) AS models,
            array_agg(DISTINCT r.protocol ORDER BY r.protocol) FILTER (WHERE f IS NULL AND r.protocol IS NOT NULL) AS protocols
        FROM relay_hosted.usage_reports h
        CROSS JOIN LATERAL relay_hosted.usage_report_window(h,f) w
        CROSS JOIN LATERAL relay_hosted.usage_report_matching(h,f,w.lo,w.hi) r
        WHERE h.id=report GROUP BY GROUPING SETS ((),(r.bucket))
    )
    SELECT jsonb_object_agg(coalesce(bucket,-1),jsonb_build_object(
        'requests',requests,'completed',completed,'finished',finished,
        'token_samples',token_samples,'partial_tokens',partial_tokens,
        'total_tokens',CASE WHEN requests=0 THEN '0' ELSE tokens::text END,
        'spend_micro_usd',coalesce(spend,0)::text,'unsettled',unsettled,'activity',activity))
    || coalesce((SELECT jsonb_build_object('choices',jsonb_build_object('key_ids',coalesce(to_jsonb(m.keys),'[]'),
        'models',coalesce(to_jsonb(m.models),'[]'),'protocols',coalesce(to_jsonb(m.protocols),'[]')))
        FROM measured m WHERE m.bucket IS NULL AND f IS NULL),'{}')
    FROM measured
$$;

DROP FUNCTION relay_hosted.usage_report_keys(relay_hosted.usage_reports);

CREATE FUNCTION relay_hosted.cached_usage_report_metrics(h relay_hosted.usage_reports,f relay_hosted.usage_filter)
    RETURNS jsonb LANGUAGE plpgsql SET search_path TO 'pg_catalog'
    AS $$
DECLARE filter_key jsonb:=to_jsonb(ROW(f.model,f.bucket,f.key_id,f.execution,f.accounting,f.protocol,f.transport,f.search,f.today)
    ::relay_hosted.usage_filter); result jsonb;
BEGIN
    SELECT c.metrics INTO result FROM relay_hosted.usage_report_totals c
    WHERE c.report_id=h.id AND c.selection=filter_key;
    IF FOUND THEN RETURN result; END IF;

    result:=relay_hosted.usage_report_metrics(h.id,f);
    -- Lock nothing on a cache hit. On a miss an expiring report can skip caching.
    INSERT INTO relay_hosted.usage_report_totals(report_id,slot,selection,metrics)
    SELECT r.id,(SELECT coalesce(max(c.slot),-1)+1 FROM relay_hosted.usage_report_totals c WHERE c.report_id=r.id),
        filter_key,result
    FROM (SELECT p.id FROM relay_hosted.usage_reports p WHERE p.id=h.id AND p.expires_at>clock_timestamp()
        FOR KEY SHARE SKIP LOCKED) r
    WHERE NOT EXISTS(SELECT FROM relay_hosted.usage_report_totals c WHERE c.report_id=h.id AND c.slot=15)
    ON CONFLICT (report_id,slot) DO NOTHING;
    RETURN result;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.usage_report_payload(
    h relay_hosted.usage_reports, f relay_hosted.usage_filter, before_id uuid, target uuid, view_kind text
) RETURNS jsonb
    LANGUAGE plpgsql SET search_path TO 'pg_catalog'
    AS $$
DECLARE n integer:=CASE h.hours WHEN 24 THEN 24 ELSE h.hours/24 END;
    page_size integer:=CASE WHEN view_kind='export' THEN 8192 ELSE 33 END;
    lower_at timestamptz; upper_at timestamptz; cursor_at timestamptz;
    metrics jsonb; choices jsonb; result jsonb; detail jsonb;
    empty_bucket jsonb:='{"requests":0,"completed":0,"finished":0,"token_samples":0,"partial_tokens":0,"total_tokens":"0","spend_micro_usd":"0","unsettled":0}';
BEGIN
    IF (f.today IS TRUE AND (h.hours<>24 OR f.bucket IS NOT NULL)) OR f.bucket NOT BETWEEN 0 AND n-1 THEN
        RETURN '{"error":"invalid_filter"}';
    END IF;
    SELECT w.lo,w.hi INTO lower_at,upper_at FROM relay_hosted.usage_report_window(h,f) w;
    IF before_id IS NOT NULL THEN
        SELECT r.started_at INTO cursor_at
        FROM relay_hosted.usage_report_matching(h,f,lower_at,upper_at,before_id) r;
        IF NOT FOUND THEN RETURN '{"error":"invalid_filter"}'; END IF;
    END IF;
    metrics:=relay_hosted.cached_usage_report_metrics(h,f);
    IF view_kind='export' AND (metrics->'-1'->>'requests')::bigint>8192 THEN
        RETURN '{"error":"report_too_large"}';
    END IF;
    result:=jsonb_build_object(
        'report_id',h.id,'hours',h.hours,'as_of_ms',(extract(epoch FROM h.as_of)*1000)::bigint,
        'from_ms',(extract(epoch FROM lower_at)*1000)::bigint,'to_ms',(extract(epoch FROM upper_at)*1000)::bigint,
        'model',f.model,'bucket',f.bucket,'key_id',f.key_id,'execution',f.execution,
        'accounting',f.accounting,'protocol',f.protocol,'transport',f.transport,'search',f.search,'today',f.today,
        'coverage','complete','currency','USD','precision',6,'totals',metrics->'-1');
    IF view_kind='overview' THEN
        choices:=CASE WHEN f.model IS NULL THEN metrics->'choices'
            ELSE relay_hosted.cached_usage_report_metrics(h,NULL)->'choices' END;
        SELECT jsonb_agg(coalesce(metrics->i::text,empty_bucket) ORDER BY i) INTO detail FROM generate_series(0,n-1) i;
        RETURN result || jsonb_build_object('buckets',detail,'keys',coalesce((
            SELECT jsonb_agg(jsonb_build_object('id',k.id,'name',k.label,
                'prefix','rlk_'||left(replace(k.id::text,'-',''),12)) ORDER BY k.label COLLATE "C",k.id)
            FROM jsonb_array_elements_text(choices->'key_ids') AS a(key_id)
            JOIN relay_hosted.customer_keys k ON k.id=a.key_id::uuid WHERE k.workspace_id=h.workspace_id),'[]'),
            'models',choices->'models','protocols',choices->'protocols');
    ELSIF view_kind='export' THEN
        result:=result || jsonb_build_object('from_utc',relay_hosted.usage_report_utc(lower_at),
            'to_utc',relay_hosted.usage_report_utc(upper_at),'as_of_utc',relay_hosted.usage_report_utc(h.as_of));
    END IF;
    SELECT coalesce(jsonb_agg(coalesce(p.saved,relay_hosted.usage_receipt_at(p.request_id,h.as_of))
        || CASE WHEN view_kind='export' THEN jsonb_build_object('started_at_utc',relay_hosted.usage_report_utc(p.started_at)) ELSE '{}' END
        ORDER BY p.started_at DESC,p.request_id DESC),'[]') INTO detail
    FROM (
        SELECT * FROM (
            (SELECT r.request_id,r.started_at,r.saved
             FROM relay_hosted.usage_report_live(h,f,lower_at,upper_at,cursor_at,before_id,target) r
             ORDER BY r.started_at DESC,r.request_id DESC LIMIT page_size)
            UNION ALL
            (SELECT r.request_id,r.started_at,r.saved
             FROM relay_hosted.usage_report_frozen(h,f,lower_at,upper_at,cursor_at,before_id,target) r
             ORDER BY r.started_at DESC,r.request_id DESC LIMIT page_size)
        ) rows
        ORDER BY started_at DESC,request_id DESC LIMIT page_size
    ) p;
    RETURN result || jsonb_build_object('items',detail);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.read_usage_report(
    origin text, provider uuid, binding bytea, token bytea, report uuid, f relay_hosted.usage_filter,
    before_id uuid, target uuid, view_kind text
) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE space uuid; result jsonb; h relay_hosted.usage_reports;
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
        OR f.protocol NOT IN ('responses','chat_completions','messages','gemini','gemini_interactions','images')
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
    -- Keep the header and its before-images alive only for this DB statement.
    SELECT * INTO h FROM relay_hosted.usage_reports r
    WHERE r.id=report AND r.workspace_id=space AND r.expires_at>clock_timestamp() FOR KEY SHARE;
    IF NOT FOUND THEN RETURN '{"error":"report_not_found"}'; END IF;
    RETURN relay_hosted.usage_report_payload(h,f,before_id,target,view_kind);
END $$;

REVOKE ALL ON FUNCTION relay_hosted.freeze_usage_receipt(), relay_hosted.usage_receipt_at(uuid,timestamptz),
    relay_hosted.usage_bucket(relay_hosted.usage_reports,timestamptz),
    relay_hosted.usage_report_window(relay_hosted.usage_reports,relay_hosted.usage_filter),
    relay_hosted.cached_usage_report_metrics(relay_hosted.usage_reports,relay_hosted.usage_filter),
    relay_hosted.usage_report_live(relay_hosted.usage_reports,relay_hosted.usage_filter,timestamptz,timestamptz,timestamptz,uuid,uuid),
    relay_hosted.usage_report_frozen(relay_hosted.usage_reports,relay_hosted.usage_filter,timestamptz,timestamptz,timestamptz,uuid,uuid),
    relay_hosted.usage_report_matching(relay_hosted.usage_reports,relay_hosted.usage_filter,timestamptz,timestamptz,uuid)
    FROM PUBLIC;

REVOKE ALL ON relay_hosted.usage_evidence, relay_hosted.usage_report_totals FROM PUBLIC;
