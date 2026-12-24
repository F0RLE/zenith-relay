-- Keep revoked keys for usage and exact issuance recovery, not management pages.
CREATE OR REPLACE FUNCTION relay_hosted.read_customer_keys(
    origin text, provider uuid, binding bytea, token bytea, op uuid, cursor_id uuid
) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.customer_sessions; boundary timestamptz;
BEGIN
    ss := relay_hosted.key_authority(origin,provider,binding,token,false);
    IF ss.verifier IS NULL THEN RETURN NULL; END IF;
    IF cursor_id IS NOT NULL THEN
        -- A key deleted after the previous page is still a valid boundary.
        SELECT k.created_at INTO boundary FROM relay_hosted.customer_keys k
            WHERE k.workspace_id=ss.workspace_id AND k.id=cursor_id;
        IF NOT FOUND THEN RETURN '[]'::jsonb; END IF;
    END IF;
    RETURN (SELECT coalesce(jsonb_agg(page.summary ORDER BY page.created_at DESC,page.id DESC),'[]') FROM
        (SELECT k.id,k.created_at,relay_hosted.key_summary(k,ss.scope_id) AS summary
         FROM relay_hosted.customer_keys k
         WHERE k.workspace_id=ss.workspace_id
           AND ((op IS NULL AND k.revoked_at IS NULL AND k.user_epoch=ss.user_epoch) OR k.issue_operation=op)
           AND (cursor_id IS NULL OR (k.created_at,k.id)<(boundary,cursor_id))
         ORDER BY k.created_at DESC,k.id DESC LIMIT 33) page);
END $$;
