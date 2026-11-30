-- PostgreSQL 16 replans SQL-language function bodies for each outer statement.
-- Reuse the authorization plan across dispatch checks, not the authorization result.
CREATE OR REPLACE FUNCTION relay_hosted.qualified_key_workspace(origin text, key_id uuid, proof bytea) RETURNS uuid
    LANGUAGE plpgsql STABLE STRICT SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE space uuid;
BEGIN
    SELECT k.workspace_id INTO space FROM relay_hosted.customer_keys k
        JOIN relay_hosted.configuration_revisions r ON r.id=k.scope_id
        JOIN relay_hosted.service_control s ON s.qualification_scope_ref=r.id
        JOIN relay_hosted.installations i ON i.id=s.installation_id
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=r.id AND q.workspace_id=k.workspace_id
        JOIN relay_hosted.external_identities e ON e.provider_id=r.provider_id AND e.subject_digest=q.subject_digest
        JOIN relay_hosted.workspaces w ON w.id=k.workspace_id AND w.owner_user_id=e.user_id
        JOIN relay_hosted.users u ON u.id=e.user_id
    WHERE i.public_origin=origin AND s.mode='qualification' AND k.id=key_id AND k.verifier=proof
        AND k.installation_epoch=i.authorization_epoch AND k.user_epoch=u.authorization_epoch
        AND k.revoked_at IS NULL AND k.paused_at IS NULL AND e.revoked_at IS NULL AND u.disabled_at IS NULL
        AND k.expires_at>statement_timestamp() AND r.expires_at>statement_timestamp();
    RETURN space;
END $$;
