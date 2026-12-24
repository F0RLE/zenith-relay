-- Access at the edge does not create, replace or expire the operator's pool.
ALTER TABLE relay_hosted.service_control ADD COLUMN runtime_enabled boolean NOT NULL DEFAULT false;

ALTER TABLE relay_hosted.configuration_revisions
    ALTER COLUMN provider_id DROP NOT NULL,
    DROP CONSTRAINT configuration_revisions_check1,
    DROP CONSTRAINT configuration_revisions_check3,
    ADD CONSTRAINT configuration_revision_purpose CHECK (
        (mode='qualification' AND reason_code='verify_customer_access' AND provider_id IS NOT NULL
            AND cardinality(candidate_ids) BETWEEN 1 AND 16)
        OR (mode='maintenance' AND reason_code='pause_customer_access' AND provider_id IS NOT NULL
            AND cardinality(candidate_ids)=0)
        OR (mode='qualification' AND reason_code='initialize_runtime'
            AND cardinality(candidate_ids)=0 AND expires_at='infinity')
        OR (cardinality(candidate_ids)=0 AND (
            (mode='maintenance' AND reason_code='pause_runtime')
            OR (mode='qualification' AND reason_code='resume_runtime')))
    );
CREATE UNIQUE INDEX one_runtime_workspace ON relay_hosted.configuration_revisions ((true))
    WHERE reason_code='initialize_runtime';

CREATE FUNCTION relay_hosted.enable_runtime_workspace(p_origin text) RETURNS boolean
    LANGUAGE plpgsql STRICT
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE inst relay_hosted.installations; ctl relay_hosted.service_control;
    scope uuid:=gen_random_uuid(); stamp timestamptz:=clock_timestamp();
BEGIN
    SELECT * INTO inst FROM relay_hosted.installations WHERE public_origin=p_origin AND singleton FOR UPDATE;
    IF NOT FOUND THEN RETURN false; END IF;
    SELECT * INTO STRICT ctl FROM relay_hosted.service_control WHERE installation_id=inst.id FOR UPDATE;
    IF ctl.restore_operation IS NOT NULL THEN RETURN false; END IF;
    IF ctl.runtime_enabled AND ctl.mode<>'setup' THEN RETURN true; END IF;
    -- Do not silently convert a previously used reviewed admission scope.
    IF ctl.mode<>'setup' OR EXISTS (SELECT FROM relay_hosted.configuration_revisions) THEN RETURN false; END IF;
    IF inst.setup_state='unclaimed' THEN
        UPDATE relay_hosted.service_control SET runtime_enabled=true WHERE installation_id=inst.id;
        RETURN true;
    END IF;
    IF NOT EXISTS (SELECT FROM relay_hosted.active_owner_credentials a
        WHERE a.public_origin=p_origin AND a.user_id=inst.owner_user_id) THEN RETURN false; END IF;
    INSERT INTO relay_hosted.configuration_revisions
        (id,revision,expected_revision,mode,reason_code,actor_id,candidate_ids,created_at,expires_at)
        VALUES(scope,ctl.revision+1,ctl.revision,'qualification','initialize_runtime',inst.owner_user_id,
            '{}',stamp,'infinity');
    UPDATE relay_hosted.service_control SET runtime_enabled=true,mode='qualification',qualification_scope_ref=scope,
        revision=revision+1,admission_epoch=admission_epoch+1,changed_at=stamp WHERE installation_id=inst.id;
    RETURN true;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.enable_runtime_workspace(text) FROM PUBLIC;

CREATE FUNCTION relay_hosted.initialize_claimed_workspace() RETURNS trigger
    LANGUAGE plpgsql
    SET search_path TO 'pg_catalog'
    AS $$
BEGIN
    IF EXISTS (SELECT FROM relay_hosted.service_control s WHERE s.installation_id=NEW.id AND s.runtime_enabled)
        AND NOT relay_hosted.enable_runtime_workspace(NEW.public_origin) THEN
        RAISE EXCEPTION 'Could not initialize the operating workspace';
    END IF;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.initialize_claimed_workspace() FROM PUBLIC;
CREATE TRIGGER initialize_claimed_workspace AFTER UPDATE OF setup_state ON relay_hosted.installations
    FOR EACH ROW WHEN (OLD.setup_state='unclaimed' AND NEW.setup_state='claimed')
    EXECUTE FUNCTION relay_hosted.initialize_claimed_workspace();

CREATE OR REPLACE FUNCTION relay_hosted.complete_first_owner_login(p_origin text, p_proof bytea, p_session bytea) RETURNS boolean
    LANGUAGE plpgsql STRICT SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE h relay_hosted.first_owner_login; stamp timestamptz;
BEGIN
    SELECT * INTO h FROM relay_hosted.first_owner_login WHERE proof=p_proof AND expires_at>clock_timestamp();
    IF NOT FOUND THEN RETURN false; END IF;
    IF relay_hosted.lock_owner_authentication(p_origin) IS DISTINCT FROM h.owner_id THEN RETURN false; END IF;
    stamp:=clock_timestamp();
    DELETE FROM relay_hosted.first_owner_login WHERE proof=p_proof AND expires_at>stamp;
    IF NOT FOUND OR NOT EXISTS (
        SELECT FROM relay_hosted.active_owner_credentials c
        JOIN relay_hosted.admin_assignments a ON a.user_id=c.user_id
        JOIN relay_hosted.service_control s ON s.installation_id=h.installation_id
        WHERE c.public_origin=p_origin AND c.user_id=h.owner_id AND c.credential_id=h.credential_id
            AND c.revision=h.credential_revision AND c.installation_epoch=h.installation_epoch AND c.user_epoch=h.owner_epoch
            AND a.login_revision=h.login_revision AND s.revision=h.service_revision
            AND (s.mode='setup' OR (s.mode='qualification' AND s.runtime_enabled))
            AND NOT EXISTS (SELECT FROM relay_hosted.owner_totp_factors f WHERE f.owner_id=h.owner_id)
    ) THEN RETURN false; END IF;
    PERFORM relay_hosted.insert_owner_session(h.owner_id,h.credential_id,h.installation_epoch,h.owner_epoch,p_session,stamp);
    RETURN true;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.customer_access_scope(ctl relay_hosted.service_control) RETURNS uuid
    LANGUAGE sql STABLE STRICT
    SET search_path TO 'pg_catalog'
    AS $$
    SELECT CASE (ctl).mode
        WHEN 'qualification' THEN (ctl).qualification_scope_ref
        WHEN 'maintenance' THEN CASE WHEN (ctl).runtime_enabled THEN
            (SELECT id FROM relay_hosted.configuration_revisions WHERE reason_code='initialize_runtime')
        ELSE (
            SELECT q.id FROM relay_hosted.configuration_revisions m
            JOIN relay_hosted.configuration_revisions q ON q.revision=m.expected_revision
                AND q.mode='qualification' AND q.provider_id=m.provider_id
            WHERE m.revision=(ctl).revision AND m.mode='maintenance'
                AND num_nonnulls(m.confirmed_by_passkey_id,m.approval_id)=1)
        END
    END WHERE (ctl).restore_operation IS NULL
$$;

CREATE OR REPLACE FUNCTION relay_hosted.customer_login_context(origin text, provider uuid, config_tag bytea,
    expected_revision bigint, attempt_deadline_ms bigint, review_only boolean) RETURNS TABLE(revision bigint, deadline_ms bigint)
    LANGUAGE sql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
    SELECT s.revision,d.deadline
    FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
    LEFT JOIN relay_hosted.configuration_revisions r ON r.id=s.qualification_scope_ref
    LEFT JOIN relay_hosted.identity_providers p ON p.id=r.provider_id
    CROSS JOIN (SELECT floor(extract(epoch FROM clock_timestamp())*1000)::bigint AS now_ms) t
    CROSS JOIN LATERAL (SELECT least(t.now_ms+180000,$5,
        CASE WHEN isfinite(r.expires_at) THEN floor(extract(epoch FROM r.expires_at)*1000)::bigint END) AS deadline) d
    WHERE i.singleton AND i.public_origin=$1 AND i.setup_state='claimed' AND s.restore_operation IS NULL
        AND EXISTS (SELECT FROM relay_hosted.active_owner_credentials a WHERE a.public_origin=$1)
        AND (($4 IS NULL AND $5 IS NULL) OR (s.revision=$4 AND $5 IS NOT NULL))
        AND d.deadline>t.now_ms AND octet_length($3)=32 AND $2 IS NOT NULL
        AND CASE WHEN s.runtime_enabled THEN
            NOT $6 AND ((s.mode='qualification' AND r.reason_code='initialize_runtime'
                AND (r.provider_id IS NULL OR (p.id=$2 AND p.binding=$3))) OR s.mode='maintenance')
        ELSE s.mode IN ('setup','maintenance') OR (NOT $6 AND s.mode='qualification'
            AND r.mode='qualification' AND r.revision=s.revision AND p.id=$2 AND p.binding=$3) END
$$;

CREATE FUNCTION relay_hosted.customer_registration_open(p_origin text, p_provider uuid, p_binding bytea) RETURNS boolean
    LANGUAGE sql STABLE STRICT SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
    SELECT EXISTS (
        SELECT FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
        JOIN relay_hosted.configuration_revisions r ON r.id=s.qualification_scope_ref
        LEFT JOIN relay_hosted.identity_providers p ON p.id=r.provider_id
        WHERE i.public_origin=p_origin AND s.runtime_enabled AND s.mode='qualification' AND s.restore_operation IS NULL
            AND r.reason_code='initialize_runtime' AND octet_length(p_binding)=32
            AND (p.id IS NULL OR (p.id=p_provider AND p.binding=p_binding))
            AND EXISTS (SELECT FROM relay_hosted.active_owner_credentials a WHERE a.public_origin=p_origin))
$$;
REVOKE ALL ON FUNCTION relay_hosted.customer_registration_open(text,uuid,bytea) FROM PUBLIC;

CREATE FUNCTION relay_hosted.prepare_runtime_customer(p_origin text,p_realm uuid,p_issuer text,p_client text,
    p_binding bytea,p_subject bytea,p_revision bigint,p_deadline bigint,p_review boolean) RETURNS boolean
    LANGUAGE plpgsql STRICT
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE ctl relay_hosted.service_control; bound uuid;
BEGIN
    SELECT s.* INTO ctl FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
        WHERE i.public_origin=p_origin AND s.revision=p_revision AND s.restore_operation IS NULL FOR SHARE OF i,s;
    IF NOT FOUND THEN RETURN false; END IF;
    IF NOT ctl.runtime_enabled THEN RETURN true; END IF;
    IF p_review OR octet_length(p_binding)<>32 OR octet_length(p_subject)<>32
        OR octet_length(p_client) NOT BETWEEN 1 AND 256 OR octet_length(p_issuer) NOT BETWEEN 1 AND 2048
        OR NOT EXISTS (SELECT FROM relay_hosted.active_owner_credentials a WHERE a.public_origin=p_origin)
        OR clock_timestamp()>=to_timestamp(p_deadline/1000.0) THEN RETURN false; END IF;

    -- Maintenance permits existing sessions and proved identities to read, not to register.
    IF ctl.mode='maintenance' THEN
        RETURN EXISTS (SELECT FROM relay_hosted.qualification_subjects q
            JOIN relay_hosted.configuration_revisions r ON r.id=q.scope_id
            JOIN relay_hosted.identity_providers p ON p.id=r.provider_id
            WHERE q.scope_id=relay_hosted.customer_access_scope(ctl) AND q.subject_digest=p_subject AND q.workspace_id IS NOT NULL
                AND (p.id,p.issuer,p.client_id,p.binding)=(p_realm,p_issuer,p_client,p_binding));
    END IF;
    SELECT r.provider_id INTO bound FROM relay_hosted.configuration_revisions r
        WHERE r.id=ctl.qualification_scope_ref AND r.reason_code='initialize_runtime';
    IF NOT FOUND THEN RETURN false; END IF;
    IF bound IS NULL THEN
        SELECT r.provider_id INTO bound FROM relay_hosted.configuration_revisions r
            WHERE r.id=ctl.qualification_scope_ref FOR UPDATE;
        IF clock_timestamp()>=to_timestamp(p_deadline/1000.0) THEN RETURN false; END IF;
        IF bound IS NULL THEN
            INSERT INTO relay_hosted.identity_providers (id,issuer,client_id,binding)
                VALUES(p_realm,p_issuer,p_client,p_binding) ON CONFLICT DO NOTHING;
            IF NOT EXISTS (SELECT FROM relay_hosted.identity_providers p
                WHERE (p.id,p.issuer,p.client_id,p.binding)=(p_realm,p_issuer,p_client,p_binding)) THEN RETURN false; END IF;
            UPDATE relay_hosted.configuration_revisions SET provider_id=p_realm WHERE id=ctl.qualification_scope_ref;
            bound:=p_realm;
        END IF;
    END IF;
    IF bound<>p_realm OR NOT EXISTS (SELECT FROM relay_hosted.identity_providers p
        WHERE (p.id,p.issuer,p.client_id,p.binding)=(p_realm,p_issuer,p_client,p_binding)) THEN RETURN false; END IF;
    INSERT INTO relay_hosted.qualification_subjects (scope_id,subject_digest)
        VALUES (ctl.qualification_scope_ref,p_subject) ON CONFLICT DO NOTHING;
    RETURN true;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.prepare_runtime_customer(text,uuid,text,text,bytea,bytea,bigint,bigint,boolean) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.complete_customer_proof(p_origin text, p_realm uuid, p_issuer text, p_client text,
    p_binding bytea, p_proof bytea, p_method text, p_revision bigint, p_deadline bigint, p_session bytea, p_instance uuid,
    p_review boolean, p_invite uuid, p_rate integer, p_challenge bytea) RETURNS TABLE(result text, candidate_id uuid)
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE canonical bytea;
BEGIN
    IF octet_length(p_proof) IS DISTINCT FROM 32 OR octet_length(p_session) IS DISTINCT FROM 32 OR p_instance IS NULL
        OR p_method IS NULL OR p_method NOT IN ('oidc','google','telegram') THEN RETURN; END IF;
    PERFORM relay_hosted.lock_customer_login_proof(p_realm,p_proof);
    SELECT m.subject_digest INTO canonical FROM relay_hosted.customer_login_methods m
        WHERE m.realm=p_realm AND m.proof_digest=p_proof AND m.method=p_method;
    IF NOT coalesce(relay_hosted.prepare_runtime_customer(p_origin,p_realm,p_issuer,p_client,p_binding,
        coalesce(canonical,p_proof),p_revision,p_deadline,p_review),false) THEN RETURN; END IF;
    SELECT f.result,f.candidate_id INTO result,candidate_id
        FROM relay_hosted.finish_customer_login(p_origin,p_realm,p_issuer,p_client,p_binding,
            coalesce(canonical,p_proof),p_revision,p_deadline,p_session,p_instance,p_review,p_invite,p_rate,p_challenge) f;
    IF NOT FOUND THEN RETURN; END IF;
    IF canonical IS NULL AND result IN ('signed_in','totp') THEN
        INSERT INTO relay_hosted.customer_login_methods VALUES(p_realm,p_proof,p_proof,p_method);
    END IF;
    IF result='signed_in' THEN
        UPDATE relay_hosted.customer_sessions SET login_method=p_method WHERE verifier=p_session;
    ELSIF result='totp' THEN
        UPDATE relay_hosted.customer_totp_logins SET login_method=p_method WHERE verifier=p_challenge;
    END IF;
    RETURN NEXT;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.transition_customer_scope(origin text, owner_tag bytea, op uuid, expected bigint,
    target text, reason text, candidates uuid[], provider uuid, config_tag bytea, proof_credential bytea, proof_revision bigint,
    proof_counter bigint, proof_backup boolean, proof_eligible boolean, proof_deadline_ms bigint) RETURNS text
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE ctl relay_hosted.service_control; sess relay_hosted.admin_sessions; stamp timestamptz;
    ids uuid[]; prior relay_hosted.configuration_revisions; matched bigint; active_provider uuid;
    proof_result text; confirmed uuid; approval uuid; new_scope uuid;
BEGIN
    SELECT s.* INTO ctl FROM relay_hosted.service_control s JOIN relay_hosted.installations i ON i.id=s.installation_id
        WHERE i.public_origin=origin AND i.setup_state='claimed' AND s.restore_operation IS NULL FOR UPDATE OF i,s;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    SELECT ss.* INTO sess FROM relay_hosted.admin_sessions ss
        WHERE ss.verifier=owner_tag AND (relay_hosted.owner_passkey_session(origin,owner_tag)).user_id=ss.user_id FOR SHARE;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    IF op IS NULL OR expected IS NULL OR expected NOT BETWEEN 1 AND 9223372036854775806
        OR target IS NULL OR reason IS NULL OR candidates IS NULL
        OR cardinality(candidates)>16 OR array_position(candidates,NULL) IS NOT NULL THEN RETURN 'invalid'; END IF;
    ids:=ARRAY(SELECT DISTINCT id FROM unnest(candidates) id ORDER BY id);
    IF cardinality(ids)<>cardinality(candidates) THEN RETURN 'invalid'; END IF;
    IF ctl.runtime_enabled THEN
        IF cardinality(ids)<>0 OR NOT ((target='qualification' AND reason='resume_runtime')
            OR (target='maintenance' AND reason='pause_runtime')) THEN RETURN 'invalid'; END IF;
    ELSIF NOT ((target='qualification' AND reason='verify_customer_access' AND cardinality(ids)>0)
        OR (target='maintenance' AND reason='pause_customer_access' AND cardinality(ids)=0)) THEN RETURN 'invalid'; END IF;
    SELECT * INTO prior FROM relay_hosted.configuration_revisions r WHERE r.id=op;
    IF FOUND THEN
        IF prior.actor_id=sess.user_id AND prior.expected_revision=expected AND prior.reason_code=reason
            AND prior.mode=target AND prior.candidate_ids=ids
            AND (ctl.runtime_enabled OR target='maintenance' OR prior.provider_id=provider) THEN RETURN 'applied'; END IF;
        RETURN 'conflict';
    END IF;
    IF expected<>ctl.revision THEN RETURN 'conflict'; END IF;
    IF ctl.runtime_enabled THEN
        IF (ctl.mode,target) NOT IN (('qualification','maintenance'),('maintenance','qualification')) THEN RETURN 'conflict'; END IF;
        SELECT r.id,r.provider_id INTO STRICT new_scope,active_provider FROM relay_hosted.configuration_revisions r
            WHERE r.reason_code='initialize_runtime';
    ELSIF target='qualification' AND ctl.mode IN ('setup','maintenance') THEN
        active_provider:=provider;
        PERFORM FROM relay_hosted.identity_providers p WHERE p.id=provider AND p.binding=config_tag FOR UPDATE;
        IF NOT FOUND THEN RETURN 'invalid'; END IF;
        new_scope:=op;
    ELSIF target='maintenance' AND ctl.mode='qualification' THEN
        SELECT r.provider_id INTO STRICT active_provider FROM relay_hosted.configuration_revisions r WHERE r.id=ctl.qualification_scope_ref;
    ELSE RETURN 'conflict'; END IF;
    stamp:=clock_timestamp();
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    IF NOT ctl.runtime_enabled AND target='qualification' THEN
        SELECT count(*) INTO matched FROM relay_hosted.identity_candidates c
            WHERE c.provider_id=active_provider AND c.id=ANY(ids) AND c.expires_at>stamp;
        IF matched<>cardinality(ids) THEN RETURN 'invalid'; END IF;
    END IF;
    IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;
    approval:=relay_hosted.owner_action_id(proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible);
    IF approval IS NOT NULL AND NOT EXISTS (SELECT FROM relay_hosted.owner_action_approvals a
        WHERE (a.id,a.purpose,a.operation_id)=(approval,'service_transition',op)) THEN RETURN 'expired'; END IF;
    SELECT p.outcome,p.confirmer,p.verified_at INTO proof_result,confirmed,stamp FROM relay_hosted.confirm_owner_payment(
        sess,proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible,proof_deadline_ms) p;
    IF proof_result<>'verified' THEN RETURN proof_result; END IF;
    INSERT INTO relay_hosted.configuration_revisions VALUES(op,expected+1,expected,target,reason,sess.user_id,active_provider,
        ids,stamp,CASE WHEN reason='verify_customer_access' THEN stamp+interval '24 hours' ELSE stamp END,confirmed,approval);
    IF reason='verify_customer_access' THEN
        INSERT INTO relay_hosted.qualification_subjects(scope_id,subject_digest)
            SELECT op,c.subject_digest FROM relay_hosted.identity_candidates c
            WHERE c.provider_id=active_provider AND c.id=ANY(ids);
        DELETE FROM relay_hosted.identity_candidates WHERE provider_id=active_provider;
    END IF;
    UPDATE relay_hosted.service_control SET mode=target,revision=revision+1,admission_epoch=admission_epoch+1,
        qualification_scope_ref=CASE WHEN target='qualification' THEN new_scope END,changed_at=stamp WHERE installation_id=ctl.installation_id;
    RETURN 'applied';
END $$;

-- Eligibility still comes from the verified workspace; it is not limited to a tester list.
ALTER TABLE relay_hosted.service_notices DROP CONSTRAINT service_notices_check,
    ADD CONSTRAINT service_notice_publication CHECK (
        (published_at IS NULL AND expires_at IS NULL AND scope_id IS NULL AND recipient_count IS NULL)
        OR (published_at=updated_at AND published_at IS NOT NULL AND expires_at IS NOT NULL
            AND expires_at>published_at AND scope_id IS NOT NULL AND recipient_count IS NOT NULL AND recipient_count>=1));
ALTER TABLE relay_hosted.text_publication_plans DROP CONSTRAINT text_publication_plans_audience_check,
    ADD CONSTRAINT publication_audience_has_no_nulls CHECK (array_position(audience,NULL::uuid) IS NULL);

CREATE OR REPLACE FUNCTION relay_hosted.owner_session_window(p_origin text, p_tag bytea, p_activity boolean) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; stamp timestamptz; idle_until timestamptz;
BEGIN
    IF p_activity THEN
        stamp:=clock_timestamp();
        UPDATE relay_hosted.admin_sessions s SET last_seen_at=stamp
        WHERE s.verifier=p_tag AND s.expires_at>stamp
            AND s.last_seen_at>stamp-interval '20 minutes' AND s.last_seen_at<=stamp-interval '1 minute'
            AND (relay_hosted.owner_passkey_session(p_origin,p_tag)).verifier=s.verifier;
    END IF;
    sess:=relay_hosted.owner_passkey_session(p_origin,p_tag);
    stamp:=clock_timestamp();
    idle_until:=sess.last_seen_at+interval '20 minutes';
    IF sess.verifier IS NULL OR idle_until<=stamp OR sess.expires_at<=stamp THEN RETURN NULL; END IF;
    RETURN (SELECT jsonb_build_object(
         'service_mode',s.mode,
        'session_window',jsonb_build_object(
            'idle_remaining_ms',ceil(extract(epoch FROM idle_until-stamp)*1000)::bigint,
             'absolute_remaining_ms',ceil(extract(epoch FROM sess.expires_at-stamp)*1000)::bigint))
         || CASE WHEN s.runtime_enabled THEN '{"runtime_workspace":true}'::jsonb ELSE '{}'::jsonb END
        FROM relay_hosted.service_control s JOIN relay_hosted.installations i ON i.id=s.installation_id
        WHERE i.public_origin=p_origin);
END $$;

DROP FUNCTION relay_hosted.owner_readiness_facts(text,bytea,uuid,bytea);
CREATE FUNCTION relay_hosted.owner_readiness_facts(origin text, tag bytea, provider uuid, binding bytea)
    RETURNS TABLE(mode text, revision bigint, observed_at_ms bigint, runtime_workspace boolean,
        scope_checked_at_ms bigint, scope_valid_until_ms bigint, scope_binding_matches boolean,
        offer_published boolean, sandbox_checkout boolean)
    LANGUAGE sql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
    SELECT s.mode,s.revision,floor(extract(epoch FROM statement_timestamp())*1000)::bigint,s.runtime_enabled,
        floor(extract(epoch FROM q.created_at)*1000)::bigint,
        CASE WHEN isfinite(q.expires_at) THEN floor(extract(epoch FROM q.expires_at)*1000)::bigint END,
        coalesce(p.id=provider AND p.binding=binding,false),
        NOT s.runtime_enabled AND EXISTS(SELECT FROM relay_hosted.active_text_listings l
            WHERE l.public_origin=i.public_origin AND l.scope_id=q.id),
        NOT s.runtime_enabled AND relay_hosted.local_checkout(origin)
            AND EXISTS(SELECT FROM relay_hosted.checkout_methods WHERE disabled_at IS NULL)
    FROM relay_hosted.owner_passkey_session(origin,tag) a
    JOIN relay_hosted.installations i ON i.public_origin=origin AND i.authorization_epoch=a.installation_epoch
    JOIN relay_hosted.service_control s ON s.installation_id=i.id
    LEFT JOIN relay_hosted.configuration_revisions q ON NOT s.runtime_enabled AND q.id=s.qualification_scope_ref
        AND q.mode='qualification' AND q.revision=s.revision AND num_nonnulls(q.confirmed_by_passkey_id,q.approval_id)=1
    LEFT JOIN relay_hosted.identity_providers p ON p.id=q.provider_id
    WHERE a.verifier IS NOT NULL AND s.restore_operation IS NULL
$$;
REVOKE ALL ON FUNCTION relay_hosted.owner_readiness_facts(text,bytea,uuid,bytea) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.issue_customer_key(origin text, provider uuid, binding bytea, token bytea,
    op uuid, name text, original uuid, requested bigint, new_id uuid, new_verifier bytea) RETURNS TABLE(outcome text, summary jsonb)
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.customer_sessions; k relay_hosted.customer_keys;
    until_at timestamptz; stamp timestamptz; runtime boolean;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,true);
    IF ss.verifier IS NULL THEN outcome:='denied'; RETURN NEXT; RETURN; END IF;
    SELECT * INTO k FROM relay_hosted.customer_keys x WHERE x.workspace_id=ss.workspace_id AND x.issue_operation=op;
    IF FOUND THEN
        IF k.label=name AND k.replaces IS NOT DISTINCT FROM original AND k.requested_expiry IS NOT DISTINCT FROM requested THEN
            outcome:='existing'; summary:=relay_hosted.key_summary(k,ss.scope_id);
        ELSE outcome:='conflict'; END IF;
        RETURN NEXT; RETURN;
    END IF;
    IF NOT relay_hosted.customer_effects_open(ss.scope_id) THEN outcome:='paused'; RETURN NEXT; RETURN; END IF;
    SELECT r.expires_at,r.reason_code='initialize_runtime' INTO STRICT until_at,runtime
        FROM relay_hosted.configuration_revisions r WHERE r.id=ss.scope_id;
    IF original IS NOT NULL THEN
        SELECT * INTO k FROM relay_hosted.customer_keys x WHERE x.workspace_id=ss.workspace_id AND x.id=original;
        IF NOT FOUND THEN outcome:='missing'; RETURN NEXT; RETURN; END IF;
        IF k.revoked_at IS NOT NULL OR k.scope_id<>ss.scope_id OR k.expires_at<=clock_timestamp()
            OR (k.user_epoch,k.installation_epoch)<>(ss.user_epoch,ss.installation_epoch) THEN
            outcome:='conflict'; RETURN NEXT; RETURN;
        END IF;
        until_at:=least(until_at,k.expires_at);
    END IF;
    stamp:=clock_timestamp();
    IF runtime THEN until_at:=least(until_at,stamp+interval '365 days'); END IF;
    IF requested IS NOT NULL THEN
        IF requested<=extract(epoch FROM stamp) OR requested>extract(epoch FROM until_at) THEN
            outcome:='expiry'; RETURN NEXT; RETURN;
        END IF;
        until_at:=to_timestamp(requested);
    END IF;
    IF until_at<=stamp THEN outcome:='denied'; RETURN NEXT; RETURN; END IF;
    IF (SELECT count(*) FROM relay_hosted.customer_keys x WHERE x.workspace_id=ss.workspace_id AND x.scope_id=ss.scope_id
        AND x.user_epoch=ss.user_epoch AND (NOT runtime OR x.created_at>stamp-interval '24 hours'
            OR (x.revoked_at IS NULL AND x.expires_at>stamp)))>=32 THEN
        outcome:='limit'; RETURN NEXT; RETURN;
    END IF;
    INSERT INTO relay_hosted.customer_keys(id,workspace_id,scope_id,issue_operation,label,replaces,requested_expiry,verifier,
        user_epoch,installation_epoch,created_at,expires_at)
        VALUES(new_id,ss.workspace_id,ss.scope_id,op,name,original,requested,new_verifier,
            ss.user_epoch,ss.installation_epoch,stamp,until_at) RETURNING * INTO k;
    outcome:='issued'; summary:=relay_hosted.key_summary(k,ss.scope_id); RETURN NEXT;
END $$;

CREATE INDEX web_check_budget ON relay_hosted.web_model_checks (scope_id,approved_at);
CREATE INDEX text_check_budget ON relay_hosted.text_check_attempts (scope_id,expires_at);
CREATE INDEX text_inventory_validation ON relay_hosted.text_inventory (scope_id,valid_until);

CREATE OR REPLACE FUNCTION relay_hosted.approve_web_model_check(origin text, tag bytea, source uuid, op uuid, expected bigint, inputs jsonb)
    RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; inst relay_hosted.installations; prior relay_hosted.web_model_checks;
    stamp timestamptz; until_at timestamptz; scope uuid; profile jsonb;
BEGIN
    IF origin NOT LIKE 'https://%' OR source IS NULL OR op IS NULL OR source='00000000-0000-0000-0000-000000000000'
        OR op='00000000-0000-0000-0000-000000000000' OR expected IS NULL OR expected<0
        OR jsonb_typeof(inputs) IS DISTINCT FROM 'object' OR octet_length(inputs::text)>512
        OR NOT EXISTS(SELECT FROM jsonb_to_record(inputs)
            AS i(model text,max_input_bytes integer,max_output_tokens integer,tokens_per_byte integer,overhead_tokens integer)
            WHERE i.model ~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$' AND i.max_input_bytes BETWEEN 14 AND 4194304
            AND i.max_output_tokens BETWEEN 1 AND 1000000 AND i.tokens_per_byte BETWEEN 1 AND 16
            AND i.overhead_tokens BETWEEN 0 AND 65536 AND i.max_input_bytes::bigint*i.tokens_per_byte<=4194304)
        THEN RETURN '{"state":"invalid"}'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN '{"state":"denied"}'; END IF;
    SELECT * INTO STRICT inst FROM relay_hosted.installations WHERE public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('web-model-checks:'||inst.id::text,0));
    stamp:=clock_timestamp();
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN '{"state":"denied"}'; END IF;
    SELECT * INTO prior FROM relay_hosted.web_model_checks w WHERE w.operation_id=op;
    IF FOUND THEN
        RETURN CASE WHEN (prior.installation_id,prior.actor,prior.source_id,prior.source_revision)
            =(inst.id,sess.user_id,source,expected) AND prior.profile @> inputs
            THEN '{"state":"approved"}'::jsonb ELSE '{"state":"conflict"}'::jsonb END;
    END IF;
    SELECT q.id,q.expires_at INTO scope,until_at FROM relay_hosted.service_control s
        JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
        WHERE s.installation_id=inst.id AND s.mode='qualification';
    IF scope IS NULL OR until_at<=stamp THEN RETURN '{"state":"conflict"}'; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    SELECT inputs||jsonb_build_object('id',op,'scope',scope,'source',source,'source_label',w.label,'endpoint',w.endpoint,
        'provider_revision',k.revision,'proxy_revision',coalesce(p.revision,0),'uses_proxy',p.generation IS NOT NULL,
        'close_after_s',65,'valid_for_s',3600) INTO profile
    FROM relay_hosted.web_source_intakes w
    JOIN relay_hosted.connection_secret_slots k
        ON (k.installation_id,k.connection_id,k.purpose)=(w.installation_id,w.source_id,'provider') AND k.generation IS NOT NULL
    LEFT JOIN relay_hosted.connection_secret_slots p
        ON (p.installation_id,p.connection_id,p.purpose)=(w.installation_id,w.source_id,'proxy')
    LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(w.installation_id,w.source_id)
    WHERE (w.installation_id,w.source_id)=(inst.id,source) AND w.committed_at IS NOT NULL
        AND w.proxied=(p.generation IS NOT NULL) AND coalesce(v.revision,0)=expected AND NOT coalesce(v.paused,false);
    IF profile IS NULL THEN RETURN '{"state":"conflict"}'; END IF;
    IF EXISTS(SELECT FROM relay_hosted.current_text_inventory i
        WHERE (i.scope_id,i.source_id,i.model)=(scope,source,inputs->>'model'))
        THEN RETURN '{"state":"already_verified"}'; END IF;
    IF EXISTS(SELECT FROM relay_hosted.web_model_checks w WHERE (w.installation_id,w.scope_id,w.source_id)=(inst.id,scope,source)
        AND w.finished_at IS NULL AND coalesce(w.started_at+interval '2 minutes',w.expires_at)>clock_timestamp())
        THEN RETURN '{"state":"busy"}'; END IF;
    IF (SELECT count(*) FROM relay_hosted.web_model_checks w WHERE w.scope_id=scope
        AND (isfinite(until_at) OR w.approved_at>stamp-interval '24 hours'))>=128
        OR (SELECT count(*) FROM relay_hosted.web_model_checks w WHERE w.scope_id=scope AND w.started_at IS NULL
            AND w.expires_at>clock_timestamp())>=16 THEN RETURN '{"state":"limit"}'; END IF;
    stamp:=clock_timestamp();
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN '{"state":"denied"}'; END IF;
    IF until_at<=stamp THEN RETURN '{"state":"conflict"}'; END IF;
    INSERT INTO relay_hosted.web_model_checks(operation_id,installation_id,authorization_epoch,scope_id,source_id,
        source_revision,actor,session_tag,profile,approved_at,expires_at)
        VALUES(op,inst.id,inst.authorization_epoch,scope,source,expected,sess.user_id,tag,profile,
            stamp,least(until_at,stamp+interval '2 minutes'));
    RETURN '{"state":"approved"}';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_check_step(origin text, scope uuid, item uuid, source uuid,
    provider_rev bigint, proxy_rev bigint, proxied boolean, profile jsonb, step text) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE iid uuid; until_at timestamptz; job relay_hosted.text_check_attempts; profile_digest bytea; v relay_hosted.source_serving;
BEGIN
    IF jsonb_typeof(profile)<>'object' OR octet_length(profile::text)>8192 OR step NOT IN ('prepare','claim','release')
        OR NOT profile @> jsonb_build_object('id',item,'scope',scope,'source',source,'provider_revision',provider_rev,
            'proxy_revision',proxy_rev,'uses_proxy',proxied) THEN RETURN 'denied'; END IF;
    profile_digest:=sha256(convert_to(profile::text,'UTF8'));
    SELECT h.id,q.expires_at INTO iid,until_at FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
        WHERE h.public_origin=origin AND s.mode='qualification' AND q.id=scope FOR UPDATE OF s;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    IF iid IS NULL OR until_at<=clock_timestamp() OR NOT relay_hosted.text_source_matches(iid,source,provider_rev,proxy_rev,proxied)
        THEN RETURN 'denied'; END IF;
    SELECT * INTO v FROM relay_hosted.source_serving s WHERE (s.installation_id,s.source_id)=(iid,source);
    SELECT * INTO job FROM relay_hosted.text_check_attempts WHERE id=item FOR UPDATE;
    IF FOUND THEN
        IF job.scope_id<>scope OR job.source_id<>source OR job.digest<>profile_digest THEN RETURN 'conflict'; END IF;
        IF step='release' AND job.claimed THEN
            UPDATE relay_hosted.text_check_attempts SET expires_at=least(expires_at,clock_timestamp()) WHERE id=item;
            RETURN 'released';
        END IF;
        IF job.inventory_epoch<>coalesce(v.inventory_epoch,0) THEN RETURN 'denied'; END IF;
        IF EXISTS(SELECT FROM relay_hosted.current_text_inventory WHERE id=item) THEN RETURN 'done'; END IF;
        IF v.paused OR step='release' THEN RETURN 'denied'; END IF;
        IF job.claimed OR job.expires_at<=clock_timestamp() THEN RETURN 'unconfirmed'; END IF;
        IF step='claim' THEN
            IF NOT pg_try_advisory_xact_lock(hashtextextended('text-source:'||source::text,0)) OR relay_hosted.text_probe_in_flight(source)
                OR relay_hosted.text_source_in_flight(source) THEN RETURN 'busy'; END IF;
            UPDATE relay_hosted.text_check_attempts SET claimed=true,expires_at=clock_timestamp()+interval '2 minutes' WHERE id=item;
            RETURN 'claimed';
        END IF;
        RETURN 'prepared';
    END IF;
    IF v.paused OR step<>'prepare' OR (SELECT count(*) FROM relay_hosted.text_check_attempts a
        WHERE a.scope_id=scope AND (isfinite(until_at) OR a.expires_at>clock_timestamp()-interval '24 hours'))>=128
        THEN RETURN 'denied'; END IF;
    INSERT INTO relay_hosted.text_check_attempts(id,scope_id,source_id,digest,expires_at,inventory_epoch)
        VALUES(item,scope,source,profile_digest,least(until_at,clock_timestamp()+interval '2 minutes'),coalesce(v.inventory_epoch,0));
    RETURN 'prepared';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.record_text_check(origin text, scope uuid, item uuid, source uuid,
    provider_rev bigint, proxy_rev bigint, proxied boolean, endpoint text, model_id text, label text, input_limit integer,
    output_limit integer, multiplier integer, overhead integer, closure integer, lifetime integer, pin inet) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE iid uuid; expiry timestamptz; stamp timestamptz; prev relay_hosted.text_inventory; expected bytea; profile jsonb;
    epoch bigint; wire text;
BEGIN
    IF endpoint IS NULL OR octet_length(endpoint)>256
        OR endpoint !~ '^https?://([a-z0-9.-]+|\[[a-f0-9:]+\])(:[0-9]+)?/(v1(/messages)?|v1beta)$' THEN RETURN false; END IF;
    wire:=CASE WHEN endpoint LIKE '%/v1/messages' THEN 'messages'
               WHEN endpoint LIKE '%/v1beta' THEN 'gemini' ELSE 'responses' END;
    IF wire<>'responses' AND model_id COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$' THEN RETURN false; END IF;
    IF pin IS NULL THEN
        IF endpoint NOT LIKE 'http://%' THEN RETURN false; END IF;
    ELSIF family(pin)<>4 OR masklen(pin)<>32 OR proxied OR endpoint NOT LIKE 'https://%' THEN RETURN false;
    END IF;
    profile:=jsonb_build_object('id',item,'scope',scope,'source',source,'source_label',label,'endpoint',endpoint,
        'model',model_id,'provider_revision',provider_rev,'proxy_revision',proxy_rev,'uses_proxy',proxied,
        'max_input_bytes',input_limit,'max_output_tokens',output_limit,'tokens_per_byte',multiplier,'overhead_tokens',overhead,
        'close_after_s',closure,'valid_for_s',lifetime);
    IF pin IS NOT NULL THEN profile:=profile||jsonb_build_object('direct_ipv4',host(pin)); END IF;
    expected:=sha256(convert_to(profile::text,'UTF8'));
    SELECT h.id,q.expires_at INTO iid,expiry FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
        WHERE h.public_origin=origin AND s.mode='qualification' AND q.id=scope FOR UPDATE OF s;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    SELECT v.inventory_epoch INTO epoch FROM relay_hosted.source_serving v WHERE (v.installation_id,v.source_id)=(iid,source);
    epoch:=coalesce(epoch,0);
    stamp:=clock_timestamp();
    IF iid IS NULL OR expiry<=stamp OR lifetime NOT BETWEEN 60 AND 86400 OR NOT EXISTS(
        SELECT FROM relay_hosted.text_check_attempts j WHERE j.id=item AND j.scope_id=scope AND j.source_id=source
            AND j.digest=expected AND j.claimed AND j.expires_at>stamp AND j.inventory_epoch=epoch)
        OR NOT relay_hosted.text_source_matches(iid,source,provider_rev,proxy_rev,proxied) THEN RETURN false; END IF;
    SELECT * INTO prev FROM relay_hosted.text_inventory WHERE id=item;
    IF FOUND THEN RETURN (prev.scope_id,prev.source_id,prev.provider_revision,prev.proxy_revision,prev.uses_proxy,prev.base_url,
        prev.model,prev.source_label,prev.max_input_bytes,prev.max_output_tokens,prev.tokens_per_byte,prev.overhead_tokens,
        prev.close_after_s,prev.inventory_epoch,prev.wire_api)
        =(scope,source,provider_rev,proxy_rev,proxied,endpoint,model_id,label,input_limit,output_limit,multiplier,overhead,closure,epoch,wire)
        AND prev.direct_ipv4 IS NOT DISTINCT FROM pin AND prev.valid_until>stamp; END IF;
    IF (SELECT count(*) FROM relay_hosted.text_inventory i WHERE i.scope_id=scope
        AND (isfinite(expiry) OR i.valid_until>stamp))>=128 THEN RETURN false; END IF;
    INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,uses_proxy,base_url,
        model,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,close_after_s,checked_at,valid_until,
        direct_ipv4,inventory_epoch,wire_api)
        VALUES(item,scope,source,provider_rev,proxy_rev,proxied,endpoint,model_id,label,input_limit,output_limit,multiplier,overhead,
            closure,stamp,least(expiry,stamp+lifetime*interval '1 second'),pin,epoch,wire);
    INSERT INTO relay_hosted.text_model_rules(id,scope_id,model) VALUES(item,scope,model_id);
    RETURN true;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.image_check_step(origin text, profile jsonb, ip inet, action text,
    output_width integer, output_height integer) RETURNS text
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE iid uuid; expires timestamptz; stamp timestamptz; epoch bigint; paused boolean;
    op uuid; scope uuid; src uuid; model text; endpoint text; provider_rev bigint; proxy_rev bigint;
    proxied boolean; sale bigint; cost bigint; lifetime integer; saved relay_hosted.text_check_attempts; digest bytea; offer uuid;
    image_action text; image_preset text;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed' OR jsonb_typeof(profile) IS DISTINCT FROM 'object'
        OR octet_length(profile::text)>4096 OR action IS NULL OR action NOT IN ('claim','publish')
        OR (action='claim' AND num_nonnulls(output_width,output_height)<>0)
        OR (action='publish' AND (num_nonnulls(output_width,output_height)<>2
            OR output_width NOT BETWEEN 1 AND 2048 OR output_height NOT BETWEEN 1 AND 2048))
        THEN RETURN 'invalid'; END IF;
    op:=(profile->>'operation')::uuid; scope:=(profile->>'scope')::uuid; src:=(profile->>'source')::uuid;
    model:=profile->>'model'; endpoint:=profile->>'endpoint'; provider_rev:=(profile->>'provider_revision')::bigint;
    proxy_rev:=(profile->>'proxy_revision')::bigint; proxied:=(profile->>'uses_proxy')::boolean;
    sale:=(profile->>'price_micro_usd')::bigint; cost:=(profile->>'purchase_bound_micro_usd')::bigint;
    lifetime:=(profile->>'valid_for_s')::integer;
    image_action:=coalesce(profile->>'action','generate');
    image_preset:=coalesce(profile->>'preset','square');
    IF op IS NULL OR scope IS NULL OR src IS NULL OR model IS NULL OR endpoint IS NULL OR provider_rev IS NULL
        OR proxy_rev IS NULL OR proxied IS NULL OR sale IS NULL OR cost IS NULL OR lifetime IS NULL OR lifetime NOT BETWEEN 60 AND 86400
        OR provider_rev<1 OR proxy_rev<0 OR sale<=0 OR cost<=0 OR (ip IS NOT NULL AND (family(ip)<>4 OR masklen(ip)<>32 OR proxied))
        OR image_action NOT IN ('generate','edit') OR image_preset NOT IN ('square','landscape','portrait','square_2k')
        THEN RETURN 'invalid'; END IF;
    -- Serialize the shared text/image probe budget for this installation.
    SELECT h.id,q.expires_at INTO iid,expires FROM relay_hosted.installations h
        JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
        WHERE h.public_origin=origin AND s.mode='qualification' AND q.id=scope FOR SHARE OF h,q FOR UPDATE OF s;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    PERFORM pg_advisory_xact_lock(hashtextextended('image-publication:'||scope::text||':'||model,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||src::text,0));
    stamp:=clock_timestamp();
    IF expires<=stamp OR NOT relay_hosted.text_source_matches(iid,src,provider_rev,proxy_rev,proxied) THEN RETURN 'denied'; END IF;
    SELECT v.inventory_epoch,v.paused INTO epoch,paused FROM relay_hosted.source_serving v
        WHERE (v.installation_id,v.source_id)=(iid,src);
    epoch:=coalesce(epoch,0);
    IF coalesce(paused,false) THEN RETURN 'denied'; END IF;
    digest:=sha256(convert_to('image-check:'||jsonb_build_array(profile,host(ip))::text,'UTF8'));
    SELECT * INTO saved FROM relay_hosted.text_check_attempts j WHERE j.id=op FOR UPDATE;
    IF FOUND THEN
        IF (saved.scope_id,saved.source_id,saved.digest,saved.inventory_epoch)<>(scope,src,digest,epoch)
            THEN RETURN 'conflict'; END IF;
        IF EXISTS(SELECT FROM relay_hosted.image_generation_offers a WHERE a.offer_id=op) THEN RETURN op::text; END IF;
        IF NOT saved.claimed OR saved.expires_at<=stamp OR action<>'publish' THEN RETURN 'unconfirmed'; END IF;
        IF EXISTS(SELECT FROM relay_hosted.image_purchase_results r WHERE r.attempt_id=op AND r.actual_micro_usd>cost)
            THEN RETURN 'denied'; END IF;
        offer:=relay_hosted.publish_image_offer(op,origin,scope,src,endpoint,model,provider_rev,proxy_rev,proxied,
            ip,sale,cost,stamp,least(expires,stamp+lifetime*interval '1 second'),image_action,
            image_preset,output_width,output_height);
        IF offer IS NULL THEN RETURN 'denied'; END IF;
        UPDATE relay_hosted.text_check_attempts SET expires_at=stamp WHERE id=op;
        RETURN offer::text;
    END IF;
    IF action<>'claim' OR expires<=stamp+interval '155 seconds'
        OR (SELECT count(*) FROM relay_hosted.text_check_attempts j WHERE j.scope_id=scope
            AND (isfinite(expires) OR j.expires_at>stamp-interval '24 hours'))>=128
        THEN RETURN 'denied'; END IF;
    IF (SELECT c.limit_micro_usd FROM relay_hosted.text_purchase_limit_changes c WHERE c.source_id=src
        ORDER BY c.revision DESC LIMIT 1) IS NULL
        OR relay_hosted.text_source_state(src,model,cost,stamp)<>'ready' THEN RETURN 'capacity'; END IF;
    INSERT INTO relay_hosted.text_check_attempts(id,scope_id,source_id,digest,expires_at,claimed,inventory_epoch)
        VALUES(op,scope,src,digest,least(expires,stamp+interval '180 seconds'),true,epoch);
    PERFORM relay_hosted.reserve_image_purchase(op,iid,src,NULL,cost,stamp);
    RETURN 'claimed';
END $$;
