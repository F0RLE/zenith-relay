ALTER TABLE relay_hosted.owner_identity_links
    DROP CONSTRAINT owner_identity_links_provider_check,
    ADD CONSTRAINT owner_identity_links_provider_check
        CHECK (provider IN ('google','telegram','profile-google','profile-telegram','profile-email'));

CREATE TABLE relay_hosted.owner_customer_profiles (
    owner_id uuid PRIMARY KEY REFERENCES relay_hosted.admin_assignments(user_id),
    realm uuid NOT NULL REFERENCES relay_hosted.identity_providers(id),
    binding bytea NOT NULL CHECK (octet_length(binding)=32),
    subject_digest bytea NOT NULL CHECK (octet_length(subject_digest)=32),
    UNIQUE (realm,subject_digest)
);

CREATE FUNCTION relay_hosted.owner_profile_person(p_owner uuid,p_realm uuid,p_binding bytea,p_local bytea)
    RETURNS uuid LANGUAGE sql STABLE SET search_path TO 'pg_catalog' AS $$
    SELECT e.user_id
    FROM relay_hosted.external_identities e
    JOIN relay_hosted.identity_providers r ON r.id=e.provider_id
    JOIN relay_hosted.users u ON u.id=e.user_id
    WHERE e.provider_id=p_realm AND r.binding=p_binding AND e.revoked_at IS NULL AND u.disabled_at IS NULL
        AND e.subject_digest=coalesce(p_local,(SELECT l.subject_digest FROM relay_hosted.owner_customer_profiles l
            WHERE l.owner_id=p_owner AND l.realm=p_realm AND l.binding=p_binding))
        AND NOT EXISTS (SELECT FROM relay_hosted.admin_assignments a WHERE a.user_id=u.id)
$$;
REVOKE ALL ON FUNCTION relay_hosted.owner_profile_person(uuid,uuid,bytea,bytea) FROM PUBLIC;

CREATE FUNCTION relay_hosted.move_owner_profile_name(p_owner uuid,p_person uuid,p_name text)
    RETURNS void LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
BEGIN
    IF p_person IS NULL OR p_person=p_owner THEN RETURN; END IF;
    INSERT INTO relay_hosted.customer_profiles(user_id,display_name)
        SELECT p_person,coalesce(saved.name,p_name)
        FROM (SELECT (SELECT display_name FROM relay_hosted.customer_profiles WHERE user_id=p_owner) AS name) saved
        WHERE saved.name IS NOT NULL OR p_name IS NOT NULL
        ON CONFLICT (user_id) DO NOTHING;
    DELETE FROM relay_hosted.customer_profiles WHERE user_id=p_owner;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.move_owner_profile_name(uuid,uuid,text) FROM PUBLIC;

CREATE FUNCTION relay_hosted.read_owner_profile(p_origin text,p_tag bytea,p_realm uuid,p_binding bytea,p_local bytea)
    RETURNS jsonb LANGUAGE sql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
    SELECT jsonb_build_object(
        'display_name',coalesce(profile.display_name,owner_name.display_name),
        'fallback_name',email.email_name,
        'linked',ARRAY(SELECT substr(l.provider,9) FROM relay_hosted.owner_identity_links l
            WHERE l.owner_id=a.user_id AND l.binding=p_binding AND l.provider LIKE 'profile-%' ORDER BY l.provider),
        'two_factor',f.id IS NOT NULL,
        'recent_login',coalesce(relay_hosted.owner_recent_proof_until(a,f.id,statement_timestamp())>statement_timestamp(),false),
        'linking_open',ctl.runtime_enabled AND ctl.mode='qualification' AND p_binding IS NOT NULL AND p_local IS NULL
    )
    FROM relay_hosted.owner_passkey_session(p_origin,p_tag) a
    JOIN relay_hosted.installations i ON i.public_origin=p_origin
    JOIN relay_hosted.service_control ctl ON ctl.installation_id=i.id
    LEFT JOIN relay_hosted.owner_totp_factors f ON f.owner_id=a.user_id
    LEFT JOIN relay_hosted.customer_profiles owner_name ON owner_name.user_id=a.user_id
    LEFT JOIN relay_hosted.customer_profiles profile
        ON profile.user_id=relay_hosted.owner_profile_person(a.user_id,p_realm,p_binding,p_local)
    LEFT JOIN LATERAL (SELECT m.email_name FROM relay_hosted.customer_sessions m
        WHERE m.user_id=profile.user_id AND m.email_name IS NOT NULL ORDER BY m.created_at DESC LIMIT 1) email ON true
    WHERE a.verifier IS NOT NULL
$$;
REVOKE ALL ON FUNCTION relay_hosted.read_owner_profile(text,bytea,uuid,bytea,bytea) FROM PUBLIC;

CREATE FUNCTION relay_hosted.set_owner_profile_name(p_origin text,p_tag bytea,p_realm uuid,p_binding bytea,p_local bytea,p_name text)
    RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE a relay_hosted.admin_sessions; person uuid;
BEGIN
    PERFORM relay_hosted.lock_owner_authentication(p_origin);
    a:=relay_hosted.lock_owner_payment_session(p_origin,p_tag);
    IF a.verifier IS NULL OR char_length(p_name)>64 THEN RETURN false; END IF;
    person:=coalesce(relay_hosted.owner_profile_person(a.user_id,p_realm,p_binding,p_local),a.user_id);
    IF p_name IS NULL THEN
        DELETE FROM relay_hosted.customer_profiles WHERE user_id IN (person,a.user_id);
    ELSE
        INSERT INTO relay_hosted.customer_profiles(user_id,display_name) VALUES(person,p_name)
            ON CONFLICT (user_id) DO UPDATE SET display_name=excluded.display_name;
        IF person<>a.user_id THEN
            DELETE FROM relay_hosted.customer_profiles WHERE user_id=a.user_id;
        END IF;
    END IF;
    RETURN true;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.set_owner_profile_name(text,bytea,uuid,bytea,bytea,text) FROM PUBLIC;

CREATE FUNCTION relay_hosted.link_owner_profile_method(p_origin text,p_tag bytea,p_realm uuid,p_issuer text,p_client text,
    p_binding bytea,p_method text,p_proof bytea,p_revision bigint,p_deadline bigint,p_name text)
    RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE a relay_hosted.admin_sessions; factor uuid; link relay_hosted.owner_customer_profiles;
    ctl relay_hosted.service_control; canonical bytea; person uuid; space uuid; stamp timestamptz;
BEGIN
    IF p_method IS NULL OR p_method NOT IN ('google','telegram','email')
        OR octet_length(p_proof) IS DISTINCT FROM 32 THEN RETURN 'denied'; END IF;
    PERFORM relay_hosted.lock_customer_login_proof(p_realm,p_proof);
    PERFORM relay_hosted.lock_owner_authentication(p_origin);
    a:=relay_hosted.owner_passkey_session(p_origin,p_tag);
    IF a.verifier IS NULL THEN RETURN 'denied'; END IF;
    stamp:=clock_timestamp();
    SELECT f.id INTO factor FROM relay_hosted.owner_totp_factors f WHERE f.owner_id=a.user_id;
    IF relay_hosted.owner_recent_proof_until(a,factor,stamp) IS NULL
        OR relay_hosted.owner_recent_proof_until(a,factor,stamp)<=stamp THEN RETURN 'recent_login'; END IF;
    SELECT s.* INTO ctl FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
        WHERE i.public_origin=p_origin AND s.mode='qualification' AND s.runtime_enabled AND s.revision=p_revision
            AND s.restore_operation IS NULL;
    IF NOT FOUND OR p_deadline IS NULL OR stamp>=to_timestamp(p_deadline/1000.0) THEN RETURN 'denied'; END IF;

    SELECT * INTO link FROM relay_hosted.owner_customer_profiles l WHERE l.owner_id=a.user_id;
    IF FOUND AND (link.realm,link.binding) IS DISTINCT FROM (p_realm,p_binding) THEN RETURN 'conflict'; END IF;
    IF EXISTS (SELECT FROM relay_hosted.owner_identity_links l
        WHERE l.owner_id=a.user_id AND l.provider='profile-'||p_method)
        THEN RETURN 'conflict'; END IF;
    SELECT m.subject_digest INTO canonical FROM relay_hosted.customer_login_methods m
        WHERE m.realm=p_realm AND m.proof_digest=p_proof AND m.method=p_method;
    IF canonical IS NULL AND EXISTS (SELECT FROM relay_hosted.customer_login_methods m
        WHERE m.realm=p_realm AND m.proof_digest=p_proof) THEN RETURN 'conflict'; END IF;
    -- A proof registered to a different profile is never transferred or merged.
    canonical:=coalesce(canonical,link.subject_digest,p_proof);
    IF link.owner_id IS NOT NULL AND canonical<>link.subject_digest THEN RETURN 'conflict'; END IF;
    IF EXISTS (SELECT FROM relay_hosted.customer_login_methods m WHERE m.realm=p_realm
        AND m.subject_digest=canonical AND m.method=p_method AND m.proof_digest<>p_proof) THEN RETURN 'conflict'; END IF;
    IF canonical<>p_proof AND EXISTS (SELECT FROM relay_hosted.external_identities e
        WHERE e.provider_id=p_realm AND e.subject_digest=p_proof) THEN RETURN 'conflict'; END IF;
    SELECT e.user_id,w.id INTO person,space FROM relay_hosted.external_identities e
        JOIN relay_hosted.workspaces w ON w.owner_user_id=e.user_id
        JOIN relay_hosted.users u ON u.id=e.user_id
        WHERE e.provider_id=p_realm AND e.subject_digest=canonical AND e.revoked_at IS NULL AND u.disabled_at IS NULL
            AND NOT EXISTS (SELECT FROM relay_hosted.admin_assignments x WHERE x.user_id=u.id)
        FOR NO KEY UPDATE OF u FOR SHARE OF e;
    IF NOT FOUND THEN
        IF link.owner_id IS NOT NULL OR EXISTS (SELECT FROM relay_hosted.external_identities e
            WHERE e.provider_id=p_realm AND e.subject_digest=canonical) THEN RETURN 'conflict'; END IF;
    END IF;
    IF EXISTS (SELECT FROM relay_hosted.owner_customer_profiles l
        WHERE l.realm=p_realm AND l.subject_digest=canonical AND l.owner_id<>a.user_id) THEN RETURN 'conflict'; END IF;
    IF NOT relay_hosted.prepare_runtime_customer(p_origin,p_realm,p_issuer,p_client,p_binding,
        canonical,p_revision,p_deadline,false) THEN RETURN 'denied'; END IF;
    IF person IS NULL THEN
        person:=gen_random_uuid();
        INSERT INTO relay_hosted.users(id) VALUES(person);
        INSERT INTO relay_hosted.workspaces(owner_user_id) VALUES(person) RETURNING id INTO space;
        INSERT INTO relay_hosted.external_identities(provider_id,subject_digest,user_id) VALUES(p_realm,canonical,person);
    END IF;
    UPDATE relay_hosted.qualification_subjects SET workspace_id=space
        WHERE scope_id=ctl.qualification_scope_ref AND subject_digest=canonical AND workspace_id IS NULL;
    INSERT INTO relay_hosted.customer_login_methods(realm,proof_digest,subject_digest,method)
        VALUES(p_realm,p_proof,canonical,p_method) ON CONFLICT (realm,proof_digest) DO NOTHING;
    IF link.owner_id IS NULL THEN
        INSERT INTO relay_hosted.owner_customer_profiles(owner_id,realm,binding,subject_digest)
            VALUES(a.user_id,p_realm,p_binding,canonical);
    END IF;
    PERFORM relay_hosted.move_owner_profile_name(a.user_id,person,p_name);
    INSERT INTO relay_hosted.owner_identity_links(owner_id,provider,binding,subject_tag)
        VALUES(a.user_id,'profile-'||p_method,p_binding,p_proof);
    RETURN 'linked';
END $$;
REVOKE ALL ON FUNCTION relay_hosted.link_owner_profile_method(text,bytea,uuid,text,text,bytea,text,bytea,bigint,bigint,text) FROM PUBLIC;

CREATE FUNCTION relay_hosted.unlink_owner_profile_method(p_origin text,p_tag bytea,p_method text)
    RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE a relay_hosted.admin_sessions; factor uuid; stamp timestamptz; removed uuid;
BEGIN
    IF p_method IS NULL OR p_method NOT IN ('google','telegram','email') THEN RETURN 'denied'; END IF;
    PERFORM relay_hosted.lock_owner_authentication(p_origin);
    a:=relay_hosted.owner_passkey_session(p_origin,p_tag);
    IF a.verifier IS NULL THEN RETURN 'denied'; END IF;
    stamp:=clock_timestamp();
    SELECT f.id INTO factor FROM relay_hosted.owner_totp_factors f WHERE f.owner_id=a.user_id;
    IF coalesce(relay_hosted.owner_recent_proof_until(a,factor,stamp)<=stamp,true) THEN RETURN 'recent_login'; END IF;
    DELETE FROM relay_hosted.owner_identity_links l
        WHERE l.owner_id=a.user_id AND l.provider='profile-'||p_method RETURNING l.id INTO removed;
    RETURN CASE WHEN a.identity_link_id=removed THEN 'session_ended' ELSE 'unlinked' END;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.unlink_owner_profile_method(text,bytea,text) FROM PUBLIC;

CREATE FUNCTION relay_hosted.owner_profile_sign_in(p_origin text,p_realm uuid,p_binding bytea,p_method text,p_proof bytea)
    RETURNS TABLE(method text,owner_id uuid,link_id uuid,installation_epoch bigint,user_epoch bigint,login_revision bigint,deadline_ms bigint,factor_id uuid)
    LANGUAGE sql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
    SELECT cm.method,c.owner_id,c.link_id,c.installation_epoch,c.user_epoch,c.login_revision,
        coalesce(proof.deadline_ms,c.deadline_ms),coalesce(proof.factor_id,f.id)
    FROM relay_hosted.owner_identity_links l
    JOIN LATERAL relay_hosted.owner_identity_login_context(p_origin,l.provider,p_binding) c ON c.link_id=l.id
    JOIN relay_hosted.owner_customer_profiles p ON p.owner_id=c.owner_id AND p.realm=p_realm AND p.binding=p_binding
    JOIN relay_hosted.customer_login_methods cm ON (cm.realm,cm.proof_digest,cm.subject_digest)
        =(p_realm,l.subject_tag,p.subject_digest) AND l.provider='profile-'||cm.method
    JOIN relay_hosted.owner_totp_factors f ON f.owner_id=c.owner_id
    LEFT JOIN LATERAL relay_hosted.complete_owner_identity_login(p_origin,c.owner_id,c.link_id,p_binding,p_proof,
        c.installation_epoch,c.user_epoch,c.login_revision,c.deadline_ms) proof ON true
    WHERE l.provider LIKE 'profile-%'
        AND (p_method IS NULL OR cm.method=p_method) AND (p_proof IS NULL OR l.subject_tag=p_proof)
        AND (p_proof IS NULL OR proof.factor_id IS NOT NULL)
        AND relay_hosted.owner_profile_person(c.owner_id,p_realm,p_binding,NULL) IS NOT NULL
$$;
REVOKE ALL ON FUNCTION relay_hosted.owner_profile_sign_in(text,uuid,bytea,text,bytea) FROM PUBLIC;

CREATE FUNCTION relay_hosted.open_owner_customer_profile(p_origin text,p_owner bytea,p_realm uuid,p_issuer text,p_client text,
    p_binding bytea,p_session bytea,p_instance uuid,p_challenge bytea,p_current bytea,p_local bytea,p_new bytea)
    RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE a relay_hosted.admin_sessions; link relay_hosted.owner_customer_profiles; ctx record;
    current_subject bytea; subject bytea; outcome text; person uuid;
BEGIN
    IF p_local IS NOT NULL AND (p_origin COLLATE "C" !~ '^https://localhost(:[0-9]{1,5})?$'
        OR p_realm<>'c12fd47b-c0df-4028-b529-3c06a6c63e62') THEN RETURN NULL; END IF;
    PERFORM relay_hosted.lock_owner_authentication(p_origin);
    a:=relay_hosted.lock_owner_payment_session(p_origin,p_owner);
    IF a.verifier IS NULL THEN RETURN NULL; END IF;
    IF p_local IS NULL THEN
        SELECT * INTO link FROM relay_hosted.owner_customer_profiles l WHERE l.owner_id=a.user_id;
        IF FOUND AND (link.realm,link.binding) IS DISTINCT FROM (p_realm,p_binding) THEN RETURN 'not_linked'; END IF;
    END IF;
    current_subject:=(relay_hosted.key_authority(p_origin,p_realm,p_binding,p_current,false)).subject_digest;
    subject:=coalesce(p_local,link.subject_digest);
    IF current_subject IS NOT NULL THEN
        IF current_subject IS DISTINCT FROM subject THEN RETURN 'another_account'; END IF;
        PERFORM relay_hosted.move_owner_profile_name(a.user_id,
            relay_hosted.owner_profile_person(a.user_id,p_realm,p_binding,p_local),NULL);
        RETURN 'existing';
    END IF;
    subject:=coalesce(subject,p_new);
    IF octet_length(subject) IS DISTINCT FROM 32 THEN RETURN NULL; END IF;
    SELECT * INTO ctx FROM relay_hosted.customer_login_context(p_origin,p_realm,p_binding,NULL,NULL,false);
    IF NOT FOUND OR NOT EXISTS (SELECT FROM relay_hosted.service_control s JOIN relay_hosted.installations i ON i.id=s.installation_id
        WHERE i.public_origin=p_origin AND s.runtime_enabled)
        OR NOT relay_hosted.prepare_runtime_customer(p_origin,p_realm,p_issuer,p_client,p_binding,
        subject,ctx.revision,ctx.deadline_ms,false) THEN RETURN 'unavailable'; END IF;
    SELECT f.result INTO outcome FROM relay_hosted.finish_customer_login(p_origin,p_realm,p_issuer,p_client,p_binding,subject,
        ctx.revision,ctx.deadline_ms,p_session,p_instance,false,NULL,0,p_challenge) f;
    IF outcome NOT IN ('signed_in','totp') OR outcome IS NULL THEN RETURN 'unavailable'; END IF;
    IF p_local IS NULL AND link.owner_id IS NULL THEN
        INSERT INTO relay_hosted.owner_customer_profiles(owner_id,realm,binding,subject_digest)
            VALUES(a.user_id,p_realm,p_binding,subject);
    END IF;
    person:=relay_hosted.owner_profile_person(a.user_id,p_realm,p_binding,p_local);
    PERFORM relay_hosted.move_owner_profile_name(a.user_id,person,NULL);
    RETURN outcome;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.open_owner_customer_profile(text,bytea,uuid,text,text,bytea,bytea,uuid,bytea,bytea,bytea,bytea) FROM PUBLIC;
