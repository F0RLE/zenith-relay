-- The executor drops the response stream before recording an interruption.
-- Its proxy connection is gone even when the supplier may still be running.
-- Do not release that supplier, workspace permit or financial hold early.
CREATE OR REPLACE FUNCTION relay_hosted.release_proxy_turn() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
BEGIN
    DELETE FROM relay_hosted.active_proxy_turns WHERE request_id=NEW.id;
    IF FOUND AND NEW.execution='uncertain' AND NEW.closed_at IS NULL THEN
        PERFORM pg_notify('relay_text_capacity','');
    END IF;
    RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER release_proxy_turn
    AFTER UPDATE OF execution,closed_at ON relay_hosted.text_requests
    FOR EACH ROW WHEN (OLD.closed_at IS NULL AND
        (NEW.closed_at IS NOT NULL OR (OLD.execution='dispatched' AND NEW.execution<>'dispatched')))
    EXECUTE FUNCTION relay_hosted.release_proxy_turn();
DELETE FROM relay_hosted.active_proxy_turns t USING relay_hosted.text_requests r
    WHERE r.id=t.request_id AND (r.execution<>'dispatched' OR r.closed_at IS NOT NULL);
