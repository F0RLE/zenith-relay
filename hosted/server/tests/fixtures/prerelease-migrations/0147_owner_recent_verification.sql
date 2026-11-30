ALTER TABLE relay_hosted.admin_sessions
    ADD COLUMN verified_totp_factor uuid,
    ADD COLUMN verified_totp_at timestamptz,
    ADD CHECK (num_nonnulls(verified_totp_factor,verified_totp_at) IN (0,2));

ALTER TABLE relay_hosted.owner_action_approvals
    DROP CONSTRAINT owner_action_approvals_method_check,
    ADD CHECK (method IN ('totp','recent_totp','recent_sign_in'));

CREATE FUNCTION relay_hosted.owner_recent_proof_until(sess relay_hosted.admin_sessions,factor uuid,stamp timestamptz)
RETURNS timestamptz LANGUAGE sql SET search_path=pg_catalog AS $$
    SELECT CASE
        WHEN factor IS NULL AND sess.credential_id IS NOT NULL AND sess.created_at<=stamp
            THEN sess.created_at+interval '5 minutes'
        WHEN factor=sess.verified_totp_factor AND sess.verified_totp_at<=stamp
            THEN sess.verified_totp_at+interval '5 minutes'
    END
$$;

CREATE OR REPLACE FUNCTION relay_hosted.owner_action_context(origin text,tag bytea)
RETURNS TABLE(owner_id uuid,factor_id uuid,deadline_ms bigint,recent_sign_in boolean)
LANGUAGE sql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT s.user_id,f.id,floor(extract(epoch FROM statement_timestamp())*1000)::bigint+180000,
        coalesce(relay_hosted.owner_recent_proof_until(s,f.id,statement_timestamp())>statement_timestamp(),false)
    FROM relay_hosted.owner_passkey_session(origin,tag) s
    LEFT JOIN relay_hosted.owner_totp_factors f ON f.owner_id=s.user_id
    WHERE s.verifier IS NOT NULL
$$;

CREATE OR REPLACE FUNCTION relay_hosted.issue_owner_action(origin text,tag bytea,owner uuid,approval_id uuid,
    deadline_ms bigint,factor uuid,step bigint,action_name text,operation uuid)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE sess relay_hosted.admin_sessions; stamp timestamptz; stamp_ms bigint; until_at timestamptz;
    verified_until timestamptz; active_factor uuid; proof_method text;
BEGIN
    -- Follow the login/recovery lock order before potentially writing the session.
    IF owner IS NULL OR relay_hosted.lock_owner_authentication(origin) IS DISTINCT FROM owner
        THEN RETURN 'denied'; END IF;
    sess:=relay_hosted.owner_passkey_session(origin,tag);
    IF sess.verifier IS NULL OR sess.user_id IS DISTINCT FROM owner THEN RETURN 'denied'; END IF;
    SELECT s.* INTO sess FROM relay_hosted.admin_sessions s WHERE s.verifier=tag FOR UPDATE;
    stamp:=clock_timestamp();
    stamp_ms:=floor(extract(epoch FROM stamp)*1000)::bigint;
    IF NOT FOUND OR sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes'
        THEN RETURN 'denied'; END IF;
    IF deadline_ms IS NULL OR deadline_ms<=stamp_ms OR deadline_ms>stamp_ms+180000
        THEN RETURN 'expired'; END IF;
    SELECT f.id INTO active_factor FROM relay_hosted.owner_totp_factors f WHERE f.owner_id=owner;
    IF factor IS DISTINCT FROM active_factor THEN RETURN 'expired'; END IF;
    until_at:=least(to_timestamp(deadline_ms::double precision/1000),sess.expires_at);
    IF step IS NOT NULL AND factor IS NOT NULL THEN
        UPDATE relay_hosted.owner_totp_factors f SET last_step=step WHERE f.owner_id=owner AND f.id=factor
            AND step>f.last_step AND step BETWEEN floor(extract(epoch FROM stamp)/30)::bigint-1
                AND floor(extract(epoch FROM stamp)/30)::bigint+1;
        IF NOT FOUND THEN RETURN 'invalid_code'; END IF;
        UPDATE relay_hosted.admin_sessions SET verified_totp_factor=factor,verified_totp_at=stamp WHERE verifier=tag;
        proof_method:='totp';
    ELSIF step IS NULL THEN
        verified_until:=relay_hosted.owner_recent_proof_until(sess,factor,stamp);
        IF verified_until IS NULL OR verified_until<=stamp THEN
            RETURN CASE WHEN factor IS NULL THEN 'sign_in_required' ELSE 'expired' END;
        END IF;
        until_at:=least(until_at,verified_until);
        proof_method:=CASE WHEN factor IS NULL THEN 'recent_sign_in' ELSE 'recent_totp' END;
    ELSE
        RETURN 'expired';
    END IF;
    DELETE FROM relay_hosted.owner_action_approvals a
        WHERE a.owner_id=owner AND a.consumed_at IS NULL AND a.expires_at<=stamp;
    INSERT INTO relay_hosted.owner_action_approvals(id,owner_id,session_tag,purpose,operation_id,method,expires_at)
        VALUES(approval_id,owner,tag,action_name,operation,proof_method,until_at);
    RETURN 'issued';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.finish_owner_totp_login(p_origin text,p_owner uuid,p_credential bytea,p_link uuid,
    p_installation_epoch bigint,p_owner_epoch bigint,p_login_revision bigint,p_factor uuid,
    p_deadline_ms bigint,p_step bigint,p_session bytea)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE stamp timestamptz; stamp_ms bigint; current_step bigint;
BEGIN
    IF p_owner IS NULL OR p_factor IS NULL OR p_step IS NULL OR p_session IS NULL OR p_deadline_ms IS NULL
        OR relay_hosted.lock_owner_authentication(p_origin) IS DISTINCT FROM p_owner THEN RETURN 'expired'; END IF;
    stamp:=clock_timestamp(); stamp_ms:=floor(extract(epoch FROM stamp)*1000)::bigint;
    IF p_deadline_ms<=stamp_ms OR p_deadline_ms>stamp_ms+120000 OR NOT EXISTS (
        SELECT FROM relay_hosted.active_owner_authority a WHERE a.user_id=p_owner AND a.public_origin=p_origin
            AND a.installation_epoch=p_installation_epoch AND a.user_epoch=p_owner_epoch AND a.login_revision=p_login_revision
            AND relay_hosted.owner_session_source(a.user_id,p_credential,p_link)
    ) THEN RETURN 'expired'; END IF;
    current_step:=floor(extract(epoch FROM stamp)/30)::bigint;
    UPDATE relay_hosted.owner_totp_factors SET last_step=p_step WHERE owner_id=p_owner AND id=p_factor
        AND p_step>last_step AND p_step BETWEEN current_step-1 AND current_step+1;
    IF NOT FOUND THEN RETURN 'invalid'; END IF;
    PERFORM relay_hosted.insert_owner_browser_session(p_owner,p_credential,p_link,p_installation_epoch,p_owner_epoch,p_session,stamp);
    UPDATE relay_hosted.admin_sessions SET verified_totp_factor=p_factor,verified_totp_at=stamp WHERE verifier=p_session;
    RETURN 'signed_in';
END $$;

REVOKE ALL ON FUNCTION relay_hosted.owner_recent_proof_until(relay_hosted.admin_sessions,uuid,timestamptz) FROM PUBLIC;
