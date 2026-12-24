ALTER TABLE relay_hosted.service_control ADD COLUMN customer_api_enabled boolean NOT NULL DEFAULT true;

CREATE FUNCTION relay_hosted.customer_api_enabled(p_origin text) RETURNS boolean
    LANGUAGE sql STABLE STRICT SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
    SELECT s.customer_api_enabled FROM relay_hosted.service_control s
    JOIN relay_hosted.installations i ON i.id=s.installation_id
    WHERE i.public_origin=p_origin
$$;
REVOKE ALL ON FUNCTION relay_hosted.customer_api_enabled(text) FROM PUBLIC;

CREATE FUNCTION relay_hosted.owner_customer_api(p_origin text, p_token bytea, p_enabled boolean) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE ctl relay_hosted.service_control;
BEGIN
    IF (relay_hosted.owner_passkey_session(p_origin,p_token)).verifier IS NULL THEN RETURN NULL; END IF;
    IF p_enabled IS NULL THEN RETURN relay_hosted.customer_api_enabled(p_origin); END IF;
    SELECT s.* INTO ctl FROM relay_hosted.service_control s
        JOIN relay_hosted.installations i ON i.id=s.installation_id
        WHERE i.public_origin=p_origin AND i.setup_state='claimed' AND s.restore_operation IS NULL
        FOR UPDATE OF i,s;
    IF NOT FOUND OR (relay_hosted.lock_owner_payment_session(p_origin,p_token)).verifier IS NULL
        THEN RETURN NULL; END IF;
    IF ctl.customer_api_enabled<>p_enabled THEN
        -- A reservation from before the pause must not dispatch after reopening.
        UPDATE relay_hosted.service_control SET customer_api_enabled=p_enabled,admission_epoch=admission_epoch+1
            WHERE installation_id=ctl.installation_id;
    END IF;
    RETURN p_enabled;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.owner_customer_api(text,bytea,boolean) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.issue_customer_key(origin text, provider uuid, binding bytea, token bytea,
    op uuid, name text, original uuid, requested bigint, new_id uuid, new_verifier bytea) RETURNS TABLE(outcome text, summary jsonb)
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.customer_sessions; k relay_hosted.customer_keys;
    until_at timestamptz; stamp timestamptz; runtime boolean;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,true);
    IF ss.verifier IS NULL THEN outcome:='denied'; RETURN NEXT; RETURN; END IF;
    SELECT * INTO k FROM relay_hosted.customer_keys x WHERE x.workspace_id=ss.workspace_id AND x.issue_operation=op;
    IF FOUND THEN
        IF k.label=name AND k.replaces IS NOT DISTINCT FROM original AND k.requested_expiry IS NOT DISTINCT FROM requested THEN
            outcome:='existing'; summary:=relay_hosted.key_summary(k,ss.scope_id);
        ELSE outcome:='conflict'; END IF;
        RETURN NEXT; RETURN;
    END IF;
    IF NOT relay_hosted.customer_effects_open(ss.scope_id) THEN outcome:='paused'; RETURN NEXT; RETURN; END IF;
    IF relay_hosted.customer_api_enabled(origin) IS NOT TRUE THEN outcome:='api_disabled'; RETURN NEXT; RETURN; END IF;
    SELECT r.expires_at,r.reason_code='initialize_runtime' INTO STRICT until_at,runtime
        FROM relay_hosted.configuration_revisions r WHERE r.id=ss.scope_id;
    IF original IS NOT NULL THEN
        SELECT * INTO k FROM relay_hosted.customer_keys x WHERE x.workspace_id=ss.workspace_id AND x.id=original;
        IF NOT FOUND THEN outcome:='missing'; RETURN NEXT; RETURN; END IF;
        IF k.revoked_at IS NOT NULL OR k.scope_id<>ss.scope_id OR k.expires_at<=clock_timestamp()
            OR (k.user_epoch,k.installation_epoch)<>(ss.user_epoch,ss.installation_epoch) THEN
            outcome:='conflict'; RETURN NEXT; RETURN;
        END IF;
        until_at:=least(until_at,k.expires_at);
    END IF;
    stamp:=clock_timestamp();
    IF runtime THEN until_at:=least(until_at,stamp+interval '365 days'); END IF;
    IF requested IS NOT NULL THEN
        IF requested<=extract(epoch FROM stamp) OR requested>extract(epoch FROM until_at) THEN
            outcome:='expiry'; RETURN NEXT; RETURN;
        END IF;
        until_at:=to_timestamp(requested);
    END IF;
    IF until_at<=stamp THEN outcome:='denied'; RETURN NEXT; RETURN; END IF;
    IF (SELECT count(*) FROM relay_hosted.customer_keys x WHERE x.workspace_id=ss.workspace_id AND x.scope_id=ss.scope_id
        AND x.user_epoch=ss.user_epoch AND (NOT runtime OR x.created_at>stamp-interval '24 hours'
            OR (x.revoked_at IS NULL AND x.expires_at>stamp)))>=32 THEN
        outcome:='limit'; RETURN NEXT; RETURN;
    END IF;
    INSERT INTO relay_hosted.customer_keys(id,workspace_id,scope_id,issue_operation,label,replaces,requested_expiry,verifier,
        user_epoch,installation_epoch,created_at,expires_at)
        VALUES(new_id,ss.workspace_id,ss.scope_id,op,name,original,requested,new_verifier,
            ss.user_epoch,ss.installation_epoch,stamp,until_at) RETURNING * INTO k;
    outcome:='issued'; summary:=relay_hosted.key_summary(k,ss.scope_id); RETURN NEXT;
END $$;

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
    WHERE i.public_origin=origin AND s.mode='qualification' AND s.customer_api_enabled AND k.id=key_id AND k.verifier=proof
        AND k.installation_epoch=i.authorization_epoch AND k.user_epoch=u.authorization_epoch
        AND k.revoked_at IS NULL AND k.paused_at IS NULL AND e.revoked_at IS NULL AND u.disabled_at IS NULL
        AND k.expires_at>statement_timestamp() AND r.expires_at>statement_timestamp();
    RETURN space;
END $$;

CREATE FUNCTION relay_hosted.open_local_customer(p_origin text,p_owner bytea,p_realm uuid,p_binding bytea,
    p_subject bytea,p_session bytea,p_instance uuid,p_challenge bytea) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE ctx record; outcome text; issuer text:=p_origin||'/identity/local-customer';
    client constant text:='relay-local-customer';
BEGIN
    IF p_origin COLLATE "C" !~ '^https://localhost(:[0-9]{1,5})?$'
        OR p_realm<>'c12fd47b-c0df-4028-b529-3c06a6c63e62' THEN RETURN NULL; END IF;
    PERFORM relay_hosted.lock_customer_login_proof(p_realm,p_subject);
    IF (relay_hosted.lock_owner_payment_session(p_origin,p_owner)).verifier IS NULL
        OR NOT EXISTS (SELECT FROM relay_hosted.service_control s JOIN relay_hosted.installations i ON i.id=s.installation_id
            WHERE i.public_origin=p_origin AND s.runtime_enabled) THEN RETURN NULL; END IF;
    SELECT * INTO ctx FROM relay_hosted.customer_login_context(p_origin,p_realm,p_binding,NULL,NULL,false);
    IF NOT FOUND OR NOT relay_hosted.prepare_runtime_customer(p_origin,p_realm,issuer,client,
        p_binding,p_subject,ctx.revision,ctx.deadline_ms,false) THEN RETURN NULL; END IF;
    SELECT f.result INTO outcome FROM relay_hosted.finish_customer_login(p_origin,p_realm,issuer,client,p_binding,p_subject,
        ctx.revision,ctx.deadline_ms,p_session,p_instance,false,NULL,0,p_challenge) f;
    RETURN outcome;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.open_local_customer(text,bytea,uuid,bytea,bytea,bytea,uuid,bytea) FROM PUBLIC;

CREATE FUNCTION relay_hosted.release_local_customer_binding(p_origin text) RETURNS void
    LANGUAGE plpgsql STRICT SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE ctl relay_hosted.service_control;
BEGIN
    IF p_origin COLLATE "C" !~ '^https://localhost(:[0-9]{1,5})?$' THEN RETURN; END IF;
    SELECT s.* INTO ctl FROM relay_hosted.service_control s
        JOIN relay_hosted.installations i ON i.id=s.installation_id
        WHERE i.public_origin=p_origin AND s.runtime_enabled AND s.restore_operation IS NULL
        FOR UPDATE OF i,s;
    IF NOT FOUND THEN RETURN; END IF;
    -- Leave test data intact; the external provider binds on its first verified sign-in.
    UPDATE relay_hosted.configuration_revisions r SET provider_id=NULL
        FROM relay_hosted.identity_providers p
        WHERE r.id=relay_hosted.customer_access_scope(ctl) AND r.reason_code='initialize_runtime'
            AND p.id=r.provider_id AND p.id='c12fd47b-c0df-4028-b529-3c06a6c63e62'
            AND p.issuer=p_origin||'/identity/local-customer' AND p.client_id='relay-local-customer';
    IF FOUND THEN
        UPDATE relay_hosted.service_control SET admission_epoch=admission_epoch+1
            WHERE installation_id=ctl.installation_id;
    END IF;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.release_local_customer_binding(text) FROM PUBLIC;
