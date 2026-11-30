CREATE TABLE relay_hosted.customer_login_methods (
    realm uuid NOT NULL,
    proof_digest bytea NOT NULL CHECK (octet_length(proof_digest)=32),
    subject_digest bytea NOT NULL,
    method text NOT NULL CHECK (method IN ('oidc','google','telegram')),
    PRIMARY KEY (realm,proof_digest),
    UNIQUE (realm,subject_digest,method),
    FOREIGN KEY (realm,subject_digest) REFERENCES relay_hosted.external_identities(provider_id,subject_digest)
);

-- Login and linking take the same lock for an external proof before resolving ownership.
CREATE FUNCTION relay_hosted.lock_customer_login_proof(p_realm uuid,p_proof bytea)
RETURNS void LANGUAGE sql STRICT SET search_path=pg_catalog AS $$
    SELECT pg_advisory_xact_lock(hashtextextended(p_realm::text||encode(p_proof,'hex'),1136))
$$;

CREATE FUNCTION relay_hosted.complete_customer_proof(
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
    RETURN NEXT;
END $$;

CREATE FUNCTION relay_hosted.read_customer_login_methods(p_origin text,p_realm uuid,p_binding bytea,p_token bytea)
RETURNS TABLE(methods text[],fresh boolean,linking_open boolean)
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions;
BEGIN
    ss:=relay_hosted.key_authority(p_origin,p_realm,p_binding,p_token,false);
    IF ss.verifier IS NULL THEN RETURN; END IF;
    RETURN QUERY SELECT ARRAY(SELECT m.method FROM relay_hosted.customer_login_methods m
        WHERE m.realm=p_realm AND m.subject_digest=ss.subject_digest ORDER BY m.method),
        ss.created_at>clock_timestamp()-interval '10 minutes',
        relay_hosted.customer_effects_open(ss.scope_id);
END $$;

CREATE FUNCTION relay_hosted.link_customer_login_method(
    p_origin text,p_realm uuid,p_binding bytea,p_token bytea,p_method text,p_proof bytea,
    p_revision bigint,p_deadline bigint)
RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions; stamp timestamptz;
BEGIN
    IF p_method NOT IN ('google','telegram') OR octet_length(p_proof)<>32 THEN RETURN 'denied'; END IF;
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

REVOKE ALL ON FUNCTION relay_hosted.lock_customer_login_proof(uuid,bytea),
    relay_hosted.complete_customer_proof(text,uuid,text,text,bytea,bytea,text,bigint,bigint,bytea,uuid,boolean,uuid,integer,bytea),
    relay_hosted.read_customer_login_methods(text,uuid,bytea,bytea),
    relay_hosted.link_customer_login_method(text,uuid,bytea,bytea,text,bytea,bigint,bigint) FROM PUBLIC;
