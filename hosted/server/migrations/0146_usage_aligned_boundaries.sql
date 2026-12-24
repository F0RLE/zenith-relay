-- A chart boundary at e.g. 10:35 splits the hour even though it does not
-- split a five-minute cell. Use both sides' cells, not a single hourly sum.
CREATE OR REPLACE FUNCTION relay_hosted.usage_report_parts(h relay_hosted.usage_reports,f relay_hosted.usage_filter)
    RETURNS TABLE(projected boolean,cell relay_hosted.usage_cell,chart_bucket integer)
    LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog' AS $$
DECLARE lo timestamptz; hi timestamptz; step interval; width constant interval:=interval '5 minutes';
    split_hours timestamptz[]:='{}';
BEGIN
    SELECT w.lo,w.hi INTO lo,hi FROM relay_hosted.usage_report_window(h,f) w;
    IF lo>=hi THEN RETURN; END IF;
    IF coalesce(f.key_id::text,f.execution,f.accounting,f.protocol,f.transport,f.search) IS NOT NULL THEN
        RETURN QUERY SELECT false,c,relay_hosted.usage_bucket(h,c.stamp)
            FROM relay_hosted.usage_cells(h.workspace_id,lo,hi,h,f) c;
        RETURN;
    END IF;
    step:=CASE WHEN h.hours=24 THEN interval '1 hour' ELSE interval '24 hours' END;
    IF h.as_of=date_bin(width,h.as_of,'epoch'::timestamptz) AND h.as_of<>date_trunc('hour',h.as_of,'UTC') THEN
        split_hours:=ARRAY(SELECT date_trunc('hour',boundary,'UTC')
            FROM generate_series(h.as_of-h.hours*interval '1 hour',h.as_of,step) boundary);
    END IF;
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
        (p.starts<>ALL(split_hours) AND tstzrange(p.starts,p.starts+interval '1 hour','[)') <@ v.covered)
        THEN ARRAY[p.summary] ELSE p.cells END) c
    WHERE (f.model IS NULL OR f.model=p.model) AND coalesce(c.stamp,p.starts) <@ v.covered
    UNION ALL
    SELECT false,c,relay_hosted.usage_bucket(h,c.stamp) FROM coverage v
    CROSS JOIN LATERAL unnest(tstzmultirange(tstzrange(lo,hi,'[)'))-v.covered) gap
    CROSS JOIN LATERAL relay_hosted.usage_cells(h.workspace_id,lower(gap),upper(gap),h,f) c;
END $$;

-- Preserve report IDs, visibility and receipts. Recompute affected totals on demand.
DELETE FROM relay_hosted.usage_report_totals t USING relay_hosted.usage_reports h
WHERE t.report_id=h.id AND h.as_of=date_bin(interval '5 minutes',h.as_of,'epoch'::timestamptz)
    AND h.as_of<>date_trunc('hour',h.as_of,'UTC');
