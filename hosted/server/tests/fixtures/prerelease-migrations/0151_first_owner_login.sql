CREATE TABLE relay_hosted.first_owner_login (
    proof bytea PRIMARY KEY CHECK (octet_length(proof) = 32),
    installation_id uuid NOT NULL UNIQUE REFERENCES relay_hosted.installations(id) ON DELETE CASCADE,
    owner_id uuid NOT NULL REFERENCES relay_hosted.users(id) ON DELETE CASCADE,
    credential_id bytea NOT NULL REFERENCES relay_hosted.admin_credentials ON DELETE CASCADE,
    credential_revision bigint NOT NULL,
    installation_epoch bigint NOT NULL,
    owner_epoch bigint NOT NULL,
    login_revision bigint NOT NULL,
    service_revision bigint NOT NULL,
    expires_at timestamptz NOT NULL
);

CREATE FUNCTION relay_hosted.bind_first_owner_for_install(p_installation uuid,p_epoch bigint,p_origin text,
    p_owner uuid,p_credential bytea,p_passkey jsonb,p_deadline bigint,p_proof bytea)
RETURNS boolean LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
    IF NOT relay_hosted.bind_first_owner(p_installation,p_epoch,p_origin,p_owner,p_credential,p_passkey,p_deadline)
        THEN RETURN false; END IF;
    INSERT INTO relay_hosted.first_owner_login
        SELECT p_proof,i.id,p_owner,p_credential,c.revision,i.authorization_epoch,u.authorization_epoch,
            a.login_revision,s.revision,clock_timestamp()+interval '90 seconds'
        FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
        JOIN relay_hosted.users u ON u.id=i.owner_user_id
        JOIN relay_hosted.admin_assignments a ON a.user_id=u.id
        JOIN relay_hosted.admin_credentials c ON c.user_id=u.id AND c.credential_id=p_credential
        WHERE i.id=p_installation AND s.restore_operation IS NULL;
    IF NOT FOUND THEN RAISE EXCEPTION 'installation is restore-fenced'; END IF;
    RETURN true;
END $$;

CREATE FUNCTION relay_hosted.complete_first_owner_login(p_origin text,p_proof bytea,p_session bytea)
RETURNS boolean LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE h relay_hosted.first_owner_login; stamp timestamptz;
BEGIN
    SELECT * INTO h FROM relay_hosted.first_owner_login WHERE proof=p_proof AND expires_at>clock_timestamp();
    IF NOT FOUND THEN RETURN false; END IF;
    IF relay_hosted.lock_owner_authentication(p_origin) IS DISTINCT FROM h.owner_id THEN RETURN false; END IF;
    stamp := clock_timestamp();
    DELETE FROM relay_hosted.first_owner_login WHERE proof=p_proof AND expires_at>stamp;
    IF NOT FOUND OR NOT EXISTS (
        SELECT FROM relay_hosted.active_owner_credentials c
        JOIN relay_hosted.admin_assignments a ON a.user_id=c.user_id
        JOIN relay_hosted.service_control s ON s.installation_id=h.installation_id
        WHERE c.public_origin=p_origin AND c.user_id=h.owner_id AND c.credential_id=h.credential_id
            AND c.revision=h.credential_revision AND c.installation_epoch=h.installation_epoch AND c.user_epoch=h.owner_epoch
            AND a.login_revision=h.login_revision AND s.mode='setup' AND s.revision=h.service_revision
            AND NOT EXISTS (SELECT FROM relay_hosted.owner_totp_factors f WHERE f.owner_id=h.owner_id)
    ) THEN RETURN false; END IF;
    PERFORM relay_hosted.insert_owner_session(h.owner_id,h.credential_id,h.installation_epoch,h.owner_epoch,p_session,stamp);
    RETURN true;
END $$;

REVOKE ALL ON TABLE relay_hosted.first_owner_login FROM PUBLIC;
REVOKE ALL ON FUNCTION relay_hosted.bind_first_owner_for_install(uuid,bigint,text,uuid,bytea,jsonb,bigint,bytea),
    relay_hosted.complete_first_owner_login(text,bytea,bytea) FROM PUBLIC;
