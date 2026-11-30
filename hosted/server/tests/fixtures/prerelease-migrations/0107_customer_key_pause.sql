ALTER TABLE relay_hosted.customer_keys ADD COLUMN paused_at timestamptz;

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
            WHEN k.scope_id<>scope OR k.expires_at<=statement_timestamp() THEN 'expired'
            WHEN k.paused_at IS NOT NULL THEN 'paused' ELSE 'active' END)
$$;

CREATE FUNCTION relay_hosted.set_customer_key_paused(origin text, provider uuid, binding bytea, token bytea,
    target uuid, paused boolean)
RETURNS TABLE(outcome text, summary jsonb) LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions; k relay_hosted.customer_keys;
BEGIN
    -- The workspace lock serializes this change with revocation and send claims.
    ss:=relay_hosted.key_authority(origin,provider,binding,token,true);
    IF ss.verifier IS NULL THEN outcome:='denied'; RETURN NEXT; RETURN; END IF;
    SELECT * INTO k FROM relay_hosted.customer_keys x WHERE x.workspace_id=ss.workspace_id AND x.id=target;
    IF NOT FOUND THEN outcome:='missing'; RETURN NEXT; RETURN; END IF;
    IF k.revoked_at IS NOT NULL OR k.scope_id<>ss.scope_id OR k.expires_at<=clock_timestamp()
        OR (k.user_epoch,k.installation_epoch)<>(ss.user_epoch,ss.installation_epoch) THEN
        outcome:='conflict'; RETURN NEXT; RETURN;
    END IF;
    IF NOT paused AND NOT relay_hosted.customer_effects_open(ss.scope_id) THEN
        outcome:='paused'; RETURN NEXT; RETURN;
    END IF;
    IF paused<>(k.paused_at IS NOT NULL) THEN
        UPDATE relay_hosted.customer_keys x SET paused_at=CASE WHEN paused THEN clock_timestamp() END
            WHERE x.id=k.id RETURNING * INTO k;
    END IF;
    outcome:='updated'; summary:=relay_hosted.key_summary(k,ss.scope_id); RETURN NEXT;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.set_customer_key_paused(text,uuid,bytea,bytea,uuid,boolean) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.qualified_key_workspace(origin text, key_id uuid, proof bytea)
RETURNS uuid LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT k.workspace_id FROM relay_hosted.customer_keys k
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
        AND k.expires_at>statement_timestamp() AND r.expires_at>statement_timestamp()
$$;

CREATE OR REPLACE FUNCTION relay_hosted.key_text_status(origin text,kid uuid,proof bytea,rid uuid)
RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT relay_hosted.text_receipt(r) FROM relay_hosted.text_requests r
    JOIN relay_hosted.customer_keys k ON k.id=r.key_id AND k.workspace_id=r.workspace_id
    JOIN relay_hosted.installations i ON i.public_origin=origin AND i.authorization_epoch=k.installation_epoch
    JOIN relay_hosted.service_control s ON s.installation_id=i.id
    JOIN relay_hosted.configuration_revisions q ON q.id=k.scope_id AND q.id=relay_hosted.customer_access_scope(s)
    JOIN relay_hosted.qualification_subjects a ON a.scope_id=q.id AND a.workspace_id=k.workspace_id
    JOIN relay_hosted.external_identities e ON e.provider_id=q.provider_id AND e.subject_digest=a.subject_digest
    JOIN relay_hosted.workspaces w ON w.id=k.workspace_id AND w.owner_user_id=e.user_id
    JOIN relay_hosted.users u ON u.id=e.user_id AND u.authorization_epoch=k.user_epoch
    WHERE r.id=rid AND k.id=kid AND k.verifier=proof AND k.revoked_at IS NULL AND k.paused_at IS NULL
        AND u.disabled_at IS NULL AND e.revoked_at IS NULL
        AND k.expires_at>statement_timestamp() AND q.expires_at>statement_timestamp()
$$;
