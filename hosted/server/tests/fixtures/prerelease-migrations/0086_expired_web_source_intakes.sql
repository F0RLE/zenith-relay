CREATE INDEX web_source_pending_expiry ON relay_hosted.web_source_intakes(expires_at,installation_id,operation_id)
    WHERE committed_at IS NULL AND cancelled_at IS NULL;

CREATE FUNCTION relay_hosted.prune_web_source_intakes()
RETURNS integer LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE iid uuid; stamp timestamptz:=statement_timestamp(); removed integer;
BEGIN
    SELECT w.installation_id INTO iid FROM relay_hosted.web_source_intakes w
        WHERE w.committed_at IS NULL AND w.cancelled_at IS NULL AND w.expires_at<=stamp
        ORDER BY w.expires_at,w.installation_id,w.operation_id LIMIT 1;
    -- Never wait on an upload. A committing worker owns this fence through vault storage.
    IF NOT FOUND OR NOT pg_try_advisory_xact_lock(hashtextextended('web-source-intake:'||iid::text,0)) THEN
        RETURN 0;
    END IF;
    WITH expired AS (
        SELECT operation_id FROM relay_hosted.web_source_intakes
        WHERE installation_id=iid AND committed_at IS NULL AND cancelled_at IS NULL AND expires_at<=stamp
        ORDER BY expires_at,operation_id LIMIT 24
    )
    DELETE FROM relay_hosted.web_source_intakes w USING expired e
    WHERE (w.installation_id,w.operation_id)=(iid,e.operation_id)
        AND w.committed_at IS NULL AND w.cancelled_at IS NULL AND w.expires_at<=stamp;
    GET DIAGNOSTICS removed = ROW_COUNT;
    RETURN removed;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.prune_web_source_intakes() FROM PUBLIC;
