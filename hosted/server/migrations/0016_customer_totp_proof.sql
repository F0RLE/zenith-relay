ALTER TABLE relay_hosted.customer_login_methods ADD COLUMN mail_recipient bytea
    CHECK (mail_recipient IS NULL OR (method='email' AND octet_length(mail_recipient) BETWEEN 1 AND 512));

CREATE FUNCTION relay_hosted.remember_customer_email(p_realm uuid, p_proof bytea, p_recipient bytea) RETURNS void
    LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    UPDATE relay_hosted.customer_login_methods SET mail_recipient=p_recipient
        WHERE realm=p_realm AND proof_digest=p_proof AND method='email' AND mail_recipient IS NULL
$$;

CREATE FUNCTION relay_hosted.customer_totp_method(p_origin text, p_realm uuid, p_binding bytea,
    p_token bytea, p_methods text[]) RETURNS TABLE(method text, digest bytea, recipient bytea, enabled boolean)
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.customer_sessions;
BEGIN
    ss:=relay_hosted.key_authority(p_origin,p_realm,p_binding,p_token,false);
    IF ss.verifier IS NULL THEN RETURN; END IF;
    RETURN QUERY SELECT chosen.method,chosen.proof_digest,chosen.mail_recipient,
        EXISTS (SELECT FROM relay_hosted.customer_totp f WHERE f.user_id=ss.user_id)
        FROM (SELECT 1) AS actor
        LEFT JOIN LATERAL (
            SELECT m.method,m.proof_digest,m.mail_recipient FROM relay_hosted.customer_login_methods m
            WHERE m.realm=p_realm AND m.subject_digest=ss.subject_digest AND m.method=ANY(p_methods)
            ORDER BY array_position(p_methods,m.method) LIMIT 1
        ) AS chosen ON true;
END $$;

DROP FUNCTION relay_hosted.prepare_customer_totp(text,uuid,bytea,bytea,uuid,bytea,bytea);

CREATE FUNCTION relay_hosted.prepare_customer_totp(p_origin text, p_realm uuid, p_binding bytea, p_token bytea,
    p_factor uuid, p_sealed bytea, p_recovery bytea, p_method text, p_proof bytea, p_revision bigint, p_deadline bigint)
    RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.customer_sessions; stamp timestamptz;
BEGIN
    PERFORM FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
        WHERE i.public_origin=p_origin AND s.revision=p_revision AND s.restore_operation IS NULL FOR SHARE OF i,s;
    IF NOT FOUND THEN RETURN 'expired'; END IF;
    ss:=relay_hosted.customer_totp_account(p_origin,p_realm,p_binding,p_token);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    stamp:=clock_timestamp();
    IF stamp>=to_timestamp(p_deadline/1000.0) THEN RETURN 'expired'; END IF;
    IF NOT EXISTS (SELECT FROM relay_hosted.customer_login_methods m
        WHERE m.realm=p_realm AND m.subject_digest=ss.subject_digest AND m.method=p_method
            AND m.proof_digest=p_proof) THEN RETURN 'wrong_account'; END IF;
    IF EXISTS (SELECT FROM relay_hosted.customer_totp WHERE user_id=ss.user_id) THEN RETURN 'changed'; END IF;
    INSERT INTO relay_hosted.customer_totp_enrollments VALUES(ss.user_id,p_token,p_factor,p_sealed,p_recovery,
        least(ss.expires_at,stamp+interval '5 minutes'))
    ON CONFLICT (user_id) DO UPDATE SET verifier=excluded.verifier,factor_id=excluded.factor_id,
        seed=excluded.seed,recovery_digest=excluded.recovery_digest,expires_at=excluded.expires_at;
    RETURN 'ready';
END $$;

REVOKE ALL ON FUNCTION relay_hosted.remember_customer_email(uuid,bytea,bytea),
    relay_hosted.customer_totp_method(text,uuid,bytea,bytea,text[]),
    relay_hosted.prepare_customer_totp(text,uuid,bytea,bytea,uuid,bytea,bytea,text,bytea,bigint,bigint) FROM PUBLIC;
