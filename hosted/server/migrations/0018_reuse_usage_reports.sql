DROP FUNCTION relay_hosted.start_usage_report(text,uuid,bytea,bytea,integer);

CREATE FUNCTION relay_hosted.start_usage_report(
    origin text, provider uuid, binding bytea, token bytea, width integer, refresh boolean DEFAULT false
) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    fresh_for constant interval := interval '2 minutes';
    space uuid;
    chosen smallint;
    report uuid;
    stamp timestamptz;
    utc_day timestamptz;
BEGIN
    SELECT a.workspace_id INTO space FROM relay_hosted.customer_account(origin,provider,binding,token) a;
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF width IS NULL OR width NOT IN (24,168,720) OR refresh IS NULL THEN RETURN '{"error":"invalid_filter"}'; END IF;

    -- Concurrent opens check for reuse after the previous build commits.
    BEGIN
        PERFORM pg_advisory_xact_lock(hashtextextended(space::text,29029));
    EXCEPTION WHEN lock_not_available THEN
        RETURN '{"error":"report_busy"}';
    END;
    stamp := date_trunc('milliseconds',clock_timestamp());
    utc_day := date_trunc('day',stamp,'UTC');

    IF NOT refresh THEN
        SELECT r.id INTO report FROM relay_hosted.usage_reports r
            WHERE r.workspace_id=space AND r.hours=width AND r.expires_at>stamp
                AND r.as_of>stamp-fresh_for AND (width<>24 OR r.as_of>=utc_day)
            ORDER BY r.as_of DESC,r.expires_at DESC,r.id DESC LIMIT 1;
    END IF;

    IF report IS NULL THEN
        IF (SELECT count(*) FROM relay_hosted.usage_reports r WHERE r.workspace_id=space AND r.expires_at>stamp)>=16
        THEN RETURN '{"error":"report_busy"}'; END IF;
        SELECT s.slot INTO chosen FROM relay_hosted.usage_report_slots s
            WHERE NOT EXISTS (SELECT FROM relay_hosted.usage_reports r WHERE r.slot=s.slot AND r.expires_at>stamp)
            ORDER BY s.slot LIMIT 1 FOR UPDATE OF s SKIP LOCKED;
        IF NOT FOUND THEN RETURN '{"error":"report_busy"}'; END IF;
        DELETE FROM relay_hosted.usage_reports r WHERE r.slot=chosen AND r.expires_at<=clock_timestamp();
        IF EXISTS (SELECT FROM relay_hosted.usage_reports r WHERE r.slot=chosen) THEN RETURN '{"error":"report_busy"}'; END IF;
        report := relay_hosted.save_usage_report(space,chosen,width,stamp);
        IF report IS NULL THEN RETURN '{"error":"report_too_large"}'; END IF;
    END IF;

    RETURN (SELECT jsonb_build_object(
        'report_id',r.id,
        'reuse_for_ms',greatest(0,floor(extract(epoch FROM (
            least(r.as_of+fresh_for,r.expires_at,CASE WHEN width=24 THEN utc_day+interval '24 hours' END)
            -clock_timestamp()))*1000)::integer))
        FROM relay_hosted.usage_reports r WHERE r.id=report);
END $$;

REVOKE ALL ON FUNCTION relay_hosted.start_usage_report(text,uuid,bytea,bytea,integer,boolean) FROM PUBLIC;
