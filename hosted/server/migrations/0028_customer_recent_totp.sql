ALTER TABLE relay_hosted.customer_sessions
    ADD COLUMN verified_totp_factor uuid,
    ADD COLUMN verified_totp_at timestamptz,
    ADD CONSTRAINT customer_sessions_totp_proof CHECK ((verified_totp_factor IS NULL) = (verified_totp_at IS NULL));

CREATE FUNCTION relay_hosted.customer_recent_totp(sess relay_hosted.customer_sessions, factor uuid, stamp timestamptz)
    RETURNS boolean LANGUAGE sql SET search_path TO 'pg_catalog'
    AS $$
    SELECT coalesce(factor=sess.verified_totp_factor AND sess.verified_totp_at<=stamp
        AND sess.verified_totp_at>stamp-interval '5 minutes',false)
$$;

CREATE OR REPLACE FUNCTION relay_hosted.complete_customer_totp_login(origin text, token bytea, instance uuid,
    session_tag bytea, factor uuid, accepted_step bigint, recovery bytea) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE pending relay_hosted.customer_totp_logins; stamp timestamptz; scope_end timestamptz;
    verified boolean:=accepted_step IS NOT NULL AND recovery IS NULL;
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
        installation_epoch,user_epoch,created_at,last_seen_at,expires_at,browser_instance,login_method,email_name,
        verified_totp_factor,verified_totp_at)
    VALUES(session_tag,pending.scope_id,pending.provider_id,pending.subject_digest,pending.user_id,pending.workspace_id,
        pending.installation_epoch,pending.user_epoch,stamp,stamp,least(stamp+interval '8 hours',scope_end),instance,
        pending.login_method,pending.email_name,CASE WHEN verified THEN factor END,CASE WHEN verified THEN stamp END);
    RETURN true;
END $$;

DROP FUNCTION relay_hosted.customer_totp_status(text,uuid,bytea,bytea);

CREATE FUNCTION relay_hosted.customer_totp_status(origin text, provider uuid, binding bytea, token bytea)
    RETURNS TABLE(enabled boolean, can_unlink_without_code boolean)
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.customer_sessions;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,false);
    IF ss.verifier IS NULL THEN RETURN; END IF;
    RETURN QUERY SELECT f.factor_id IS NOT NULL,
        relay_hosted.customer_recent_totp(ss,f.factor_id,clock_timestamp())
        FROM (SELECT 1) AS actor LEFT JOIN relay_hosted.customer_totp f ON f.user_id=ss.user_id;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.apply_customer_totp_change(origin text, provider uuid, binding bytea, token bytea,
    factor uuid, enabling boolean, accepted_step bigint, recovery bytea) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.customer_sessions;
BEGIN
    ss:=relay_hosted.customer_totp_account(origin,provider,binding,token);
    IF ss.verifier IS NULL OR enabling IS NULL THEN RETURN false; END IF;
    IF enabling THEN
        INSERT INTO relay_hosted.customer_totp (user_id,factor_id,seed,recovery_digest,last_step)
        SELECT e.user_id,e.factor_id,e.seed,e.recovery_digest,accepted_step
        FROM relay_hosted.customer_totp_enrollments e WHERE e.user_id=ss.user_id AND e.verifier=token
            AND e.factor_id=factor AND e.expires_at>clock_timestamp() AND accepted_step>=0
        ON CONFLICT (user_id) DO NOTHING;
    ELSE
        DELETE FROM relay_hosted.customer_totp f WHERE f.user_id=ss.user_id
            AND ((f.factor_id=factor AND (f.last_step<accepted_step OR f.recovery_digest=recovery))
                OR (factor IS NULL AND accepted_step IS NULL AND recovery IS NULL
                    AND relay_hosted.customer_recent_totp(ss,f.factor_id,clock_timestamp())));
    END IF;
    IF NOT FOUND THEN RETURN false; END IF;
    DELETE FROM relay_hosted.customer_totp_enrollments WHERE user_id=ss.user_id;
    DELETE FROM relay_hosted.customer_totp_logins WHERE user_id=ss.user_id;
    DELETE FROM relay_hosted.customer_sessions WHERE user_id=ss.user_id AND verifier<>token;
    IF NOT enabling AND ss.verified_totp_factor IS NOT NULL THEN
        UPDATE relay_hosted.customer_sessions SET verified_totp_factor=NULL,verified_totp_at=NULL WHERE verifier=token;
    END IF;
    RETURN true;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.customer_recent_totp(relay_hosted.customer_sessions,uuid,timestamptz),
    relay_hosted.customer_totp_status(text,uuid,bytea,bytea) FROM PUBLIC;
