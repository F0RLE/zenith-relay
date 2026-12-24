-- Chart buckets move with the report's millisecond anchor, not UTC midnight.
-- Retain up to twelve occupied cells per hourly model row. They expire with
-- that row. Never round a report boundary or use a projection from its future.
CREATE TYPE relay_hosted.usage_cell AS (
    stamp timestamptz, model text COLLATE "C", keys uuid[], protocols text[],
    requests bigint, completed bigint, finished bigint, samples bigint, partial_samples bigint,
    pending bigint, unsettled bigint, inputs numeric, outputs numeric, cached numeric,
    cached_base numeric, writes numeric, spend numeric, speeds bigint, generated numeric,
    generation numeric, elapsed numeric, first_samples bigint, first_ms numeric,
    first_observation timestamptz, last_observation timestamptz
);
ALTER TABLE relay_hosted.usage_periods
    ADD COLUMN built_xid xid8,
    ADD COLUMN summary relay_hosted.usage_cell,
    ADD COLUMN cells relay_hosted.usage_cell[];

-- The projector and the exact, snapshot-aware remainder use the same sums.
-- A missing report is an internal rebuild; no live customer lookup uses it.
CREATE FUNCTION relay_hosted.usage_cells(space uuid, lo timestamptz, hi timestamptz,
    h relay_hosted.usage_reports, f relay_hosted.usage_filter)
RETURNS SETOF relay_hosted.usage_cell LANGUAGE sql STABLE SET search_path TO 'pg_catalog' AS $$
    WITH samples AS (
        SELECT date_bin(interval '5 minutes',e.started_at,'epoch'::timestamptz) AS stamp,
            e.model,e.key_id,e.protocol,e.execution,e.accounting,e.charged,e.inputs,e.outputs,e.cached,
            (e.cache->>'write_tokens')::bigint AS writes,
            NOT e.image_generation AND NOT e.late AND e.basis IS DISTINCT FROM 'provider_final'
                AND (e.inputs IS NOT NULL OR e.outputs IS NOT NULL) AS partial,
            CASE WHEN e.close_id IS NOT NULL THEN e.charged::numeric-coalesce(e.credit,0) END AS spend,
            t.generation_ms AS generation,t.generation_tokens AS generated,t.elapsed_ms AS elapsed,
            t.first_token_ms AS first_token,t.observed_at
        FROM relay_hosted.usage_evidence e
        LEFT JOIN relay_hosted.text_completion_timings t ON t.request_id=e.request_id
            AND e.execution='completed' AND t.generation_ms IS NOT NULL
        WHERE h.id IS NULL AND e.workspace_id=space AND e.started_at>=lo AND e.started_at<hi
        UNION ALL
        SELECT h.as_of-h.hours*interval '1 hour'+r.bucket*
                CASE WHEN h.hours=24 THEN interval '1 hour' ELSE interval '24 hours' END,
            r.model,r.key_id,r.protocol,r.execution,r.accounting,r.charged,r.inputs,r.outputs,r.cached,
            r.writes,r.partial,r.spend,r.generation,r.generated,r.elapsed,r.first_token,NULL::timestamptz
        FROM relay_hosted.usage_report_matching(h,f,lo,hi) r
        WHERE h.id IS NOT NULL AND h.workspace_id=space
    )
    SELECT stamp,model,array_agg(DISTINCT key_id) FILTER (WHERE f IS NULL AND (h.id IS NOT NULL OR hi-lo=interval '1 hour')),
        array_agg(DISTINCT protocol) FILTER (WHERE f IS NULL AND protocol IS NOT NULL
            AND (h.id IS NOT NULL OR hi-lo=interval '1 hour')),
        count(*),count(*) FILTER (WHERE execution='completed'),
        count(*) FILTER (WHERE execution NOT IN ('reserved','dispatched')),
        count(*) FILTER (WHERE inputs IS NOT NULL AND outputs IS NOT NULL),count(*) FILTER (WHERE partial),
        count(*) FILTER (WHERE accounting IN ('pending','held')),count(*) FILTER (WHERE charged IS NULL),
        sum(inputs) FILTER (WHERE outputs IS NOT NULL),sum(outputs) FILTER (WHERE inputs IS NOT NULL),
        sum(cached) FILTER (WHERE inputs IS NOT NULL),sum(inputs) FILTER (WHERE cached IS NOT NULL),
        sum(writes),coalesce(sum(spend),0),count(generation),sum(generated),sum(generation)::numeric,
        sum(elapsed)::numeric,count(first_token),sum(first_token)::numeric,min(observed_at),max(observed_at)
    FROM samples GROUP BY GROUPING SETS ((stamp,model),(model))
    -- A NULL stamp denotes the full model total, only used when projecting.
    HAVING CASE WHEN grouping(stamp)=1 THEN h.id IS NULL
        ELSE h.id IS NOT NULL OR hi-lo=interval '1 hour' END
$$;

-- Reuse the existing queue, staging transaction, partitioning and retention.
-- Daily rows need only their original totals; the wallet uses posting time.
CREATE OR REPLACE FUNCTION relay_hosted.build_usage_period(space uuid, target timestamp, whole_day boolean)
    RETURNS void LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
DECLARE m smallint:=extract(month FROM target);
    lo timestamptz:=target AT TIME ZONE 'UTC';
    hi timestamptz:=lo+CASE WHEN whole_day THEN interval '24 hours' ELSE interval '1 hour' END;
BEGIN
    DELETE FROM relay_hosted.usage_periods
        WHERE (month_utc,workspace_id,daily,bucket)=(m,space,whole_day,target);
    DELETE FROM relay_hosted.wallet_periods
        WHERE (month_utc,workspace_id,daily,bucket)=(m,space,whole_day,target);

    -- Store a single occupied bin only once. A dense hour has a compact
    -- summary so reading a month doesn't unnest 8,640 bins per model.
    WITH pieces AS MATERIALIZED (SELECT * FROM relay_hosted.usage_cells(space,lo,hi,NULL,NULL)),
    detail AS (
        SELECT p.model,array_agg(p::relay_hosted.usage_cell ORDER BY p.stamp) AS bins
        FROM pieces p WHERE p.stamp IS NOT NULL GROUP BY p.model
    )
    INSERT INTO relay_hosted.usage_periods(month_utc,workspace_id,daily,bucket,model,requests,unsettled,
        samples,partial_samples,inputs,outputs,cached,cached_base,writes,spend_micro_usd,built_xid,summary,cells)
    SELECT m,space,whole_day,target,c.model,c.requests,c.pending,c.samples,c.partial_samples,
        c.inputs,c.outputs,c.cached,c.cached_base,c.writes,c.spend,
        CASE WHEN NOT whole_day THEN pg_current_xact_id() END,
        CASE WHEN cardinality(d.bins)=1 THEN d.bins[1] WHEN NOT whole_day THEN c::relay_hosted.usage_cell END,
        CASE WHEN cardinality(d.bins)>1 THEN d.bins END
    FROM pieces c LEFT JOIN detail d USING(model) WHERE c.stamp IS NULL;

    INSERT INTO relay_hosted.wallet_periods
    SELECT m,space,whole_day,target,count(*),sum(available),sum(held),sum(refund),
        sum(greatest(0,amount)),sum(greatest(0,-amount))
    FROM (
        SELECT t.id,sum(p.amount_micro_usd) amount,
            sum(CASE WHEN a.account_kind='customer_available' THEN p.amount_micro_usd ELSE 0 END) available,
            sum(CASE WHEN a.account_kind IN ('customer_reserved','customer_refund_reserved')
                THEN p.amount_micro_usd ELSE 0 END) held,
            sum(CASE WHEN a.account_kind='customer_refund_reserved' THEN p.amount_micro_usd ELSE 0 END) refund
        FROM relay_hosted.journal_transactions t JOIN relay_hosted.journal_postings p ON p.transaction_id=t.id
        JOIN relay_hosted.ledger_accounts a ON a.id=p.account_id AND a.workspace_id=t.workspace_id
        WHERE t.workspace_id=space AND t.created_at>=lo AND t.created_at<hi GROUP BY t.id
    ) changes HAVING count(*)>0;
END $$;

-- Existing headers stay readable during upgrade. Reuse the paged backfill;
-- rows without cells are read from evidence until they have been replaced.
INSERT INTO relay_hosted.usage_period_backfill(workspace_id,before_at)
    SELECT id,clock_timestamp() FROM relay_hosted.workspaces ORDER BY id LIMIT 1
    ON CONFLICT (singleton) DO UPDATE SET workspace_id=excluded.workspace_id,before_at=excluded.before_at;

-- Removal of a cache or timing sample must also invalidate its UTC hour.
CREATE OR REPLACE FUNCTION relay_hosted.notify_usage() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE space uuid; started timestamptz; rid uuid;
BEGIN
    IF TG_TABLE_NAME='request_diagnostics' THEN
        PERFORM pg_notify('relay_usage_changed','');
        RETURN NULL;
    ELSIF TG_TABLE_NAME='text_requests' THEN
        space:=NEW.workspace_id;
        started:=NEW.started_at;
    ELSE
        IF TG_TABLE_NAME='journal_transactions' THEN
            PERFORM relay_hosted.mark_usage_period(NEW.workspace_id,NEW.created_at);
            IF NEW.operation_kind NOT IN ('request_credit','request_close') THEN RETURN NULL; END IF;
        END IF;
        rid:=CASE WHEN TG_OP='DELETE' THEN OLD.request_id ELSE NEW.request_id END;
        SELECT r.workspace_id,r.started_at INTO space,started FROM relay_hosted.text_requests r WHERE r.id=rid;
    END IF;
    IF space IS NOT NULL THEN
        PERFORM relay_hosted.mark_usage_period(space,started);
        PERFORM pg_notify('relay_usage_changed',relay_hosted.usage_signal_scope(space));
    END IF;
    RETURN NULL;
END $$;
CREATE OR REPLACE TRIGGER notify_usage_timings AFTER INSERT OR UPDATE OR DELETE ON relay_hosted.text_completion_timings
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.notify_usage();
CREATE OR REPLACE TRIGGER notify_usage_cache AFTER INSERT OR UPDATE OR DELETE ON relay_hosted.text_cache_evidence
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.notify_usage();

-- Only whole, clean hours visible to the report can supply cells. Missing
-- hours, the two partial ends and every cell straddling a chart boundary
-- are read via the same live/frozen selection used by pages and exports.
CREATE FUNCTION relay_hosted.usage_report_parts(h relay_hosted.usage_reports,f relay_hosted.usage_filter)
    RETURNS TABLE(projected boolean,cell relay_hosted.usage_cell,chart_bucket integer)
    LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog' AS $$
DECLARE lo timestamptz; hi timestamptz; step interval; width constant interval:=interval '5 minutes';
BEGIN
    SELECT w.lo,w.hi INTO lo,hi FROM relay_hosted.usage_report_window(h,f) w;
    IF lo>=hi THEN RETURN; END IF;
    IF coalesce(f.key_id::text,f.execution,f.accounting,f.protocol,f.transport,f.search) IS NOT NULL THEN
        RETURN QUERY SELECT false,c,relay_hosted.usage_bucket(h,c.stamp)
            FROM relay_hosted.usage_cells(h.workspace_id,lo,hi,h,f) c;
        RETURN;
    END IF;
    step:=CASE WHEN h.hours=24 THEN interval '1 hour' ELSE interval '24 hours' END;
    RETURN QUERY
    WITH hours AS NOT MATERIALIZED (
        SELECT p.bucket AT TIME ZONE 'UTC' AS starts,p.model,p.summary,p.cells,p.built_xid
        FROM relay_hosted.usage_periods p
        WHERE p.workspace_id=h.workspace_id AND NOT p.daily
            AND p.month_utc IN (SELECT extract(month FROM m)::smallint FROM generate_series(
                date_trunc('month',lo AT TIME ZONE 'UTC'),hi AT TIME ZONE 'UTC',interval '1 month') m)
            AND p.bucket>=greatest(date_trunc('hour',lo AT TIME ZONE 'UTC'),
                date_trunc('hour',statement_timestamp() AT TIME ZONE 'UTC')-interval '719 hours')
            AND p.bucket<hi AT TIME ZONE 'UTC'
    ), valid AS (
        SELECT starts FROM hours p WHERE NOT EXISTS(SELECT FROM relay_hosted.usage_period_jobs j
            WHERE j.workspace_id=h.workspace_id AND j.bucket=p.starts AT TIME ZONE 'UTC')
        GROUP BY starts HAVING bool_and((p.summary).requests IS NOT NULL AND p.built_xid IS NOT NULL
            AND pg_visible_in_snapshot(p.built_xid,h.visibility)
            AND ((p.summary).first_observation IS NULL OR (p.summary).first_observation>h.as_of-interval '720 hours')
            AND ((p.summary).last_observation IS NULL OR (p.summary).last_observation<h.as_of))
    ), cuts AS (
        SELECT range_agg(tstzrange(b,b+width,'[)')) AS edges
        FROM generate_series(h.as_of-h.hours*interval '1 hour',h.as_of,step) boundary
        CROSS JOIN LATERAL (SELECT date_bin(width,boundary,'epoch'::timestamptz) b) bin
        WHERE b<>boundary
    ), coverage AS MATERIALIZED (
        SELECT (coalesce(range_agg(tstzrange(starts,starts+interval '1 hour','[)')),'{}')
            * tstzmultirange(tstzrange(lo,hi,'[)'))) - coalesce((SELECT edges FROM cuts),'{}') AS covered
        FROM valid
    )
    SELECT true,c,relay_hosted.usage_bucket(h,coalesce(c.stamp,p.starts))
    FROM hours p CROSS JOIN coverage v
    CROSS JOIN LATERAL unnest(CASE WHEN p.cells IS NULL OR
        tstzrange(p.starts,p.starts+interval '1 hour','[)') <@ v.covered
        THEN ARRAY[p.summary] ELSE p.cells END) c
    WHERE (f.model IS NULL OR f.model=p.model) AND coalesce(c.stamp,p.starts) <@ v.covered
    UNION ALL
    SELECT false,c,relay_hosted.usage_bucket(h,c.stamp) FROM coverage v
    CROSS JOIN LATERAL unnest(tstzmultirange(tstzrange(lo,hi,'[)'))-v.covered) gap
    CROSS JOIN LATERAL relay_hosted.usage_cells(h.workspace_id,lower(gap),upper(gap),h,f) c;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.usage_report_metrics(report uuid, f relay_hosted.usage_filter) RETURNS jsonb
    LANGUAGE sql STABLE SET search_path TO 'pg_catalog' AS $$
    WITH parts AS MATERIALIZED (
        SELECT p.chart_bucket AS bucket,(p.cell).*
        FROM relay_hosted.usage_reports h CROSS JOIN LATERAL relay_hosted.usage_report_parts(h,f) p
        WHERE h.id=report
    ), measured AS (
        SELECT bucket,coalesce(sum(requests),0) AS requests,coalesce(sum(samples),0) AS token_samples,
            coalesce(sum(completed),0) AS completed,coalesce(sum(finished),0) AS finished,
            coalesce(sum(partial_samples),0) AS partial_tokens,sum(inputs+outputs) AS tokens,
            sum(spend) AS spend,coalesce(sum(unsettled),0) AS unsettled,
            relay_hosted.overview_activity(sum(inputs),sum(outputs),sum(cached),sum(cached_base),sum(writes),
                coalesce(sum(speeds),0)::bigint,sum(generated),sum(generation),sum(elapsed),
                coalesce(sum(first_samples),0)::bigint,sum(first_ms)) AS activity
        FROM parts GROUP BY GROUPING SETS ((),(bucket))
    )
    SELECT jsonb_object_agg(coalesce(bucket,-1),jsonb_build_object(
        'requests',requests,'completed',completed,'finished',finished,
        'token_samples',token_samples,'partial_tokens',partial_tokens,
        'total_tokens',CASE WHEN requests=0 THEN '0' ELSE tokens::text END,
        'spend_micro_usd',coalesce(spend,0)::text,'unsettled',unsettled,'activity',activity))
    || CASE WHEN f IS NULL THEN jsonb_build_object('choices',jsonb_build_object(
        'key_ids',ARRAY(SELECT DISTINCT k FROM parts p CROSS JOIN LATERAL unnest(p.keys) k ORDER BY k),
        'models',ARRAY(SELECT DISTINCT model FROM parts ORDER BY model),
        'protocols',ARRAY(SELECT DISTINCT v FROM parts p CROSS JOIN LATERAL unnest(p.protocols) v ORDER BY v)))
        ELSE '{}'::jsonb END
    FROM measured
$$;
REVOKE ALL ON FUNCTION relay_hosted.usage_cells(uuid,timestamptz,timestamptz,relay_hosted.usage_reports,relay_hosted.usage_filter),
    relay_hosted.usage_report_parts(relay_hosted.usage_reports,relay_hosted.usage_filter) FROM PUBLIC;
