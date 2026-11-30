DROP FUNCTION relay_hosted.finish_customer_login(text,uuid,text,text,bytea,bytea,bigint,bigint,bytea,uuid,boolean);

CREATE FUNCTION relay_hosted.finish_customer_login(origin text, provider uuid, iss text, client text,
    config_tag bytea, subject_tag bytea, expected bigint, deadline_ms bigint, session_tag bytea, instance uuid,
    review_only boolean, invite uuid DEFAULT NULL, rate integer DEFAULT 0, challenge_tag bytea DEFAULT NULL)
RETURNS TABLE(result text, candidate_id uuid)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ctl relay_hosted.service_control; epoch bigint; person uuid; space uuid; bound_space uuid;
    person_epoch bigint; scope uuid; scope_end timestamptz; stamp timestamptz; factor uuid;
BEGIN
    IF octet_length(config_tag) IS DISTINCT FROM 32 OR octet_length(subject_tag) IS DISTINCT FROM 32
        OR octet_length(session_tag) IS DISTINCT FROM 32 OR instance IS NULL
        OR review_only IS NULL OR deadline_ms IS NULL THEN RETURN; END IF;
    SELECT s.* INTO ctl FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
        WHERE i.singleton AND i.public_origin=origin AND i.setup_state='claimed' AND s.revision=expected
            AND s.restore_operation IS NULL FOR SHARE OF i,s;
    IF NOT FOUND OR NOT EXISTS (SELECT FROM relay_hosted.active_owner_credentials a WHERE a.public_origin=origin)
        THEN RETURN; END IF;
    scope:=CASE WHEN NOT review_only THEN relay_hosted.customer_access_scope(ctl) END;
    SELECT q.workspace_id,r.expires_at INTO bound_space,scope_end FROM relay_hosted.qualification_subjects q
        JOIN relay_hosted.configuration_revisions r ON r.id=q.scope_id
        JOIN relay_hosted.identity_providers p ON p.id=r.provider_id
        WHERE q.scope_id=scope AND q.subject_digest=subject_tag
            AND (ctl.mode='qualification' OR (q.workspace_id IS NOT NULL AND r.expires_at>clock_timestamp()))
            AND p.id=provider AND p.issuer=iss AND p.client_id=client AND p.binding=config_tag FOR UPDATE OF q;
    IF NOT FOUND THEN
        IF ctl.mode NOT IN ('setup','maintenance') THEN RETURN; END IF;
        INSERT INTO relay_hosted.identity_providers (id,issuer,client_id,binding)
            VALUES (provider,iss,client,config_tag) ON CONFLICT DO NOTHING;
        PERFORM FROM relay_hosted.identity_providers WHERE id=provider AND issuer=iss AND client_id=client
            AND binding=config_tag FOR UPDATE;
        stamp:=clock_timestamp();
        IF NOT FOUND OR stamp>=to_timestamp(deadline_ms/1000.0) THEN RETURN; END IF;
        DELETE FROM relay_hosted.identity_candidates WHERE provider_id=provider AND expires_at<=stamp;
        SELECT id INTO candidate_id FROM relay_hosted.identity_candidates WHERE provider_id=provider AND subject_digest=subject_tag;
        IF NOT FOUND THEN
            IF (SELECT count(*) FROM relay_hosted.identity_candidates WHERE provider_id=provider)>=64 THEN RETURN; END IF;
            INSERT INTO relay_hosted.identity_candidates(provider_id,subject_digest,expires_at)
                VALUES(provider,subject_tag,stamp+interval '10 minutes') RETURNING id INTO candidate_id;
        END IF;
        result:='review'; RETURN NEXT; RETURN;
    END IF;
    SELECT e.user_id INTO person FROM relay_hosted.external_identities e WHERE e.provider_id=provider AND e.subject_digest=subject_tag;
    IF NOT FOUND THEN
        stamp:=clock_timestamp();
        IF ctl.mode<>'qualification' OR bound_space IS NOT NULL OR stamp>=scope_end
            OR stamp>=to_timestamp(deadline_ms/1000.0) THEN RETURN; END IF;
        person:=gen_random_uuid();
        INSERT INTO relay_hosted.users(id) VALUES(person);
        INSERT INTO relay_hosted.workspaces(owner_user_id) VALUES(person) RETURNING id INTO space;
        INSERT INTO relay_hosted.external_identities(provider_id,subject_digest,user_id) VALUES(provider,subject_tag,person);
        PERFORM relay_hosted.attribute_customer_referral(space,invite,rate);
        person_epoch:=1;
    ELSE
        SELECT w.id,u.authorization_epoch INTO space,person_epoch FROM relay_hosted.workspaces w
            JOIN relay_hosted.users u ON u.id=w.owner_user_id
            JOIN relay_hosted.external_identities e ON e.user_id=u.id AND e.provider_id=provider
            WHERE u.id=person AND u.disabled_at IS NULL AND e.subject_digest=subject_tag AND e.revoked_at IS NULL
              AND NOT EXISTS (SELECT FROM relay_hosted.admin_assignments a WHERE a.user_id=person)
            FOR NO KEY UPDATE OF u FOR SHARE OF e;
        stamp:=clock_timestamp();
        IF NOT FOUND OR (bound_space IS NOT NULL AND bound_space<>space)
            OR stamp>=scope_end OR stamp>=to_timestamp(deadline_ms/1000.0) THEN RETURN; END IF;
    END IF;
    UPDATE relay_hosted.qualification_subjects SET workspace_id=space
        WHERE scope_id=scope AND subject_digest=subject_tag AND workspace_id IS NULL;
    SELECT i.authorization_epoch INTO STRICT epoch FROM relay_hosted.installations i WHERE i.id=ctl.installation_id;
    SELECT f.factor_id INTO factor FROM relay_hosted.customer_totp f WHERE f.user_id=person;
    IF FOUND THEN
        IF octet_length(challenge_tag) IS DISTINCT FROM 32 THEN RETURN; END IF;
        DELETE FROM relay_hosted.customer_totp_logins WHERE expires_at<=stamp;
        INSERT INTO relay_hosted.customer_totp_logins
            (verifier,user_id,factor_id,scope_id,provider_id,subject_digest,workspace_id,installation_epoch,
             user_epoch,revision,browser_instance,expires_at)
        VALUES(challenge_tag,person,factor,scope,provider,subject_tag,space,epoch,person_epoch,expected,instance,
            least(stamp+interval '3 minutes',scope_end));
        result:='totp'; RETURN NEXT; RETURN;
    END IF;
    DELETE FROM relay_hosted.customer_sessions WHERE verifier IN
        (SELECT verifier FROM relay_hosted.customer_sessions WHERE user_id=person ORDER BY created_at DESC,verifier OFFSET 7);
    INSERT INTO relay_hosted.customer_sessions(verifier,scope_id,provider_id,subject_digest,user_id,workspace_id,
        installation_epoch,user_epoch,created_at,last_seen_at,expires_at,browser_instance)
        VALUES(session_tag,scope,provider,subject_tag,person,space,epoch,person_epoch,
            stamp,stamp,least(stamp+interval '8 hours',scope_end),instance);
    result:='signed_in'; RETURN NEXT;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.finish_customer_login(text,uuid,text,text,bytea,bytea,bigint,bigint,bytea,uuid,boolean,uuid,integer,bytea)
    FROM PUBLIC;
