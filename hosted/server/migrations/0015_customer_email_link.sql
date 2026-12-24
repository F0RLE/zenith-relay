ALTER TABLE relay_hosted.customer_login_methods
    DROP CONSTRAINT customer_login_methods_method_check,
    ADD CONSTRAINT customer_login_methods_method_check CHECK (method IN ('oidc','google','telegram','email'));
ALTER TABLE relay_hosted.customer_sessions
    DROP CONSTRAINT customer_sessions_login_method_check,
    ADD CONSTRAINT customer_sessions_login_method_check CHECK (login_method IN ('oidc','google','telegram','email'));
ALTER TABLE relay_hosted.customer_totp_logins
    DROP CONSTRAINT customer_totp_logins_login_method_check,
    ADD CONSTRAINT customer_totp_logins_login_method_check CHECK (login_method IN ('oidc','google','telegram','email'));

CREATE OR REPLACE FUNCTION relay_hosted.complete_customer_proof(p_origin text, p_realm uuid, p_issuer text, p_client text,
    p_binding bytea, p_proof bytea, p_method text, p_revision bigint, p_deadline bigint, p_session bytea, p_instance uuid,
    p_review boolean, p_invite uuid, p_rate integer, p_challenge bytea, p_email_name text, p_display_name text)
    RETURNS TABLE(result text, candidate_id uuid)
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE canonical bytea; operating boolean; new_identity boolean:=false; person uuid;
BEGIN
    IF octet_length(p_proof) IS DISTINCT FROM 32 OR octet_length(p_session) IS DISTINCT FROM 32 OR p_instance IS NULL
        OR p_method IS NULL OR p_method NOT IN ('oidc','google','telegram','email') OR p_review IS NULL THEN RETURN; END IF;

    PERFORM relay_hosted.lock_customer_login_proof(p_realm,p_proof);
    SELECT m.subject_digest INTO canonical FROM relay_hosted.customer_login_methods m
        WHERE m.realm=p_realm AND m.proof_digest=p_proof AND m.method=p_method;
    SELECT s.runtime_enabled INTO operating
        FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
        WHERE i.public_origin=p_origin AND s.revision=p_revision AND s.restore_operation IS NULL FOR SHARE OF i,s;
    IF NOT FOUND OR p_deadline IS NULL OR clock_timestamp()>=to_timestamp(p_deadline/1000.0) THEN RETURN; END IF;

    IF NOT p_review AND (operating OR (p_method IN ('google','telegram','email') AND p_display_name IS NOT NULL)) THEN
        new_identity:=NOT EXISTS (SELECT FROM relay_hosted.external_identities e
            WHERE e.provider_id=p_realm AND e.subject_digest=coalesce(canonical,p_proof));
    END IF;
    IF operating AND new_identity
        AND relay_hosted.customer_registration_open(p_origin,p_realm,p_binding) IS DISTINCT FROM true THEN
        result:='registration_closed'; RETURN NEXT; RETURN;
    END IF;

    IF NOT coalesce(relay_hosted.prepare_runtime_customer(p_origin,p_realm,p_issuer,p_client,p_binding,
        coalesce(canonical,p_proof),p_revision,p_deadline,p_review),false) THEN RETURN; END IF;
    SELECT f.result,f.candidate_id INTO result,candidate_id
        FROM relay_hosted.finish_customer_login(p_origin,p_realm,p_issuer,p_client,p_binding,
            coalesce(canonical,p_proof),p_revision,p_deadline,p_session,p_instance,p_review,p_invite,p_rate,p_challenge) f;
    IF NOT FOUND THEN RETURN; END IF;
    IF canonical IS NULL AND result IN ('signed_in','totp') THEN
        INSERT INTO relay_hosted.customer_login_methods VALUES(p_realm,p_proof,p_proof,p_method);
    END IF;
    IF result='signed_in' THEN
        UPDATE relay_hosted.customer_sessions SET login_method=p_method,email_name=p_email_name WHERE verifier=p_session
            RETURNING user_id INTO person;
        IF new_identity AND p_method IN ('google','telegram','email') AND char_length(p_display_name) BETWEEN 1 AND 64 THEN
            INSERT INTO relay_hosted.customer_profiles(user_id,display_name) VALUES(person,p_display_name)
                ON CONFLICT (user_id) DO NOTHING;
        END IF;
    ELSIF result='totp' THEN
        UPDATE relay_hosted.customer_totp_logins SET login_method=p_method,email_name=p_email_name WHERE verifier=p_challenge;
    END IF;
    RETURN NEXT;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.link_customer_login_method(p_origin text, p_realm uuid, p_binding bytea,
    p_token bytea, p_method text, p_proof bytea, p_revision bigint, p_deadline bigint) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.customer_sessions; stamp timestamptz;
BEGIN
    IF p_method NOT IN ('oidc','google','telegram','email') OR octet_length(p_proof)<>32 THEN RETURN 'denied'; END IF;
    PERFORM relay_hosted.lock_customer_login_proof(p_realm,p_proof);
    PERFORM FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
        WHERE i.singleton AND i.public_origin=p_origin AND s.mode='qualification' AND s.revision=p_revision
            AND s.restore_operation IS NULL FOR SHARE OF i,s;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    ss:=relay_hosted.customer_totp_account(p_origin,p_realm,p_binding,p_token);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    stamp:=clock_timestamp();
    IF stamp>=to_timestamp(p_deadline/1000.0) THEN RETURN 'denied'; END IF;
    IF ss.created_at<=stamp-interval '10 minutes' THEN RETURN 'recent_login'; END IF;
    IF EXISTS (SELECT FROM relay_hosted.external_identities e WHERE e.provider_id=p_realm AND e.subject_digest=p_proof)
        OR EXISTS (SELECT FROM relay_hosted.identity_candidates c
            WHERE c.provider_id=p_realm AND c.subject_digest=p_proof AND c.expires_at>stamp)
        OR EXISTS (SELECT FROM relay_hosted.qualification_subjects q
            JOIN relay_hosted.configuration_revisions r ON r.id=q.scope_id
            WHERE r.provider_id=p_realm AND q.subject_digest=p_proof AND r.expires_at>stamp) THEN
        RETURN 'conflict';
    END IF;
    INSERT INTO relay_hosted.customer_login_methods VALUES(p_realm,p_proof,ss.subject_digest,p_method)
        ON CONFLICT DO NOTHING;
    RETURN CASE WHEN FOUND THEN 'linked' ELSE 'conflict' END;
END $$;
