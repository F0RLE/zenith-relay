-- PKCE can renew an existing direct key, but never change destination or
-- proxy. Recheck the saved revision also after the issuer exchange.
CREATE OR REPLACE FUNCTION relay_hosted.openrouter_web_authorization(origin text, iid uuid, op uuid,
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
    WHERE NOT a.proxied
        AND w.endpoint IN ('https://openrouter.ai/api/v1',
                           'https://openrouter.ai/api/v1/chat/completions',
                           'https://openrouter.ai/api/v1/messages')
        AND (w.edit_target IS NULL OR (w.edit_route='keep'
            AND relay_hosted.web_source_route_editable(iid,w.edit_target)
            AND EXISTS (SELECT FROM relay_hosted.web_source_intakes saved
                WHERE (saved.installation_id,saved.source_id,saved.configuration_revision)
                    =(iid,w.edit_target,w.edit_revision)
                    AND saved.endpoint=w.endpoint AND NOT saved.proxied
                    AND saved.edit_target IS NULL AND saved.committed_at IS NOT NULL)))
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

-- A static credential is never a service account. Metadata-only label
-- edits remain possible. This lookup shares the owner's existing fence.
CREATE FUNCTION relay_hosted.web_key_upload_plan(origin text, iid uuid, op uuid, verifier bytea)
    RETURNS TABLE(source_id uuid, proxied boolean, payload_mac bytea, edit_route text, service_account boolean)
    LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    SELECT a.*, right(w.endpoint,18)='/publishers/google'
    FROM relay_hosted.web_source_upload_plan($1,$2,$3,$4) a
    JOIN relay_hosted.web_source_intakes w ON (w.installation_id,w.operation_id)=($2,$3)
$$;
REVOKE ALL ON FUNCTION relay_hosted.web_key_upload_plan(text,uuid,uuid,bytea) FROM PUBLIC;
