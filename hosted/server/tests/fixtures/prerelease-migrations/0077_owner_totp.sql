ALTER TABLE relay_hosted.admin_assignments
    ADD COLUMN login_revision bigint NOT NULL DEFAULT 1 CHECK (login_revision > 0);

CREATE TABLE relay_hosted.owner_totp_factors (
    owner_id uuid PRIMARY KEY REFERENCES relay_hosted.admin_assignments,
    id uuid NOT NULL UNIQUE CHECK (id <> '00000000-0000-0000-0000-000000000000'),
    sealed_seed bytea NOT NULL CHECK (octet_length(sealed_seed)=52 AND substring(sealed_seed FOR 4)='\x5a485631'),
    last_step bigint NOT NULL CHECK (last_step >= 0),
    window_started_at timestamptz NOT NULL,
    window_attempts integer NOT NULL CHECK (window_attempts BETWEEN 0 AND 10)
);

CREATE TABLE relay_hosted.owner_totp_changes (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id uuid NOT NULL REFERENCES relay_hosted.admin_assignments,
    confirmed_by uuid NOT NULL REFERENCES relay_hosted.admin_credentials(passkey_id),
    action text NOT NULL CHECK (action IN ('enabled','replaced','disabled')),
    at timestamptz NOT NULL
);
CREATE TRIGGER immutable_owner_totp_change BEFORE UPDATE OR DELETE ON relay_hosted.owner_totp_changes
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

-- Serialize first proofs, factor changes, final proofs and local recovery.
CREATE FUNCTION relay_hosted.lock_owner_authentication(p_origin text)
RETURNS uuid LANGUAGE sql STRICT SET search_path=pg_catalog AS $$
    SELECT u.id FROM relay_hosted.installations i
    JOIN relay_hosted.service_control s ON s.installation_id=i.id
    JOIN relay_hosted.users u ON u.id=i.owner_user_id
    JOIN relay_hosted.admin_assignments a ON a.user_id=u.id
    WHERE i.singleton AND i.public_origin=p_origin AND i.setup_state='claimed'
        AND s.mode IN ('setup','qualification','maintenance') AND s.restore_operation IS NULL
        AND a.role='owner' AND a.revoked_at IS NULL AND u.disabled_at IS NULL
    FOR UPDATE OF i,s,u,a
$$;

CREATE FUNCTION relay_hosted.advance_owner_login_passkey(p_owner uuid,p_credential bytea,p_revision bigint,
    p_counter bigint,p_backup boolean,p_eligible boolean)
RETURNS uuid LANGUAGE sql STRICT SET search_path=pg_catalog AS $$
    UPDATE relay_hosted.admin_credentials SET revision=revision+1, passkey=
        jsonb_set(jsonb_set(jsonb_set(passkey,'{cred,counter}',to_jsonb(p_counter)),
            '{cred,backup_state}',to_jsonb(p_backup)),'{cred,backup_eligible}',to_jsonb(p_eligible))
    WHERE user_id=p_owner AND credential_id=p_credential AND revoked_at IS NULL AND revision=p_revision
        AND p_counter BETWEEN 0 AND 4294967295 AND (p_counter>(passkey #>> '{cred,counter}')::bigint
            OR (p_counter=0 AND (passkey #>> '{cred,counter}')::bigint=0))
    RETURNING passkey_id
$$;

CREATE FUNCTION relay_hosted.insert_owner_session(p_owner uuid,p_credential bytea,p_installation_epoch bigint,
    p_owner_epoch bigint,p_session bytea,p_now timestamptz)
RETURNS void LANGUAGE plpgsql STRICT SET search_path=pg_catalog AS $$
BEGIN
    DELETE FROM relay_hosted.admin_sessions WHERE expires_at<=p_now OR last_seen_at<=p_now-interval '20 minutes';
    DELETE FROM relay_hosted.admin_sessions WHERE verifier IN (
        SELECT verifier FROM relay_hosted.admin_sessions WHERE user_id=p_owner
        ORDER BY created_at DESC,verifier OFFSET 15
    );
    INSERT INTO relay_hosted.admin_sessions (verifier,user_id,credential_id,installation_epoch,user_epoch,
        created_at,last_seen_at,expires_at)
        VALUES (p_session,p_owner,p_credential,p_installation_epoch,p_owner_epoch,p_now,p_now,p_now+interval '8 hours');
END $$;

DROP FUNCTION relay_hosted.owner_login_context(text);
DROP FUNCTION relay_hosted.issue_admin_session(text,uuid,bytea,bigint,bigint,bigint,bigint,bigint,boolean,boolean,bytea);

CREATE FUNCTION relay_hosted.owner_login_context(p_origin text)
RETURNS TABLE(installation_epoch bigint,user_epoch bigint,login_revision bigint,deadline_ms bigint)
LANGUAGE sql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    -- Options do not disclose whether an owner is enrolled. Completion requires an active owner.
    SELECT i.authorization_epoch,coalesce(u.authorization_epoch,0),coalesce(a.login_revision,0),
        floor(extract(epoch FROM clock_timestamp())*1000)::bigint+120000
    FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
    LEFT JOIN relay_hosted.users u ON u.id=i.owner_user_id
    LEFT JOIN relay_hosted.admin_assignments a ON a.user_id=u.id
    WHERE i.singleton AND i.public_origin=p_origin
        AND s.mode IN ('setup','qualification','maintenance') AND s.restore_operation IS NULL
$$;

CREATE FUNCTION relay_hosted.complete_owner_passkey_login(p_origin text,p_owner uuid,p_credential bytea,
    p_installation_epoch bigint,p_owner_epoch bigint,p_login_revision bigint,p_revision bigint,
    p_deadline_ms bigint,p_counter bigint,p_backup boolean,p_eligible boolean,p_session bytea)
RETURNS TABLE(factor_id uuid,deadline_ms bigint)
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE stamp timestamptz; stamp_ms bigint;
BEGIN
    IF relay_hosted.lock_owner_authentication(p_origin) IS DISTINCT FROM p_owner THEN RETURN; END IF;
    stamp := clock_timestamp();
    stamp_ms := floor(extract(epoch FROM stamp)*1000)::bigint;
    IF p_deadline_ms<=stamp_ms OR p_deadline_ms>stamp_ms+120000 OR NOT EXISTS (
        SELECT FROM relay_hosted.active_owner_credentials c JOIN relay_hosted.admin_assignments a ON a.user_id=c.user_id
        WHERE c.user_id=p_owner AND c.credential_id=p_credential AND c.public_origin=p_origin
            AND c.installation_epoch=p_installation_epoch AND c.user_epoch=p_owner_epoch
            AND a.login_revision=p_login_revision
    ) THEN RETURN; END IF;
    IF relay_hosted.advance_owner_login_passkey(p_owner,p_credential,p_revision,p_counter,p_backup,p_eligible) IS NULL
        THEN RETURN; END IF;

    SELECT f.id INTO factor_id FROM relay_hosted.owner_totp_factors f WHERE f.owner_id=p_owner;
    IF factor_id IS NULL THEN
        PERFORM relay_hosted.insert_owner_session(p_owner,p_credential,p_installation_epoch,p_owner_epoch,p_session,stamp);
    END IF;
    deadline_ms := stamp_ms+120000;
    RETURN NEXT;
END $$;

CREATE FUNCTION relay_hosted.owner_totp_settings(p_origin text,p_session bytea)
RETURNS TABLE(factor_id uuid) LANGUAGE sql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT f.id FROM relay_hosted.owner_passkey_session(p_origin,p_session) sess
    LEFT JOIN relay_hosted.owner_totp_factors f ON f.owner_id=sess.user_id
    WHERE sess.verifier IS NOT NULL
$$;

-- Charge code checks across browsers and process restarts before opening the seed.
CREATE FUNCTION relay_hosted.claim_owner_totp_check(p_origin text,p_owner uuid,p_factor uuid)
RETURNS TABLE(result text,sealed_seed bytea,epoch_seconds bigint)
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE stamp timestamptz; material bytea;
BEGIN
    IF relay_hosted.lock_owner_authentication(p_origin) IS DISTINCT FROM p_owner THEN RETURN; END IF;
    IF NOT EXISTS (SELECT FROM relay_hosted.owner_totp_factors WHERE owner_id=p_owner AND id=p_factor)
        THEN RETURN; END IF;
    stamp := clock_timestamp();
    UPDATE relay_hosted.owner_totp_factors f
    SET window_started_at=CASE WHEN f.window_started_at<=stamp-interval '2 minutes' THEN stamp ELSE f.window_started_at END,
        window_attempts=CASE WHEN f.window_started_at<=stamp-interval '2 minutes' THEN 1 ELSE f.window_attempts+1 END
    WHERE f.owner_id=p_owner AND f.id=p_factor
        AND (f.window_started_at<=stamp-interval '2 minutes' OR f.window_attempts<10)
    RETURNING f.sealed_seed INTO material;
    IF NOT FOUND THEN RETURN QUERY SELECT 'limited'::text,NULL::bytea,NULL::bigint;
    ELSE RETURN QUERY SELECT 'ready'::text,material,floor(extract(epoch FROM stamp))::bigint; END IF;
END $$;

CREATE FUNCTION relay_hosted.finish_owner_totp_login(p_origin text,p_owner uuid,p_credential bytea,
    p_installation_epoch bigint,p_owner_epoch bigint,p_login_revision bigint,p_factor uuid,
    p_deadline_ms bigint,p_step bigint,p_session bytea)
RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE stamp timestamptz; stamp_ms bigint; current_step bigint;
BEGIN
    IF relay_hosted.lock_owner_authentication(p_origin) IS DISTINCT FROM p_owner THEN RETURN 'expired'; END IF;
    stamp := clock_timestamp();
    stamp_ms := floor(extract(epoch FROM stamp)*1000)::bigint;
    IF p_deadline_ms<=stamp_ms OR p_deadline_ms>stamp_ms+120000 OR NOT EXISTS (
        SELECT FROM relay_hosted.active_owner_credentials c JOIN relay_hosted.admin_assignments a ON a.user_id=c.user_id
        WHERE c.user_id=p_owner AND c.credential_id=p_credential AND c.public_origin=p_origin
            AND c.installation_epoch=p_installation_epoch AND c.user_epoch=p_owner_epoch
            AND a.login_revision=p_login_revision
    ) THEN RETURN 'expired'; END IF;
    current_step := floor(extract(epoch FROM stamp)/30)::bigint;
    UPDATE relay_hosted.owner_totp_factors SET last_step=p_step WHERE owner_id=p_owner AND id=p_factor
        AND p_step>last_step AND p_step BETWEEN current_step-1 AND current_step+1;
    IF NOT FOUND THEN RETURN 'invalid'; END IF;
    PERFORM relay_hosted.insert_owner_session(p_owner,p_credential,p_installation_epoch,p_owner_epoch,p_session,stamp);
    RETURN 'signed_in';
END $$;

CREATE FUNCTION relay_hosted.change_owner_totp(p_origin text,p_session bytea,p_owner uuid,p_prior uuid,
    p_prior_step bigint,p_new uuid,p_seed bytea,p_new_step bigint,p_credential bytea,p_revision bigint,
    p_counter bigint,p_backup boolean,p_eligible boolean,p_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE stamp timestamptz; stamp_ms bigint; current_step bigint; existing relay_hosted.owner_totp_factors; confirmer uuid;
BEGIN
    IF p_owner IS NULL OR relay_hosted.lock_owner_authentication(p_origin) IS DISTINCT FROM p_owner
        THEN RETURN 'denied'; END IF;
    PERFORM FROM relay_hosted.admin_sessions sess WHERE sess.verifier=p_session AND sess.user_id=p_owner
        AND (relay_hosted.owner_passkey_session(p_origin,p_session)).user_id=p_owner FOR UPDATE;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    stamp := clock_timestamp();
    stamp_ms := floor(extract(epoch FROM stamp)*1000)::bigint;
    IF p_deadline_ms IS NULL OR p_deadline_ms<=stamp_ms OR p_deadline_ms>stamp_ms+180000
        THEN RETURN 'expired'; END IF;
    SELECT * INTO existing FROM relay_hosted.owner_totp_factors WHERE owner_id=p_owner;
    IF existing.id IS DISTINCT FROM p_prior THEN RETURN 'changed'; END IF;
    current_step := floor(extract(epoch FROM stamp)/30)::bigint;
    IF p_prior IS NOT NULL AND (p_prior_step IS NULL OR p_prior_step<=existing.last_step
        OR p_prior_step NOT BETWEEN current_step-1 AND current_step+1) THEN RETURN 'invalid'; END IF;
    IF p_new IS NULL THEN
        IF p_prior IS NULL OR p_seed IS NOT NULL OR p_new_step IS NOT NULL THEN RETURN 'changed'; END IF;
    ELSE
        IF p_prior=p_new OR p_seed IS NULL THEN RETURN 'changed'; END IF;
        IF p_new_step IS NULL OR p_new_step NOT BETWEEN current_step-1 AND current_step+1 THEN RETURN 'invalid'; END IF;
    END IF;
    confirmer := relay_hosted.advance_owner_login_passkey(p_owner,p_credential,p_revision,p_counter,p_backup,p_eligible);
    IF confirmer IS NULL THEN RETURN 'changed'; END IF;

    DELETE FROM relay_hosted.owner_totp_factors WHERE owner_id=p_owner;
    IF p_new IS NOT NULL THEN
        INSERT INTO relay_hosted.owner_totp_factors VALUES (p_owner,p_new,p_seed,p_new_step,stamp,0);
    END IF;
    UPDATE relay_hosted.admin_assignments SET login_revision=login_revision+1 WHERE user_id=p_owner;
    DELETE FROM relay_hosted.admin_sessions WHERE user_id=p_owner;
    INSERT INTO relay_hosted.owner_totp_changes (owner_id,confirmed_by,action,at)
        VALUES (p_owner,confirmer,CASE WHEN p_prior IS NULL THEN 'enabled'
            WHEN p_new IS NULL THEN 'disabled' ELSE 'replaced' END,stamp);
    RETURN 'applied';
END $$;

CREATE FUNCTION relay_hosted.reset_owner_totp_after_recovery()
RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    DELETE FROM relay_hosted.owner_totp_factors WHERE owner_id=NEW.owner_id;
    RETURN NEW;
END $$;
CREATE TRIGGER reset_recovered_owner_totp AFTER INSERT ON relay_hosted.owner_recoveries
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reset_owner_totp_after_recovery();

REVOKE ALL ON FUNCTION relay_hosted.lock_owner_authentication(text),
    relay_hosted.advance_owner_login_passkey(uuid,bytea,bigint,bigint,boolean,boolean),
    relay_hosted.insert_owner_session(uuid,bytea,bigint,bigint,bytea,timestamptz),
    relay_hosted.reset_owner_totp_after_recovery(),relay_hosted.owner_login_context(text),
    relay_hosted.complete_owner_passkey_login(text,uuid,bytea,bigint,bigint,bigint,bigint,bigint,bigint,boolean,boolean,bytea),
    relay_hosted.owner_totp_settings(text,bytea),relay_hosted.claim_owner_totp_check(text,uuid,uuid),
    relay_hosted.finish_owner_totp_login(text,uuid,bytea,bigint,bigint,bigint,uuid,bigint,bigint,bytea),
    relay_hosted.change_owner_totp(text,bytea,uuid,uuid,bigint,uuid,bytea,bigint,bytea,bigint,bigint,boolean,boolean,bigint) FROM PUBLIC;
