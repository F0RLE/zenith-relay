DROP FUNCTION relay_hosted.complete_customer_proof(text,uuid,text,text,bytea,bytea,text,bigint,bigint,bytea,uuid,boolean,uuid,integer,bytea,text);

CREATE FUNCTION relay_hosted.complete_customer_proof(p_origin text, p_realm uuid, p_issuer text, p_client text,
    p_binding bytea, p_proof bytea, p_method text, p_revision bigint, p_deadline bigint, p_session bytea, p_instance uuid,
    p_review boolean, p_invite uuid, p_rate integer, p_challenge bytea, p_register boolean, p_email_name text DEFAULT NULL)
    RETURNS TABLE(result text, candidate_id uuid)
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE canonical bytea; registered boolean; operating boolean;
BEGIN
    IF octet_length(p_proof) IS DISTINCT FROM 32 OR octet_length(p_session) IS DISTINCT FROM 32 OR p_instance IS NULL
        OR p_method IS NULL OR p_method NOT IN ('oidc','google','telegram')
        OR p_register IS NULL OR p_review IS NULL OR (p_register AND p_review) THEN RETURN; END IF;

    PERFORM relay_hosted.lock_customer_login_proof(p_realm,p_proof);
    SELECT m.subject_digest INTO canonical FROM relay_hosted.customer_login_methods m
        WHERE m.realm=p_realm AND m.proof_digest=p_proof AND m.method=p_method;
    SELECT s.runtime_enabled INTO operating
        FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
        WHERE i.public_origin=p_origin AND s.revision=p_revision AND s.restore_operation IS NULL FOR SHARE OF i,s;
    IF NOT FOUND OR p_deadline IS NULL OR clock_timestamp()>=to_timestamp(p_deadline/1000.0) THEN RETURN; END IF;
    IF p_register AND relay_hosted.customer_registration_open(p_origin,p_realm,p_binding) IS DISTINCT FROM true
        THEN RETURN; END IF;

    -- Reviewed qualification can still provision an approved identity on sign-in.
    IF operating AND NOT p_review THEN
        SELECT EXISTS (SELECT FROM relay_hosted.external_identities e
            WHERE e.provider_id=p_realm AND e.subject_digest=coalesce(canonical,p_proof)) INTO registered;
        IF registered AND p_register THEN
            result:='already_registered'; RETURN NEXT; RETURN;
        ELSIF NOT registered AND NOT p_register THEN
            IF relay_hosted.customer_registration_open(p_origin,p_realm,p_binding) THEN
                result:='registration_required'; RETURN NEXT;
            END IF;
            RETURN;
        END IF;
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
        UPDATE relay_hosted.customer_sessions SET login_method=p_method,email_name=p_email_name WHERE verifier=p_session;
    ELSIF result='totp' THEN
        UPDATE relay_hosted.customer_totp_logins SET login_method=p_method,email_name=p_email_name WHERE verifier=p_challenge;
    END IF;
    RETURN NEXT;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.complete_customer_proof(text,uuid,text,text,bytea,bytea,text,bigint,bigint,bytea,uuid,boolean,uuid,integer,bytea,boolean,text) FROM PUBLIC;
