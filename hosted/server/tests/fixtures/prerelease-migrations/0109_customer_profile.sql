CREATE TABLE relay_hosted.customer_profiles (
    user_id uuid PRIMARY KEY REFERENCES relay_hosted.users ON DELETE CASCADE,
    display_name text NOT NULL CHECK (char_length(display_name) BETWEEN 1 AND 64)
);

ALTER TABLE relay_hosted.customer_sessions ADD COLUMN login_method text
    CHECK (login_method IN ('oidc','google','telegram'));
ALTER TABLE relay_hosted.customer_totp_logins ADD COLUMN login_method text
    CHECK (login_method IN ('oidc','google','telegram'));

CREATE OR REPLACE FUNCTION relay_hosted.complete_customer_proof(
    p_origin text,p_realm uuid,p_issuer text,p_client text,p_binding bytea,p_proof bytea,p_method text,
    p_revision bigint,p_deadline bigint,p_session bytea,p_instance uuid,p_review boolean,
    p_invite uuid,p_rate integer,p_challenge bytea)
RETURNS TABLE(result text,candidate_id uuid)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE canonical bytea;
BEGIN
    IF octet_length(p_proof) IS DISTINCT FROM 32 OR p_method IS NULL
        OR p_method NOT IN ('oidc','google','telegram') THEN RETURN; END IF;
    PERFORM relay_hosted.lock_customer_login_proof(p_realm,p_proof);
    SELECT m.subject_digest INTO canonical FROM relay_hosted.customer_login_methods m
        WHERE m.realm=p_realm AND m.proof_digest=p_proof AND m.method=p_method;
    SELECT f.result,f.candidate_id INTO result,candidate_id
        FROM relay_hosted.finish_customer_login(p_origin,p_realm,p_issuer,p_client,p_binding,
            coalesce(canonical,p_proof),p_revision,p_deadline,p_session,p_instance,p_review,p_invite,p_rate,p_challenge) f;
    IF NOT FOUND THEN RETURN; END IF;
    IF canonical IS NULL AND result IN ('signed_in','totp') THEN
        INSERT INTO relay_hosted.customer_login_methods VALUES(p_realm,p_proof,p_proof,p_method);
    END IF;
    -- Linked methods share a canonical subject, not the proof used for this session.
    IF result='signed_in' THEN
        UPDATE relay_hosted.customer_sessions SET login_method=p_method WHERE verifier=p_session;
    ELSIF result='totp' THEN
        UPDATE relay_hosted.customer_totp_logins SET login_method=p_method WHERE verifier=p_challenge;
    END IF;
    RETURN NEXT;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.complete_customer_totp_login(origin text, token bytea, instance uuid,
    session_tag bytea, factor uuid, accepted_step bigint, recovery bytea)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE pending relay_hosted.customer_totp_logins; stamp timestamptz; scope_end timestamptz;
BEGIN
    pending:=relay_hosted.customer_totp_login_authority(origin,token,instance);
    IF pending.verifier IS NULL OR pending.factor_id IS DISTINCT FROM factor OR octet_length(session_tag)<>32 THEN
        RETURN false;
    END IF;
    stamp:=clock_timestamp();
    SELECT r.expires_at INTO STRICT scope_end FROM relay_hosted.configuration_revisions r WHERE r.id=pending.scope_id;
    IF scope_end<=stamp THEN RETURN false; END IF;
    UPDATE relay_hosted.customer_totp f SET
        last_step=CASE WHEN f.last_step<accepted_step THEN accepted_step ELSE f.last_step END,
        recovery_digest=CASE WHEN f.recovery_digest=recovery THEN NULL ELSE f.recovery_digest END
        WHERE f.user_id=pending.user_id AND f.factor_id=factor
            AND (f.last_step<accepted_step OR f.recovery_digest=recovery);
    IF NOT FOUND THEN RETURN false; END IF;
    DELETE FROM relay_hosted.customer_totp_logins WHERE verifier=token;
    DELETE FROM relay_hosted.customer_sessions WHERE verifier IN
        (SELECT verifier FROM relay_hosted.customer_sessions WHERE user_id=pending.user_id
            ORDER BY created_at DESC,verifier OFFSET 7);
    INSERT INTO relay_hosted.customer_sessions(verifier,scope_id,provider_id,subject_digest,user_id,workspace_id,
        installation_epoch,user_epoch,created_at,last_seen_at,expires_at,browser_instance,login_method)
    VALUES(session_tag,pending.scope_id,pending.provider_id,pending.subject_digest,pending.user_id,pending.workspace_id,
        pending.installation_epoch,pending.user_epoch,stamp,stamp,least(stamp+interval '8 hours',scope_end),instance,pending.login_method);
    RETURN true;
END $$;

CREATE FUNCTION relay_hosted.customer_account_snapshot(p_origin text,p_realm uuid,p_binding bytea,p_token bytea)
RETURNS TABLE(workspace_id uuid,available bigint,reserved bigint,refund_reserved bigint,mode text,
    display_name text,login_method text)
LANGUAGE sql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT w.*,p.display_name,ss.login_method
    FROM relay_hosted.customer_wallet(p_origin,p_realm,p_binding,p_token) w
    JOIN relay_hosted.customer_sessions ss ON ss.verifier=p_token AND ss.workspace_id=w.workspace_id
    LEFT JOIN relay_hosted.customer_profiles p ON p.user_id=ss.user_id
$$;

CREATE FUNCTION relay_hosted.set_customer_display_name(p_origin text,p_realm uuid,p_binding bytea,p_token bytea,p_name text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions;
BEGIN
    ss:=relay_hosted.key_authority(p_origin,p_realm,p_binding,p_token,false);
    IF ss.verifier IS NULL THEN RETURN false; END IF;
    IF p_name IS NULL THEN
        DELETE FROM relay_hosted.customer_profiles WHERE user_id=ss.user_id;
    ELSE
        INSERT INTO relay_hosted.customer_profiles AS p (user_id,display_name) VALUES(ss.user_id,p_name)
        ON CONFLICT (user_id) DO UPDATE SET display_name=excluded.display_name
            WHERE p.display_name IS DISTINCT FROM excluded.display_name;
    END IF;
    RETURN true;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.customer_account_snapshot(text,uuid,bytea,bytea),
    relay_hosted.set_customer_display_name(text,uuid,bytea,bytea,text) FROM PUBLIC;
