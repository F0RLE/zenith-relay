ALTER TABLE relay_hosted.owner_totp_changes ALTER COLUMN confirmed_by DROP NOT NULL,
    ADD COLUMN approval_id uuid REFERENCES relay_hosted.owner_action_approvals(id),
    ADD CHECK (num_nonnulls(confirmed_by,approval_id)=1);
ALTER TABLE relay_hosted.owner_identity_changes ALTER COLUMN confirmed_by DROP NOT NULL,
    ADD COLUMN approval_id uuid REFERENCES relay_hosted.owner_action_approvals(id),
    ADD CHECK (num_nonnulls(confirmed_by,approval_id)=1);

DROP FUNCTION relay_hosted.change_owner_totp(text,bytea,uuid,uuid,bigint,uuid,bytea,bigint,bytea,bigint,bigint,boolean,boolean,bigint);
CREATE FUNCTION relay_hosted.change_owner_totp(p_origin text,p_session bytea,p_owner uuid,p_prior uuid,
    p_new uuid,p_seed bytea,p_new_step bigint,p_approval uuid,p_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE sess relay_hosted.admin_sessions; existing uuid; outcome text; stamp timestamptz; step bigint;
BEGIN
    IF p_owner IS NULL OR relay_hosted.lock_owner_authentication(p_origin) IS DISTINCT FROM p_owner
        THEN RETURN 'denied'; END IF;
    SELECT t.* INTO sess FROM relay_hosted.admin_sessions t WHERE t.verifier=p_session AND t.user_id=p_owner
        AND (relay_hosted.owner_passkey_session(p_origin,p_session)).user_id=p_owner FOR UPDATE;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    SELECT id INTO existing FROM relay_hosted.owner_totp_factors WHERE owner_id=p_owner;
    IF existing IS DISTINCT FROM p_prior THEN RETURN 'changed'; END IF;
    IF NOT EXISTS (SELECT FROM relay_hosted.owner_action_approvals a WHERE a.id=p_approval AND a.purpose='owner_totp'
        AND a.method=CASE WHEN p_prior IS NULL THEN 'recent_sign_in' ELSE 'totp' END) THEN RETURN 'expired'; END IF;
    IF p_new IS NULL THEN
        IF p_prior IS NULL OR p_seed IS NOT NULL OR p_new_step IS NOT NULL THEN RETURN 'changed'; END IF;
    ELSE
        IF p_prior=p_new OR p_seed IS NULL THEN RETURN 'changed'; END IF;
        step:=floor(extract(epoch FROM clock_timestamp())/30)::bigint;
        IF p_new_step IS NULL OR p_new_step NOT BETWEEN step-1 AND step+1 THEN RETURN 'invalid'; END IF;
    END IF;
    SELECT p.outcome,p.verified_at INTO outcome,stamp FROM relay_hosted.confirm_owner_payment(sess,
        uuid_send(p_approval),NULL,NULL,NULL,NULL,p_deadline_ms) p;
    IF outcome<>'verified' THEN RETURN outcome; END IF;

    DELETE FROM relay_hosted.owner_totp_factors WHERE owner_id=p_owner;
    IF p_new IS NOT NULL THEN
        INSERT INTO relay_hosted.owner_totp_factors VALUES (p_owner,p_new,p_seed,p_new_step,stamp,0);
    END IF;
    UPDATE relay_hosted.admin_assignments SET login_revision=login_revision+1 WHERE user_id=p_owner;
    DELETE FROM relay_hosted.admin_sessions WHERE user_id=p_owner;
    INSERT INTO relay_hosted.owner_totp_changes(owner_id,approval_id,action,at)
        VALUES(p_owner,p_approval,CASE WHEN p_prior IS NULL THEN 'enabled'
            WHEN p_new IS NULL THEN 'disabled' ELSE 'replaced' END,stamp);
    RETURN 'applied';
END $$;

DROP FUNCTION relay_hosted.change_owner_identity_link(text,bytea,uuid,text,bytea,bytea,bytea,bigint,bigint,boolean,boolean,bigint);
CREATE FUNCTION relay_hosted.change_owner_identity_link(p_origin text,p_tag bytea,p_owner uuid,p_provider text,
    p_binding bytea,p_subject bytea,p_approval uuid,p_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE sess relay_hosted.admin_sessions; stamp timestamptz; outcome text;
BEGIN
    IF p_owner IS NULL OR relay_hosted.lock_owner_authentication(p_origin) IS DISTINCT FROM p_owner THEN RETURN 'denied'; END IF;
    SELECT t.* INTO sess FROM relay_hosted.admin_sessions t WHERE t.verifier=p_tag AND t.user_id=p_owner
        AND (relay_hosted.owner_passkey_session(p_origin,p_tag)).user_id=p_owner FOR UPDATE;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    IF p_provider IS NULL OR p_provider NOT IN ('google','telegram') OR (p_binding IS NULL)<>(p_subject IS NULL)
        OR (p_binding IS NOT NULL AND (octet_length(p_binding)<>32 OR octet_length(p_subject)<>32))
        OR (p_binding IS NOT NULL)=EXISTS (SELECT FROM relay_hosted.owner_identity_links l
            WHERE l.owner_id=p_owner AND l.provider=p_provider) THEN RETURN 'changed'; END IF;
    IF NOT EXISTS (SELECT FROM relay_hosted.owner_action_approvals a WHERE a.id=p_approval AND a.purpose='owner_identity')
        THEN RETURN 'expired'; END IF;
    SELECT p.outcome,p.verified_at INTO outcome,stamp FROM relay_hosted.confirm_owner_payment(sess,
        uuid_send(p_approval),NULL,NULL,NULL,NULL,p_deadline_ms) p;
    IF outcome<>'verified' THEN RETURN outcome; END IF;

    IF p_binding IS NULL THEN
        DELETE FROM relay_hosted.owner_identity_links WHERE owner_id=p_owner AND provider=p_provider;
    ELSE
        INSERT INTO relay_hosted.owner_identity_links(owner_id,provider,binding,subject_tag)
            VALUES (p_owner,p_provider,p_binding,p_subject);
    END IF;
    UPDATE relay_hosted.admin_assignments SET login_revision=login_revision+1 WHERE user_id=p_owner;
    DELETE FROM relay_hosted.admin_sessions WHERE user_id=p_owner;
    INSERT INTO relay_hosted.owner_identity_changes(owner_id,provider,approval_id,action,at)
        VALUES(p_owner,p_provider,p_approval,CASE WHEN p_binding IS NULL THEN 'unlinked' ELSE 'linked' END,stamp);
    RETURN 'applied';
END $$;

REVOKE ALL ON FUNCTION relay_hosted.change_owner_totp(text,bytea,uuid,uuid,uuid,bytea,bigint,uuid,bigint),
    relay_hosted.change_owner_identity_link(text,bytea,uuid,text,bytea,bytea,uuid,bigint) FROM PUBLIC;
