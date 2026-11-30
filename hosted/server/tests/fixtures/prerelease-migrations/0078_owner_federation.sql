CREATE TABLE relay_hosted.owner_identity_links (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id uuid NOT NULL REFERENCES relay_hosted.admin_assignments,
    provider text NOT NULL CHECK (provider IN ('google','telegram')),
    binding bytea NOT NULL CHECK (octet_length(binding)=32),
    subject_tag bytea NOT NULL CHECK (octet_length(subject_tag)=32),
    UNIQUE (owner_id,provider)
);

CREATE TABLE relay_hosted.owner_identity_changes (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id uuid NOT NULL REFERENCES relay_hosted.admin_assignments,
    provider text NOT NULL CHECK (provider IN ('google','telegram')),
    confirmed_by uuid NOT NULL REFERENCES relay_hosted.admin_credentials(passkey_id),
    action text NOT NULL CHECK (action IN ('linked','unlinked')),
    at timestamptz NOT NULL
);
CREATE TRIGGER immutable_owner_identity_change BEFORE UPDATE OR DELETE ON relay_hosted.owner_identity_changes
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

ALTER TABLE relay_hosted.admin_sessions
    ALTER COLUMN credential_id DROP NOT NULL,
    ADD COLUMN identity_link_id uuid REFERENCES relay_hosted.owner_identity_links ON DELETE CASCADE,
    ADD CHECK (num_nonnulls(credential_id,identity_link_id)=1);

CREATE VIEW relay_hosted.active_owner_authority AS
    SELECT i.public_origin,i.authorization_epoch AS installation_epoch,u.id AS user_id,
        u.authorization_epoch AS user_epoch,a.login_revision,s.mode
    FROM relay_hosted.installations i
    JOIN relay_hosted.service_control s ON s.installation_id=i.id
    JOIN relay_hosted.users u ON u.id=i.owner_user_id
    JOIN relay_hosted.admin_assignments a ON a.user_id=u.id
    WHERE i.singleton AND i.setup_state='claimed' AND s.mode IN ('setup','qualification','maintenance')
        AND s.restore_operation IS NULL AND a.role='owner' AND a.revoked_at IS NULL AND u.disabled_at IS NULL;

CREATE FUNCTION relay_hosted.owner_session_source(p_owner uuid,p_credential bytea,p_link uuid)
RETURNS boolean LANGUAGE sql STABLE SET search_path=pg_catalog AS $$
    SELECT CASE WHEN p_credential IS NOT NULL AND p_link IS NULL THEN EXISTS (
        SELECT FROM relay_hosted.admin_credentials c
        WHERE c.user_id=p_owner AND c.credential_id=p_credential AND c.revoked_at IS NULL
    ) WHEN p_link IS NOT NULL AND p_credential IS NULL THEN EXISTS (
        SELECT FROM relay_hosted.owner_identity_links l WHERE l.owner_id=p_owner AND l.id=p_link
    ) ELSE false END
$$;

-- Existing callers use this helper for browser authority. The actual
-- passkey proof is verified separately by each privileged mutation.
CREATE OR REPLACE FUNCTION relay_hosted.owner_passkey_session(p_origin text,p_tag bytea)
RETURNS relay_hosted.admin_sessions LANGUAGE sql STRICT SET search_path=pg_catalog AS $$
    SELECT sess.* FROM relay_hosted.active_owner_authority a
    JOIN relay_hosted.admin_sessions sess ON (sess.user_id,sess.installation_epoch,sess.user_epoch)
        =(a.user_id,a.installation_epoch,a.user_epoch)
    WHERE a.public_origin=p_origin AND sess.verifier=p_tag AND sess.expires_at>clock_timestamp()
        AND sess.last_seen_at>clock_timestamp()-interval '20 minutes'
        AND relay_hosted.owner_session_source(sess.user_id,sess.credential_id,sess.identity_link_id)
$$;

CREATE OR REPLACE FUNCTION relay_hosted.read_admin_overview(text,bytea)
RETURNS text LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
    UPDATE relay_hosted.admin_sessions sess SET last_seen_at=clock_timestamp()
    FROM relay_hosted.active_owner_authority a WHERE sess.verifier=$2 AND a.public_origin=$1
        AND (sess.user_id,sess.installation_epoch,sess.user_epoch)=(a.user_id,a.installation_epoch,a.user_epoch)
        AND sess.expires_at>clock_timestamp() AND sess.last_seen_at>clock_timestamp()-interval '20 minutes'
        AND relay_hosted.owner_session_source(sess.user_id,sess.credential_id,sess.identity_link_id)
    RETURNING a.mode
$$;

CREATE OR REPLACE FUNCTION relay_hosted.owner_usage_session(origin text,tag bytea)
RETURNS boolean LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT EXISTS (
        SELECT FROM relay_hosted.active_owner_authority a JOIN relay_hosted.admin_sessions s
        ON (s.user_id,s.installation_epoch,s.user_epoch)=(a.user_id,a.installation_epoch,a.user_epoch)
        WHERE a.public_origin=origin AND s.verifier=tag AND s.expires_at>statement_timestamp()
            AND s.last_seen_at>statement_timestamp()-interval '20 minutes'
            AND relay_hosted.owner_session_source(s.user_id,s.credential_id,s.identity_link_id)
    )
$$;

CREATE OR REPLACE FUNCTION relay_hosted.lock_capture_owner(p_origin text,p_tag bytea)
RETURNS relay_hosted.admin_sessions LANGUAGE sql SET search_path=pg_catalog AS $$
    SELECT s.* FROM relay_hosted.active_owner_authority a JOIN relay_hosted.admin_sessions s
    ON (s.user_id,s.installation_epoch,s.user_epoch)=(a.user_id,a.installation_epoch,a.user_epoch)
    WHERE a.public_origin=p_origin AND s.verifier=p_tag AND s.expires_at>clock_timestamp()
        AND s.last_seen_at>clock_timestamp()-interval '20 minutes'
        AND relay_hosted.owner_session_source(s.user_id,s.credential_id,s.identity_link_id)
    FOR SHARE OF s,a NOWAIT
$$;

CREATE OR REPLACE FUNCTION relay_hosted.owner_passkeys(p_origin text,p_tag bytea)
RETURNS jsonb LANGUAGE sql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('passkeys',(
        SELECT jsonb_agg(jsonb_build_object('id',k.passkey_id,'label',k.label,
            'created_ms',floor(extract(epoch FROM k.created_at)*1000)::bigint,
            'current',coalesce(k.credential_id=sess.credential_id,false)) ORDER BY k.created_at,k.passkey_id)
        FROM relay_hosted.admin_credentials k WHERE k.user_id=sess.user_id AND k.revoked_at IS NULL
    ))
    FROM relay_hosted.owner_passkey_session(p_origin,p_tag) sess WHERE sess.verifier IS NOT NULL
$$;

CREATE FUNCTION relay_hosted.insert_owner_browser_session(p_owner uuid,p_credential bytea,p_link uuid,
    p_installation_epoch bigint,p_owner_epoch bigint,p_session bytea,p_now timestamptz)
RETURNS void LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    DELETE FROM relay_hosted.admin_sessions WHERE expires_at<=p_now OR last_seen_at<=p_now-interval '20 minutes';
    DELETE FROM relay_hosted.admin_sessions WHERE verifier IN (
        SELECT verifier FROM relay_hosted.admin_sessions WHERE user_id=p_owner
        ORDER BY created_at DESC,verifier OFFSET 15
    );
    INSERT INTO relay_hosted.admin_sessions (verifier,user_id,credential_id,identity_link_id,
        installation_epoch,user_epoch,created_at,last_seen_at,expires_at)
    VALUES (p_session,p_owner,p_credential,p_link,p_installation_epoch,p_owner_epoch,p_now,p_now,p_now+interval '8 hours');
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.insert_owner_session(p_owner uuid,p_credential bytea,p_installation_epoch bigint,
    p_owner_epoch bigint,p_session bytea,p_now timestamptz)
RETURNS void LANGUAGE sql STRICT SET search_path=pg_catalog AS $$
    SELECT relay_hosted.insert_owner_browser_session(p_owner,p_credential,NULL,p_installation_epoch,p_owner_epoch,p_session,p_now)
$$;

CREATE FUNCTION relay_hosted.owner_identity_login_context(p_origin text,p_provider text,p_binding bytea)
RETURNS TABLE(owner_id uuid,link_id uuid,installation_epoch bigint,user_epoch bigint,login_revision bigint,deadline_ms bigint)
LANGUAGE sql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT a.user_id,l.id,a.installation_epoch,a.user_epoch,a.login_revision,
        floor(extract(epoch FROM clock_timestamp())*1000)::bigint+180000
    FROM relay_hosted.active_owner_authority a JOIN relay_hosted.owner_identity_links l ON l.owner_id=a.user_id
    WHERE a.public_origin=p_origin AND l.provider=p_provider AND l.binding=p_binding
$$;

CREATE FUNCTION relay_hosted.owner_identity_links_for_session(p_origin text,p_tag bytea)
RETURNS TABLE(provider text,binding bytea) LANGUAGE sql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT l.provider,l.binding FROM relay_hosted.owner_passkey_session(p_origin,p_tag) sess
    JOIN relay_hosted.owner_identity_links l ON l.owner_id=sess.user_id
$$;

CREATE FUNCTION relay_hosted.complete_owner_identity_login(p_origin text,p_owner uuid,p_link uuid,
    p_binding bytea,p_subject_tag bytea,p_installation_epoch bigint,p_owner_epoch bigint,p_login_revision bigint,
    p_deadline_ms bigint,p_session bytea)
RETURNS TABLE(factor_id uuid,deadline_ms bigint)
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE stamp timestamptz; stamp_ms bigint;
BEGIN
    IF relay_hosted.lock_owner_authentication(p_origin) IS DISTINCT FROM p_owner THEN RETURN; END IF;
    stamp:=clock_timestamp(); stamp_ms:=floor(extract(epoch FROM stamp)*1000)::bigint;
    IF p_deadline_ms<=stamp_ms OR p_deadline_ms>stamp_ms+180000 OR NOT EXISTS (
        SELECT FROM relay_hosted.active_owner_authority a JOIN relay_hosted.owner_identity_links l ON l.owner_id=a.user_id
        WHERE a.user_id=p_owner AND a.public_origin=p_origin AND a.installation_epoch=p_installation_epoch
            AND a.user_epoch=p_owner_epoch AND a.login_revision=p_login_revision
            AND l.id=p_link AND l.binding=p_binding AND l.subject_tag=p_subject_tag
    ) THEN RETURN; END IF;
    SELECT f.id INTO factor_id FROM relay_hosted.owner_totp_factors f WHERE f.owner_id=p_owner;
    IF factor_id IS NULL THEN
        PERFORM relay_hosted.insert_owner_browser_session(p_owner,NULL,p_link,p_installation_epoch,p_owner_epoch,p_session,stamp);
    END IF;
    deadline_ms:=stamp_ms+120000;
    RETURN NEXT;
END $$;

DROP FUNCTION relay_hosted.finish_owner_totp_login(text,uuid,bytea,bigint,bigint,bigint,uuid,bigint,bigint,bytea);
CREATE FUNCTION relay_hosted.finish_owner_totp_login(p_origin text,p_owner uuid,p_credential bytea,p_link uuid,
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
    RETURN 'signed_in';
END $$;

CREATE FUNCTION relay_hosted.change_owner_identity_link(p_origin text,p_tag bytea,p_owner uuid,p_provider text,
    p_binding bytea,p_subject bytea,p_credential bytea,p_revision bigint,p_counter bigint,
    p_backup boolean,p_eligible boolean,p_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE sess relay_hosted.admin_sessions; stamp timestamptz; outcome text; confirmer uuid;
BEGIN
    IF p_owner IS NULL OR relay_hosted.lock_owner_authentication(p_origin) IS DISTINCT FROM p_owner THEN RETURN 'denied'; END IF;
    SELECT t.* INTO sess FROM relay_hosted.admin_sessions t WHERE t.verifier=p_tag AND t.user_id=p_owner
        AND (relay_hosted.owner_passkey_session(p_origin,p_tag)).user_id=p_owner FOR UPDATE;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    IF p_provider IS NULL OR p_provider NOT IN ('google','telegram') OR (p_binding IS NULL)<>(p_subject IS NULL)
        OR (p_binding IS NOT NULL AND (octet_length(p_binding)<>32 OR octet_length(p_subject)<>32))
        OR (p_binding IS NOT NULL)=EXISTS (SELECT FROM relay_hosted.owner_identity_links l
            WHERE l.owner_id=p_owner AND l.provider=p_provider) THEN RETURN 'changed'; END IF;

    SELECT c.outcome,c.confirmer,c.verified_at INTO outcome,confirmer,stamp FROM relay_hosted.confirm_owner_payment(sess,
        p_credential,p_revision,p_counter,p_backup,p_eligible,p_deadline_ms) c;
    IF outcome<>'verified' THEN RETURN outcome; END IF;
    IF p_binding IS NULL THEN
        DELETE FROM relay_hosted.owner_identity_links WHERE owner_id=p_owner AND provider=p_provider;
    ELSE
        INSERT INTO relay_hosted.owner_identity_links(owner_id,provider,binding,subject_tag)
            VALUES (p_owner,p_provider,p_binding,p_subject);
    END IF;
    UPDATE relay_hosted.admin_assignments SET login_revision=login_revision+1 WHERE user_id=p_owner;
    DELETE FROM relay_hosted.admin_sessions WHERE user_id=p_owner;
    INSERT INTO relay_hosted.owner_identity_changes(owner_id,provider,confirmed_by,action,at)
        VALUES (p_owner,p_provider,confirmer,CASE WHEN p_binding IS NULL THEN 'unlinked' ELSE 'linked' END,stamp);
    RETURN 'applied';
END $$;

CREATE FUNCTION relay_hosted.reset_owner_identity_after_recovery()
RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    DELETE FROM relay_hosted.owner_identity_links WHERE owner_id=NEW.owner_id;
    RETURN NEW;
END $$;
CREATE TRIGGER reset_recovered_owner_identity AFTER INSERT ON relay_hosted.owner_recoveries
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reset_owner_identity_after_recovery();

REVOKE ALL ON FUNCTION relay_hosted.owner_session_source(uuid,bytea,uuid),
    relay_hosted.insert_owner_browser_session(uuid,bytea,uuid,bigint,bigint,bytea,timestamptz),
    relay_hosted.owner_identity_login_context(text,text,bytea),relay_hosted.owner_identity_links_for_session(text,bytea),
    relay_hosted.complete_owner_identity_login(text,uuid,uuid,bytea,bytea,bigint,bigint,bigint,bigint,bytea),
    relay_hosted.finish_owner_totp_login(text,uuid,bytea,uuid,bigint,bigint,bigint,uuid,bigint,bigint,bytea),
    relay_hosted.change_owner_identity_link(text,bytea,uuid,text,bytea,bytea,bytea,bigint,bigint,boolean,boolean,bigint),
    relay_hosted.reset_owner_identity_after_recovery() FROM PUBLIC;
