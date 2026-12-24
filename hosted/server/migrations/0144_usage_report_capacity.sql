-- The installation's 96 slots protect long-lived snapshots, not browser tabs.
-- Keep the existing visibility cut, receipts, cached metrics and report IDs.
ALTER TABLE relay_hosted.usage_reports ALTER COLUMN slot DROP NOT NULL;
UPDATE relay_hosted.usage_reports SET slot=NULL WHERE rolling;
ALTER TABLE relay_hosted.usage_reports ADD CONSTRAINT usage_slot_kind
    CHECK (rolling=(slot IS NULL));
CREATE INDEX usage_rolling_workspace ON relay_hosted.usage_reports(workspace_id,hours,as_of DESC,id DESC)
    WHERE rolling;
CREATE INDEX usage_expiration ON relay_hosted.usage_reports(expires_at);

-- Call while holding the workspace registration lock. A busy or expired slot
-- that is still being read must not stall another workspace.
CREATE FUNCTION relay_hosted.claim_usage_slot(space uuid, at_time timestamptz) RETURNS smallint
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
DECLARE chosen smallint; expired uuid;
BEGIN
    IF (SELECT count(*) FROM relay_hosted.usage_reports r
        WHERE r.workspace_id=space AND r.expires_at>at_time AND NOT r.rolling)>=16 THEN
        RETURN NULL;
    END IF;
    SELECT s.slot INTO chosen FROM relay_hosted.usage_report_slots s
    WHERE NOT EXISTS (SELECT FROM relay_hosted.usage_reports r WHERE r.slot=s.slot)
    ORDER BY s.slot LIMIT 1 FOR UPDATE OF s SKIP LOCKED;
    IF NOT FOUND THEN
        SELECT s.slot,r.id INTO chosen,expired
        FROM relay_hosted.usage_report_slots s JOIN relay_hosted.usage_reports r USING(slot)
        WHERE r.expires_at<=at_time ORDER BY r.expires_at LIMIT 1 FOR UPDATE OF s,r SKIP LOCKED;
        IF NOT FOUND THEN RETURN NULL; END IF;
        DELETE FROM relay_hosted.usage_reports r WHERE r.id=expired;
    END IF;
    RETURN chosen;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.claim_usage_slot(uuid,timestamptz) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.start_usage_snapshot(
    origin text, provider uuid, binding bytea, token bytea, width integer, refresh boolean, live boolean
) RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE space uuid; chosen smallint; expired uuid; report uuid; now_at timestamptz; utc_day timestamptz;
    fresh_for interval:=CASE WHEN live THEN interval '250 milliseconds' ELSE interval '2 minutes' END;
BEGIN
    SELECT a.workspace_id INTO space FROM relay_hosted.customer_account(origin,provider,binding,token) a;
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF width IS NULL OR width NOT IN (24,168,720) OR refresh IS NULL OR live IS NULL
    THEN RETURN '{"error":"invalid_filter"}'; END IF;
    BEGIN
        PERFORM pg_advisory_xact_lock(hashtextextended(space::text,29029));
    EXCEPTION WHEN lock_not_available THEN
        RETURN '{"error":"report_busy"}';
    END;
    now_at:=clock_timestamp();
    utc_day:=date_trunc('day',now_at,'UTC');
    IF NOT refresh OR live THEN
        SELECT r.id INTO report FROM relay_hosted.usage_reports r
        WHERE r.workspace_id=space AND r.hours=width AND r.expires_at>now_at AND r.rolling=live
            AND r.as_of>now_at-fresh_for AND (width<>24 OR r.as_of>=utc_day)
        ORDER BY r.as_of DESC,r.expires_at DESC,r.id DESC LIMIT 1;
    END IF;
    IF report IS NULL THEN
        IF live THEN
            -- Keep the previous page usable during an in-place refresh.
            SELECT r.id INTO expired FROM relay_hosted.usage_reports r
            WHERE r.workspace_id=space AND r.hours=width AND r.rolling
            ORDER BY r.as_of DESC,r.id DESC OFFSET 1 LIMIT 1;
            IF FOUND THEN
                DELETE FROM relay_hosted.usage_reports r WHERE r.id IN (
                    SELECT p.id FROM relay_hosted.usage_reports p
                    WHERE p.id=expired AND p.rolling FOR UPDATE SKIP LOCKED);
                IF NOT FOUND THEN RETURN '{"error":"report_busy"}'; END IF;
            END IF;
        ELSE
            chosen:=relay_hosted.claim_usage_slot(space,now_at);
            IF chosen IS NULL THEN RETURN '{"error":"report_busy"}'; END IF;
        END IF;
        INSERT INTO relay_hosted.usage_reports(slot,workspace_id,as_of,hours,visibility,rolling)
        VALUES(chosen,space,date_trunc('milliseconds',now_at),width,pg_current_snapshot(),live)
        RETURNING id INTO report;
    END IF;
    RETURN (SELECT jsonb_build_object('report_id',r.id,'reuse_for_ms',greatest(0,floor(extract(epoch FROM (
        least(r.as_of+fresh_for,r.expires_at,CASE WHEN width=24 THEN utc_day+interval '24 hours' END)
        -clock_timestamp()))*1000)::integer)) FROM relay_hosted.usage_reports r WHERE r.id=report);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.pin_usage_report(
    origin text, provider uuid, binding bytea, token bytea, report uuid
) RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE space uuid; live boolean; chosen smallint; now_at timestamptz;
BEGIN
    SELECT a.workspace_id INTO space FROM relay_hosted.customer_account(origin,provider,binding,token) a;
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF NOT pg_try_advisory_xact_lock(hashtextextended(space::text,29029)) THEN
        RETURN '{"error":"report_busy"}';
    END IF;
    now_at:=clock_timestamp();
    SELECT r.rolling INTO live FROM relay_hosted.usage_reports r
    WHERE r.id=report AND r.workspace_id=space AND r.expires_at>now_at FOR KEY SHARE;
    IF NOT FOUND THEN RETURN '{"error":"report_not_found"}'; END IF;
    IF live THEN
        chosen:=relay_hosted.claim_usage_slot(space,now_at);
        IF chosen IS NULL THEN RETURN '{"error":"report_busy"}'; END IF;
        UPDATE relay_hosted.usage_reports r
        SET rolling=false,slot=chosen,expires_at=now_at+interval '10 minutes'
        WHERE r.id=report;
    END IF;
    RETURN jsonb_build_object('report_id',report);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.prune_usage_reports() RETURNS void
    LANGUAGE sql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
    WITH expired AS MATERIALIZED (
        SELECT r.id FROM relay_hosted.usage_reports r WHERE r.expires_at<=statement_timestamp()
        ORDER BY r.expires_at LIMIT 64 FOR UPDATE SKIP LOCKED
    )
    DELETE FROM relay_hosted.usage_reports r USING expired e WHERE r.id=e.id
$$;
