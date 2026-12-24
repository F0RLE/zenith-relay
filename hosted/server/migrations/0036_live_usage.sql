CREATE FUNCTION relay_hosted.usage_signal_scope(space uuid) RETURNS text
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$ SELECT encode(sha256(uuid_send(space)), 'hex') $$;

CREATE FUNCTION relay_hosted.notify_usage() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE space uuid;
BEGIN
    IF TG_TABLE_NAME='request_diagnostics' THEN
        PERFORM pg_notify('relay_usage_changed','');
        RETURN NULL;
    ELSIF TG_TABLE_NAME='text_requests' THEN
        space:=NEW.workspace_id;
    ELSIF TG_TABLE_NAME='journal_transactions' THEN
        space:=NEW.workspace_id;
    ELSE
        SELECT r.workspace_id INTO space FROM relay_hosted.text_requests r WHERE r.id=NEW.request_id;
    END IF;
    IF space IS NOT NULL THEN
        PERFORM pg_notify('relay_usage_changed',relay_hosted.usage_signal_scope(space));
    END IF;
    RETURN NULL;
END $$;

CREATE TRIGGER notify_usage_admitted AFTER INSERT ON relay_hosted.text_requests
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.notify_usage();
CREATE TRIGGER notify_usage_changed AFTER UPDATE ON relay_hosted.text_requests FOR EACH ROW
    WHEN ((OLD.execution,OLD.accounting,OLD.basis,OLD.input_tokens,OLD.cached_tokens,OLD.output_tokens,OLD.charged,OLD.cache_priced)
        IS DISTINCT FROM (NEW.execution,NEW.accounting,NEW.basis,NEW.input_tokens,NEW.cached_tokens,NEW.output_tokens,NEW.charged,NEW.cache_priced))
    EXECUTE FUNCTION relay_hosted.notify_usage();
CREATE TRIGGER notify_usage_late AFTER INSERT ON relay_hosted.text_late_usage
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.notify_usage();
CREATE TRIGGER notify_usage_credit AFTER INSERT ON relay_hosted.journal_transactions FOR EACH ROW
    WHEN (NEW.operation_kind='request_credit') EXECUTE FUNCTION relay_hosted.notify_usage();
CREATE TRIGGER notify_usage_timings AFTER INSERT OR UPDATE ON relay_hosted.text_completion_timings
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.notify_usage();
CREATE TRIGGER notify_usage_cache AFTER INSERT OR UPDATE ON relay_hosted.text_cache_evidence
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.notify_usage();
CREATE TRIGGER notify_usage_terminal_cache AFTER INSERT ON relay_hosted.text_terminal_cache_evidence
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.notify_usage();
CREATE TRIGGER notify_usage_storage AFTER INSERT ON relay_hosted.gemini_cache_usage
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.notify_usage();
CREATE TRIGGER notify_usage_diagnostics AFTER INSERT ON relay_hosted.request_diagnostics
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.notify_usage();

CREATE FUNCTION relay_hosted.owner_usage_signal(origin text, tag bytea) RETURNS boolean
    LANGUAGE sql STABLE SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$ SELECT CASE WHEN relay_hosted.owner_usage_session(origin,tag) THEN true END $$;

CREATE FUNCTION relay_hosted.customer_usage_signal(origin text, provider uuid, binding bytea, token bytea) RETURNS jsonb
    LANGUAGE sql STABLE SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    SELECT to_jsonb(relay_hosted.usage_signal_scope(a.workspace_id))
    FROM relay_hosted.customer_account(origin,provider,binding,token) a
$$;

-- Automatic reads share two rotating generations per workspace and width.
-- Only explicit snapshots are kept for their full lifetime.
ALTER TABLE relay_hosted.usage_reports ADD COLUMN rolling boolean NOT NULL DEFAULT false;

CREATE FUNCTION relay_hosted.start_usage_snapshot(
    origin text, provider uuid, binding bytea, token bytea, width integer, refresh boolean, live boolean
) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE
    space uuid;
    chosen smallint;
    expired uuid;
    report uuid;
    now_at timestamptz;
    stamp timestamptz;
    utc_day timestamptz;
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
    stamp:=date_trunc('milliseconds',now_at);
    utc_day:=date_trunc('day',stamp,'UTC');
    IF NOT refresh OR live THEN
        SELECT r.id INTO report FROM relay_hosted.usage_reports r
        WHERE r.workspace_id=space AND r.hours=width AND r.expires_at>now_at AND r.rolling=live
            AND r.as_of>now_at-fresh_for AND (width<>24 OR r.as_of>=utc_day)
        ORDER BY r.as_of DESC,r.expires_at DESC,r.id DESC LIMIT 1;
    END IF;
    IF report IS NULL THEN
        IF live THEN
            SELECT r.id INTO expired FROM relay_hosted.usage_reports r
            WHERE r.workspace_id=space AND r.hours=width AND r.rolling
            ORDER BY r.as_of DESC,r.id DESC OFFSET 1 LIMIT 1;
            IF FOUND THEN
                SELECT s.slot INTO chosen
                FROM relay_hosted.usage_report_slots s JOIN relay_hosted.usage_reports r USING(slot)
                WHERE r.id=expired FOR UPDATE OF s,r SKIP LOCKED;
                IF NOT FOUND THEN RETURN '{"error":"report_busy"}'; END IF;
            END IF;
        ELSIF (SELECT count(*) FROM relay_hosted.usage_reports r WHERE r.workspace_id=space
            AND r.expires_at>now_at AND NOT r.rolling)>=16 THEN
            RETURN '{"error":"report_busy"}';
        END IF;
        IF chosen IS NULL THEN
            SELECT s.slot INTO chosen FROM relay_hosted.usage_report_slots s
            WHERE NOT EXISTS (SELECT FROM relay_hosted.usage_reports r WHERE r.slot=s.slot)
            ORDER BY s.slot LIMIT 1 FOR UPDATE OF s SKIP LOCKED;
            IF NOT FOUND THEN
                SELECT s.slot,r.id INTO chosen,expired
                FROM relay_hosted.usage_report_slots s JOIN relay_hosted.usage_reports r USING(slot)
                WHERE r.expires_at<=now_at ORDER BY r.expires_at LIMIT 1 FOR UPDATE OF s,r SKIP LOCKED;
                IF NOT FOUND THEN RETURN '{"error":"report_busy"}'; END IF;
            END IF;
        END IF;
        IF expired IS NOT NULL THEN DELETE FROM relay_hosted.usage_reports r WHERE r.id=expired; END IF;
        INSERT INTO relay_hosted.usage_reports(slot,workspace_id,as_of,hours,visibility,rolling)
            VALUES(chosen,space,stamp,width,pg_current_snapshot(),live) RETURNING id INTO report;
    END IF;
    RETURN (SELECT jsonb_build_object('report_id',r.id,'reuse_for_ms',greatest(0,floor(extract(epoch FROM (
        least(r.as_of+fresh_for,r.expires_at,CASE WHEN width=24 THEN utc_day+interval '24 hours' END)
        -clock_timestamp()))*1000)::integer)) FROM relay_hosted.usage_reports r WHERE r.id=report);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.start_usage_report(
    origin text, provider uuid, binding bytea, token bytea, width integer, refresh boolean DEFAULT false
) RETURNS jsonb
    LANGUAGE sql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$ SELECT relay_hosted.start_usage_snapshot(origin,provider,binding,token,width,refresh,false) $$;

CREATE FUNCTION relay_hosted.pin_usage_report(
    origin text, provider uuid, binding bytea, token bytea, report uuid
) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE space uuid; live boolean;
BEGIN
    SELECT a.workspace_id INTO space FROM relay_hosted.customer_account(origin,provider,binding,token) a;
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF NOT pg_try_advisory_xact_lock(hashtextextended(space::text,29029)) THEN
        RETURN '{"error":"report_busy"}';
    END IF;
    SELECT r.rolling INTO live FROM relay_hosted.usage_reports r
    WHERE r.id=report AND r.workspace_id=space AND r.expires_at>clock_timestamp();
    IF NOT FOUND THEN RETURN '{"error":"report_not_found"}'; END IF;
    IF live THEN
        IF (SELECT count(*) FROM relay_hosted.usage_reports r WHERE r.workspace_id=space
            AND r.expires_at>clock_timestamp() AND NOT r.rolling)>=16 THEN
            RETURN '{"error":"report_busy"}';
        END IF;
        UPDATE relay_hosted.usage_reports r SET rolling=false,expires_at=clock_timestamp()+interval '10 minutes'
        WHERE r.id=report AND r.workspace_id=space AND r.expires_at>clock_timestamp();
        IF NOT FOUND THEN RETURN '{"error":"report_not_found"}'; END IF;
    END IF;
    RETURN jsonb_build_object('report_id',report);
END $$;

REVOKE ALL ON FUNCTION relay_hosted.usage_signal_scope(uuid), relay_hosted.notify_usage(),
    relay_hosted.owner_usage_signal(text,bytea), relay_hosted.customer_usage_signal(text,uuid,bytea,bytea),
    relay_hosted.start_usage_snapshot(text,uuid,bytea,bytea,integer,boolean,boolean),
    relay_hosted.pin_usage_report(text,uuid,bytea,bytea,uuid) FROM PUBLIC;
