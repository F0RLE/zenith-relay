-- The transfer worker can only redeem a direct, exact OpenRouter approval.
-- Claim before contacting the issuer: a timeout or crash cannot mint two keys.
ALTER TABLE relay_hosted.web_source_intakes ADD COLUMN openrouter_claimed_at timestamptz;

CREATE FUNCTION relay_hosted.openrouter_web_authorization(origin text, iid uuid, op uuid,
    verifier bytea, step text)
    RETURNS TABLE(payload_mac bytea, expires_seconds bigint)
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE permit relay_hosted.web_source_intakes;
BEGIN
    IF step NOT IN ('begin','claim','store') THEN RETURN; END IF;
    SELECT w.* INTO permit
    FROM relay_hosted.web_source_access(origin,iid,op,verifier) a
    JOIN relay_hosted.web_source_intakes w ON (w.installation_id,w.operation_id)=(iid,op)
    WHERE NOT a.proxied AND w.edit_target IS NULL
        AND w.endpoint IN ('https://openrouter.ai/api/v1',
                           'https://openrouter.ai/api/v1/chat/completions',
                           'https://openrouter.ai/api/v1/messages')
        AND (w.openrouter_claimed_at IS NOT NULL)=(step='store')
    FOR UPDATE OF w;
    IF NOT FOUND OR permit.expires_at<=clock_timestamp() THEN RETURN; END IF;
    IF step='claim' THEN
        UPDATE relay_hosted.web_source_intakes w SET openrouter_claimed_at=clock_timestamp()
        WHERE (w.installation_id,w.operation_id)=(iid,op) AND w.openrouter_claimed_at IS NULL;
        IF NOT FOUND THEN RETURN; END IF;
    END IF;
    RETURN QUERY SELECT permit.payload_mac,
        floor(extract(epoch FROM permit.expires_at-clock_timestamp()))::bigint;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.openrouter_web_authorization(text,uuid,uuid,bytea,text) FROM PUBLIC;
