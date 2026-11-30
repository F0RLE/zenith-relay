CREATE TABLE relay_hosted.customer_totp (
    user_id uuid PRIMARY KEY REFERENCES relay_hosted.users,
    factor_id uuid NOT NULL UNIQUE,
    seed bytea NOT NULL CHECK (octet_length(seed) BETWEEN 32 AND 256),
    recovery_digest bytea CHECK (octet_length(recovery_digest)=32),
    last_step bigint NOT NULL CHECK (last_step>=0)
);
CREATE TABLE relay_hosted.customer_totp_budget (
    user_id uuid PRIMARY KEY REFERENCES relay_hosted.users,
    reset_at timestamptz NOT NULL,
    checks integer NOT NULL CHECK (checks BETWEEN 1 AND 10)
);
CREATE TABLE relay_hosted.customer_totp_enrollments (
    user_id uuid PRIMARY KEY REFERENCES relay_hosted.users,
    verifier bytea NOT NULL REFERENCES relay_hosted.customer_sessions ON DELETE CASCADE,
    factor_id uuid NOT NULL,
    seed bytea NOT NULL CHECK (octet_length(seed) BETWEEN 32 AND 256),
    recovery_digest bytea NOT NULL CHECK (octet_length(recovery_digest)=32),
    expires_at timestamptz NOT NULL
);
CREATE TABLE relay_hosted.customer_totp_logins (
    verifier bytea PRIMARY KEY CHECK (octet_length(verifier)=32),
    user_id uuid NOT NULL REFERENCES relay_hosted.users,
    factor_id uuid NOT NULL,
    scope_id uuid NOT NULL REFERENCES relay_hosted.configuration_revisions,
    provider_id uuid NOT NULL REFERENCES relay_hosted.identity_providers,
    subject_digest bytea NOT NULL CHECK (octet_length(subject_digest)=32),
    workspace_id uuid NOT NULL REFERENCES relay_hosted.workspaces,
    installation_epoch bigint NOT NULL,
    user_epoch bigint NOT NULL,
    revision bigint NOT NULL,
    browser_instance uuid NOT NULL,
    expires_at timestamptz NOT NULL
);
CREATE INDEX customer_totp_logins_expiry ON relay_hosted.customer_totp_logins(expires_at);

CREATE FUNCTION relay_hosted.take_customer_totp_budget(person uuid)
RETURNS boolean LANGUAGE sql STRICT SET search_path=pg_catalog AS $$
    WITH claimed AS (
        INSERT INTO relay_hosted.customer_totp_budget AS b VALUES(person,statement_timestamp()+interval '5 minutes',1)
        ON CONFLICT (user_id) DO UPDATE
          SET checks=CASE WHEN b.reset_at<=statement_timestamp() THEN 1 ELSE b.checks+1 END,
              reset_at=CASE WHEN b.reset_at<=statement_timestamp() THEN excluded.reset_at ELSE b.reset_at END
        WHERE b.reset_at<=statement_timestamp() OR b.checks<10
        RETURNING 1
    ) SELECT EXISTS(SELECT FROM claimed)
$$;

CREATE FUNCTION relay_hosted.customer_totp_account(origin text, provider uuid, binding bytea, token bytea)
RETURNS relay_hosted.customer_sessions LANGUAGE plpgsql STRICT SET search_path=pg_catalog AS $$
BEGIN
    PERFORM FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
        WHERE i.public_origin=origin AND s.restore_operation IS NULL FOR SHARE OF i,s;
    IF NOT FOUND THEN RETURN NULL; END IF;
    PERFORM FROM relay_hosted.users u JOIN relay_hosted.customer_sessions ss ON ss.user_id=u.id
        WHERE ss.verifier=token FOR NO KEY UPDATE OF u;
    IF NOT FOUND THEN RETURN NULL; END IF;
    RETURN relay_hosted.key_authority(origin,provider,binding,token,false);
END $$;

CREATE FUNCTION relay_hosted.customer_totp_status(origin text, provider uuid, binding bytea, token bytea)
RETURNS boolean LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,false);
    IF ss.verifier IS NULL THEN RETURN NULL; END IF;
    RETURN EXISTS (SELECT FROM relay_hosted.customer_totp f WHERE f.user_id=ss.user_id);
END $$;

CREATE FUNCTION relay_hosted.prepare_customer_totp(origin text, provider uuid, binding bytea, token bytea,
    factor uuid, sealed bytea, recovery bytea)
RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions;
BEGIN
    ss:=relay_hosted.customer_totp_account(origin,provider,binding,token);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    IF EXISTS (SELECT FROM relay_hosted.customer_totp WHERE user_id=ss.user_id) THEN RETURN 'changed'; END IF;
    IF ss.created_at<=clock_timestamp()-interval '10 minutes' THEN RETURN 'recent_login'; END IF;
    INSERT INTO relay_hosted.customer_totp_enrollments VALUES(ss.user_id,token,factor,sealed,recovery,
        least(ss.expires_at,ss.created_at+interval '10 minutes',clock_timestamp()+interval '5 minutes'))
    ON CONFLICT (user_id) DO UPDATE SET verifier=excluded.verifier,factor_id=excluded.factor_id,
        seed=excluded.seed,recovery_digest=excluded.recovery_digest,expires_at=excluded.expires_at;
    RETURN 'ready';
END $$;

CREATE FUNCTION relay_hosted.claim_customer_totp_change(origin text, provider uuid, binding bytea, token bytea, enabling boolean)
RETURNS TABLE(outcome text,person uuid,factor uuid,sealed bytea)
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions;
BEGIN
    ss:=relay_hosted.customer_totp_account(origin,provider,binding,token);
    IF ss.verifier IS NULL THEN outcome:='denied'; RETURN NEXT; RETURN; END IF;
    person:=ss.user_id;
    IF enabling THEN
        SELECT e.factor_id,e.seed INTO factor,sealed FROM relay_hosted.customer_totp_enrollments e
            WHERE e.user_id=person AND e.verifier=token AND e.expires_at>clock_timestamp();
    ELSE
        SELECT f.factor_id,f.seed INTO factor,sealed FROM relay_hosted.customer_totp f WHERE f.user_id=person;
    END IF;
    IF NOT FOUND THEN
        outcome:='expired';
    ELSIF NOT relay_hosted.take_customer_totp_budget(person) THEN
        outcome:='limited'; factor:=NULL; sealed:=NULL;
    ELSE outcome:='ready';
    END IF;
    RETURN NEXT;
END $$;

CREATE FUNCTION relay_hosted.apply_customer_totp_change(origin text, provider uuid, binding bytea, token bytea,
    factor uuid, enabling boolean, accepted_step bigint, recovery bytea)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions;
BEGIN
    ss:=relay_hosted.customer_totp_account(origin,provider,binding,token);
    IF ss.verifier IS NULL OR factor IS NULL OR enabling IS NULL THEN RETURN false; END IF;
    IF enabling THEN
        INSERT INTO relay_hosted.customer_totp (user_id,factor_id,seed,recovery_digest,last_step)
        SELECT e.user_id,e.factor_id,e.seed,e.recovery_digest,accepted_step
        FROM relay_hosted.customer_totp_enrollments e WHERE e.user_id=ss.user_id AND e.verifier=token
            AND e.factor_id=factor AND e.expires_at>clock_timestamp() AND accepted_step>=0
        ON CONFLICT (user_id) DO NOTHING;
    ELSE
        DELETE FROM relay_hosted.customer_totp f WHERE f.user_id=ss.user_id AND f.factor_id=factor
            AND (f.last_step<accepted_step OR f.recovery_digest=recovery);
    END IF;
    IF NOT FOUND THEN RETURN false; END IF;
    DELETE FROM relay_hosted.customer_totp_enrollments WHERE user_id=ss.user_id;
    DELETE FROM relay_hosted.customer_totp_logins WHERE user_id=ss.user_id;
    DELETE FROM relay_hosted.customer_sessions WHERE user_id=ss.user_id AND verifier<>token;
    RETURN true;
END $$;

CREATE FUNCTION relay_hosted.customer_totp_login_authority(origin text, token bytea, instance uuid)
RETURNS relay_hosted.customer_totp_logins LANGUAGE plpgsql STRICT SET search_path=pg_catalog AS $$
DECLARE pending relay_hosted.customer_totp_logins; ctl relay_hosted.service_control; epoch bigint;
BEGIN
    SELECT s.* INTO ctl FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
        WHERE i.singleton AND i.public_origin=origin AND i.setup_state='claimed'
            AND s.restore_operation IS NULL FOR SHARE OF i,s;
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT authorization_epoch INTO STRICT epoch FROM relay_hosted.installations WHERE id=ctl.installation_id;
    PERFORM FROM relay_hosted.customer_totp_logins l JOIN relay_hosted.users u ON u.id=l.user_id
        WHERE l.verifier=token AND l.browser_instance=instance FOR NO KEY UPDATE OF u;
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT l.* INTO pending FROM relay_hosted.customer_totp_logins l
        JOIN relay_hosted.customer_totp f ON f.user_id=l.user_id AND f.factor_id=l.factor_id
        JOIN relay_hosted.users u ON u.id=l.user_id AND u.authorization_epoch=l.user_epoch
        JOIN relay_hosted.external_identities e ON e.user_id=u.id AND e.provider_id=l.provider_id
            AND e.subject_digest=l.subject_digest
        JOIN relay_hosted.configuration_revisions r ON r.id=l.scope_id AND r.provider_id=l.provider_id
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id AND q.subject_digest=l.subject_digest
            AND q.workspace_id=l.workspace_id
        WHERE l.verifier=token AND l.browser_instance=instance AND l.revision=ctl.revision
            AND l.installation_epoch=epoch AND l.scope_id=relay_hosted.customer_access_scope(ctl)
            AND l.expires_at>clock_timestamp() AND r.expires_at>clock_timestamp()
            AND u.disabled_at IS NULL AND e.revoked_at IS NULL
            AND NOT EXISTS (SELECT FROM relay_hosted.admin_assignments a WHERE a.user_id=u.id)
            AND EXISTS (SELECT FROM relay_hosted.active_owner_credentials a WHERE a.public_origin=origin);
    RETURN pending;
END $$;

CREATE FUNCTION relay_hosted.claim_customer_totp_login(origin text, token bytea, instance uuid)
RETURNS TABLE(outcome text,person uuid,factor uuid,sealed bytea)
LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE pending relay_hosted.customer_totp_logins;
BEGIN
    pending:=relay_hosted.customer_totp_login_authority(origin,token,instance);
    IF pending.verifier IS NULL THEN outcome:='expired'; RETURN NEXT; RETURN; END IF;
    IF NOT relay_hosted.take_customer_totp_budget(pending.user_id) THEN outcome:='limited'; RETURN NEXT; RETURN; END IF;
    outcome:='ready'; person:=pending.user_id; factor:=pending.factor_id;
    SELECT seed INTO STRICT sealed FROM relay_hosted.customer_totp WHERE user_id=person;
    RETURN NEXT;
END $$;

CREATE FUNCTION relay_hosted.complete_customer_totp_login(origin text, token bytea, instance uuid,
    session_tag bytea, factor uuid, accepted_step bigint, recovery bytea)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE pending relay_hosted.customer_totp_logins; stamp timestamptz; scope_end timestamptz;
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
        installation_epoch,user_epoch,created_at,last_seen_at,expires_at,browser_instance)
    VALUES(session_tag,pending.scope_id,pending.provider_id,pending.subject_digest,pending.user_id,pending.workspace_id,
        pending.installation_epoch,pending.user_epoch,stamp,stamp,least(stamp+interval '8 hours',scope_end),instance);
    RETURN true;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.take_customer_totp_budget(uuid),
    relay_hosted.customer_totp_account(text,uuid,bytea,bytea),
    relay_hosted.customer_totp_login_authority(text,bytea,uuid),
    relay_hosted.customer_totp_status(text,uuid,bytea,bytea),
    relay_hosted.prepare_customer_totp(text,uuid,bytea,bytea,uuid,bytea,bytea),
    relay_hosted.claim_customer_totp_change(text,uuid,bytea,bytea,boolean),
    relay_hosted.apply_customer_totp_change(text,uuid,bytea,bytea,uuid,boolean,bigint,bytea),
    relay_hosted.claim_customer_totp_login(text,bytea,uuid),
    relay_hosted.complete_customer_totp_login(text,bytea,uuid,bytea,uuid,bigint,bytea)
    FROM PUBLIC;
