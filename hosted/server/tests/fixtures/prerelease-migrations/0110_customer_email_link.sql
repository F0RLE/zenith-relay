CREATE OR REPLACE FUNCTION relay_hosted.link_customer_login_method(
    p_origin text,p_realm uuid,p_binding bytea,p_token bytea,p_method text,p_proof bytea,
    p_revision bigint,p_deadline bigint)
RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions; stamp timestamptz;
BEGIN
    IF p_method NOT IN ('oidc','google','telegram') OR octet_length(p_proof)<>32 THEN RETURN 'denied'; END IF;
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
