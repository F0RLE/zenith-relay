-- This is only a wakeup. Do not disclose a tenant, source or request to
-- listeners. The normal quote and locked claim remain mandatory.
CREATE FUNCTION relay_hosted.notify_text_capacity() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog'
AS $$
BEGIN
    IF EXISTS (SELECT FROM relay_hosted.text_requests
               WHERE execution='reserved' AND dispatch_wait_until>statement_timestamp()) THEN
        PERFORM pg_notify('relay_text_capacity','');
    END IF;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.notify_text_capacity() FROM PUBLIC;
CREATE TRIGGER notify_text_capacity AFTER UPDATE OF closed_at ON relay_hosted.text_requests
    FOR EACH ROW WHEN (OLD.closed_at IS NULL AND NEW.closed_at IS NOT NULL
        AND OLD.execution IN ('dispatched','uncertain'))
    EXECUTE FUNCTION relay_hosted.notify_text_capacity();
