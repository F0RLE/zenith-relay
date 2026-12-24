-- Provider credentials are not a management-device scope. In particular,
-- restoring an owner or rotating either epoch cannot revive an old grant.
CREATE TABLE relay_hosted.desktop_auth_policy (
    installation_id uuid PRIMARY KEY REFERENCES relay_hosted.installations(id),
    strict boolean NOT NULL
);
INSERT INTO relay_hosted.desktop_auth_policy
    SELECT id, setup_state='unclaimed' FROM relay_hosted.installations;

CREATE TABLE relay_hosted.trusted_desktops (
    id uuid PRIMARY KEY,
    installation_id uuid NOT NULL REFERENCES relay_hosted.installations(id),
    owner_id uuid NOT NULL REFERENCES relay_hosted.users(id),
    installation_epoch bigint NOT NULL,
    owner_epoch bigint NOT NULL,
    public_key bytea NOT NULL CHECK (octet_length(public_key)=32),
    verified_sign_in_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    revoked_at timestamptz
);
CREATE UNIQUE INDEX trusted_desktop_key ON relay_hosted.trusted_desktops
    (installation_id,owner_id,installation_epoch,owner_epoch,public_key) WHERE revoked_at IS NULL;

CREATE TABLE relay_hosted.desktop_auth_challenges (
    id uuid PRIMARY KEY,
    grant_id uuid NOT NULL REFERENCES relay_hosted.trusted_desktops(id),
    session_tag bytea NOT NULL CHECK (octet_length(session_tag)=32),
    challenge jsonb NOT NULL,
    expires_at timestamptz NOT NULL
);
CREATE TABLE relay_hosted.desktop_uploads (
    operation_id uuid PRIMARY KEY,
    grant_id uuid NOT NULL REFERENCES relay_hosted.trusted_desktops(id),
    session_tag bytea NOT NULL CHECK (octet_length(session_tag)=32),
    proxy boolean NOT NULL,
    verifier_digest bytea NOT NULL CHECK (octet_length(verifier_digest)=32),
    payload_mac bytea NOT NULL CHECK (octet_length(payload_mac)=32),
    expires_at timestamptz NOT NULL
);

CREATE FUNCTION relay_hosted.desktop_access(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE ss relay_hosted.admin_sessions; iid uuid; enforced boolean;
BEGIN
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN NULL; END IF;
    SELECT p.installation_id,p.strict INTO STRICT iid,enforced
        FROM relay_hosted.desktop_auth_policy p JOIN relay_hosted.installations i ON i.id=p.installation_id
        WHERE i.public_origin=origin FOR SHARE OF p;
    RETURN jsonb_build_object('installation',iid,'strict',enforced,'grants',(
        SELECT coalesce(jsonb_agg(jsonb_build_object('id',d.id,'public_key',encode(d.public_key,'hex'),
            'verified_sign_in',d.verified_sign_in_at IS NOT NULL)
            ORDER BY d.created_at),'[]'::jsonb)
        FROM relay_hosted.trusted_desktops d WHERE d.installation_id=iid AND d.owner_id=ss.user_id
        AND d.installation_epoch=ss.installation_epoch AND d.owner_epoch=ss.user_epoch AND d.revoked_at IS NULL));
END $$;

-- The share locks last through a caller's final credential commit. NULL grant
-- is a compatibility attempt, never a wildcard for an approved installation.
CREATE FUNCTION relay_hosted.desktop_authorized(origin text, tag bytea, trusted uuid) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE policy jsonb;
BEGIN
    policy:=relay_hosted.desktop_access(origin,tag);
    IF policy IS NULL THEN RETURN false; END IF;
    IF trusted IS NULL THEN RETURN NOT (policy->>'strict')::boolean; END IF;
    PERFORM 1 FROM relay_hosted.trusted_desktops d WHERE d.id=trusted AND d.revoked_at IS NULL
        AND (policy->'grants') @> jsonb_build_array(jsonb_build_object('id',trusted)) FOR SHARE;
    RETURN FOUND;
END $$;

CREATE FUNCTION relay_hosted.mark_desktop_sign_in(origin text, tag bytea, trusted uuid) RETURNS boolean
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE policy jsonb;
BEGIN
    -- Lock the policy first, as for revocation. Do not upgrade a shared lock
    -- on the grant when two successful sign-ins acknowledge the same app.
    policy:=relay_hosted.desktop_access(origin,tag);
    IF policy IS NULL OR NOT (policy->'grants') @> jsonb_build_array(jsonb_build_object('id',trusted))
        THEN RETURN false; END IF;
    UPDATE relay_hosted.trusted_desktops SET verified_sign_in_at=clock_timestamp()
        WHERE id=trusted AND revoked_at IS NULL AND verified_sign_in_at IS NULL;
    RETURN true;
END $$;

CREATE FUNCTION relay_hosted.change_desktop_trust(origin text, tag bytea, op uuid, act text, trusted uuid,
    pub bytea, credential bytea, revision bigint, counter bigint, backup boolean, eligible boolean, deadline bigint)
    RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE ss relay_hosted.admin_sessions; iid uuid; enforced boolean; result text;
BEGIN
    IF op IS NULL OR trusted IS NULL OR act IS NULL OR act NOT IN ('register','revoke','enable')
        OR (act='register')<>(pub IS NOT NULL) OR octet_length(pub)<>32 THEN RETURN 'invalid'; END IF;
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT p.installation_id,p.strict INTO STRICT iid,enforced
        FROM relay_hosted.desktop_auth_policy p JOIN relay_hosted.installations i ON i.id=p.installation_id
        WHERE i.public_origin=origin FOR UPDATE OF p;
    IF act='register' THEN
        IF EXISTS(SELECT FROM relay_hosted.trusted_desktops WHERE id=trusted)
            OR jsonb_array_length(relay_hosted.desktop_access(origin,tag)->'grants')>=16
            THEN RETURN 'conflict'; END IF;
    ELSIF NOT relay_hosted.desktop_authorized(origin,tag,trusted) OR (act='enable' AND enforced)
        THEN RETURN 'conflict';
    END IF;
    IF credential IS NULL THEN RETURN 'fresh_required'; END IF;
    SELECT outcome INTO result FROM relay_hosted.confirm_owner_operation(ss,credential,revision,counter,
        backup,eligible,deadline,'desktop_trust',op);
    IF result IS DISTINCT FROM 'verified' THEN RETURN coalesce(result,'expired'); END IF;
    IF act='register' THEN
        INSERT INTO relay_hosted.trusted_desktops(id,installation_id,owner_id,installation_epoch,owner_epoch,public_key)
            VALUES(trusted,iid,ss.user_id,ss.installation_epoch,ss.user_epoch,pub) ON CONFLICT DO NOTHING;
        IF NOT FOUND THEN RETURN 'conflict'; END IF;
    ELSIF act='revoke' THEN
        UPDATE relay_hosted.trusted_desktops SET revoked_at=clock_timestamp() WHERE id=trusted;
    ELSE
        UPDATE relay_hosted.desktop_auth_policy SET strict=true WHERE installation_id=iid;
    END IF;
    IF act<>'register' THEN
        DELETE FROM relay_hosted.desktop_auth_challenges WHERE act='enable' OR grant_id=trusted;
        -- A revoked approval must not become an unsigned compatibility
        -- upload. Keep its binding until the underlying verifier expires.
        IF act='enable' THEN DELETE FROM relay_hosted.desktop_uploads; END IF;
    END IF;
    RETURN 'applied';
END $$;

CREATE FUNCTION relay_hosted.issue_desktop_challenge(origin text, tag bytea, payload jsonb) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE trusted uuid:=(payload->>'grant')::uuid; expiry timestamptz:=to_timestamp((payload->>'expires_at_ms')::bigint/1000.0);
BEGIN
    IF trusted IS NULL OR NOT relay_hosted.desktop_authorized(origin,tag,trusted)
        OR payload->>'origin' IS DISTINCT FROM origin OR expiry<=clock_timestamp()
        OR expiry>clock_timestamp()+interval '60 seconds'
        OR (payload->>'installation')::uuid IS DISTINCT FROM
            (SELECT installation_id FROM relay_hosted.trusted_desktops WHERE id=trusted)
        THEN RETURN false; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(trusted::text,1387));
    DELETE FROM relay_hosted.desktop_auth_challenges WHERE expires_at<=clock_timestamp();
    IF (SELECT count(*) FROM relay_hosted.desktop_auth_challenges WHERE grant_id=trusted)>=16
        THEN RETURN false; END IF;
    INSERT INTO relay_hosted.desktop_auth_challenges VALUES((payload->>'id')::uuid,trusted,tag,payload,expiry);
    RETURN true;
END $$;

CREATE FUNCTION relay_hosted.take_desktop_challenge(origin text, tag bytea, ticket uuid)
    RETURNS TABLE(challenge jsonb, public_key bytea)
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE trusted uuid;
BEGIN
    SELECT c.grant_id INTO trusted FROM relay_hosted.desktop_auth_challenges c
        WHERE c.id=ticket AND c.session_tag=tag;
    IF trusted IS NULL OR NOT relay_hosted.desktop_authorized(origin,tag,trusted) THEN RETURN; END IF;
    RETURN QUERY DELETE FROM relay_hosted.desktop_auth_challenges c USING relay_hosted.trusted_desktops d
        WHERE c.id=ticket AND c.session_tag=tag AND c.grant_id=trusted AND d.id=trusted
            AND c.expires_at>clock_timestamp() RETURNING c.challenge,d.public_key;
END $$;

-- Bind the existing cookie-free worker's verifier/MAC to this exact signed
-- approval. No browser cookie or installation key is sent to the worker.
CREATE FUNCTION relay_hosted.bind_desktop_upload(origin text, tag bytea, trusted uuid, op uuid,
    is_proxy boolean, digest bytea, mac bytea) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
BEGIN
    IF trusted IS NULL OR NOT relay_hosted.desktop_authorized(origin,tag,trusted) THEN RETURN false; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended(trusted::text,1387));
    DELETE FROM relay_hosted.desktop_uploads WHERE expires_at<=clock_timestamp();
    IF (SELECT count(*) FROM relay_hosted.desktop_uploads WHERE grant_id=trusted)>=48
        THEN RETURN false; END IF;
    INSERT INTO relay_hosted.desktop_uploads VALUES(op,trusted,tag,is_proxy,digest,mac,clock_timestamp()+interval '10 minutes')
        ON CONFLICT DO NOTHING;
    RETURN FOUND;
END $$;

CREATE FUNCTION relay_hosted.desktop_upload_allowed(origin text, op uuid, is_proxy boolean) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE iid uuid; enforced boolean; tag bytea; digest bytea; mac bytea; trusted uuid;
BEGIN
    SELECT p.installation_id,p.strict INTO STRICT iid,enforced
        FROM relay_hosted.desktop_auth_policy p JOIN relay_hosted.installations i ON i.id=p.installation_id
        WHERE i.public_origin=origin FOR SHARE OF p;
    IF is_proxy THEN
        SELECT p.session_tag,p.verifier_digest,p.payload_mac INTO tag,digest,mac
            FROM relay_hosted.owner_proxy_imports p WHERE p.installation_id=iid AND p.operation_id=op;
    ELSE
        SELECT s.session_tag,s.verifier_digest,s.payload_mac INTO tag,digest,mac
            FROM relay_hosted.web_source_intakes s WHERE s.installation_id=iid AND s.operation_id=op;
    END IF;
    IF NOT EXISTS(SELECT FROM relay_hosted.desktop_uploads WHERE operation_id=op)
        THEN RETURN NOT enforced; END IF;
    SELECT u.grant_id INTO trusted FROM relay_hosted.desktop_uploads u WHERE u.operation_id=op
        AND u.proxy=is_proxy AND u.session_tag=tag AND u.verifier_digest=digest AND u.payload_mac=mac
        AND u.expires_at>clock_timestamp();
    IF trusted IS NULL THEN RETURN false; END IF;
    RETURN relay_hosted.desktop_authorized(origin,tag,trusted);
END $$;

-- A device pairing or a provider flow needing an external browser/device
-- never gains the privileges of a trusted installation.
CREATE FUNCTION relay_hosted.desktop_legacy_allowed(origin text) RETURNS boolean
    LANGUAGE sql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
    SELECT NOT p.strict FROM relay_hosted.desktop_auth_policy p
        JOIN relay_hosted.installations i ON i.id=p.installation_id
        WHERE i.public_origin=origin FOR SHARE OF p
$$;

REVOKE ALL ON FUNCTION relay_hosted.desktop_access(text,bytea),
    relay_hosted.mark_desktop_sign_in(text,bytea,uuid),
    relay_hosted.desktop_legacy_allowed(text),
    relay_hosted.desktop_authorized(text,bytea,uuid),
    relay_hosted.change_desktop_trust(text,bytea,uuid,text,uuid,bytea,bytea,bigint,bigint,boolean,boolean,bigint),
    relay_hosted.issue_desktop_challenge(text,bytea,jsonb),
    relay_hosted.take_desktop_challenge(text,bytea,uuid),
    relay_hosted.bind_desktop_upload(text,bytea,uuid,uuid,boolean,bytea,bytea),
    relay_hosted.desktop_upload_allowed(text,uuid,boolean) FROM PUBLIC;
