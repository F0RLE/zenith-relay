CREATE INDEX text_key_latest_request ON relay_hosted.text_requests(workspace_id,key_id,started_at DESC);

CREATE OR REPLACE FUNCTION relay_hosted.key_summary(k relay_hosted.customer_keys, scope uuid)
RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('id',k.id,'operation_id',k.issue_operation,'name',k.label,
        'prefix','rlk_'||left(replace(k.id::text,'-',''),12),'replaces_key_id',k.replaces,
        'expires_at_s',floor(extract(epoch FROM k.expires_at))::bigint,
        'last_request_at_s',(SELECT floor(extract(epoch FROM r.started_at))::bigint
            FROM relay_hosted.text_requests r WHERE r.workspace_id=k.workspace_id AND r.key_id=k.id
            ORDER BY r.started_at DESC LIMIT 1),
        'status',CASE WHEN k.revoked_at IS NOT NULL OR NOT EXISTS(
            SELECT FROM relay_hosted.workspaces w JOIN relay_hosted.users u ON u.id=w.owner_user_id
            WHERE w.id=k.workspace_id AND u.authorization_epoch=k.user_epoch) THEN 'revoked'
            WHEN k.scope_id<>scope OR k.expires_at<=statement_timestamp() THEN 'expired' ELSE 'active' END)
$$;
