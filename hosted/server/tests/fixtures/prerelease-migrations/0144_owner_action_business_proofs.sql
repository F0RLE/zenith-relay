ALTER TABLE relay_hosted.source_serving_changes DROP CONSTRAINT source_removal_confirmation,
    ADD COLUMN approval_id uuid REFERENCES relay_hosted.owner_action_approvals(id),
    ADD CONSTRAINT source_removal_confirmation CHECK (
        action IS DISTINCT FROM 'remove' OR num_nonnulls(confirmed_by_passkey_id,approval_id)=1);
ALTER TABLE relay_hosted.configuration_revisions
    ADD COLUMN approval_id uuid REFERENCES relay_hosted.owner_action_approvals(id);
ALTER TABLE relay_hosted.customer_access_changes ALTER COLUMN confirmed_by DROP NOT NULL;
ALTER TABLE relay_hosted.referral_owner_actions ALTER COLUMN confirmed_by DROP NOT NULL;

CREATE OR REPLACE FUNCTION relay_hosted.change_source_serving(origin text,tag bytea,source uuid,op uuid,expected bigint,act text,
    proof_credential bytea,proof_revision bigint,proof_counter bigint,proof_backup boolean,proof_eligible boolean,
    proof_deadline_ms bigint,receipt_only boolean)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; iid uuid; scope uuid; prior relay_hosted.source_serving_changes; v relay_hosted.source_serving;
    epoch bigint; model_id text; proof_result text; confirmed uuid; stamp timestamptz; approval uuid;
BEGIN
    IF source IS NULL OR source='00000000-0000-0000-0000-000000000000'
        OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR expected IS NULL OR expected NOT BETWEEN 0 AND 9223372036854775806
        OR act IS NULL OR act NOT IN ('pause','resume','park','trash','restore','remove')
        OR receipt_only IS NULL OR (act<>'remove' AND proof_credential IS NOT NULL) THEN RETURN 'invalid'; END IF;
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT h.id,s.qualification_scope_ref INTO STRICT iid,scope
    FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id WHERE h.public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('source-serving-operation:'||op::text,0));
    IF ss.expires_at<=clock_timestamp() OR ss.last_seen_at<=clock_timestamp()-interval '20 minutes' THEN RETURN 'denied'; END IF;
    SELECT * INTO prior FROM relay_hosted.source_serving_changes c WHERE c.installation_id=iid AND c.operation_id=op;
    IF FOUND THEN RETURN CASE WHEN (prior.source_id,prior.revision-1,prior.actor,
        coalesce(prior.action,CASE WHEN prior.paused THEN 'pause' ELSE 'resume' END))
        =(source,expected,ss.user_id,act) THEN 'applied' ELSE 'conflict' END; END IF;
    IF receipt_only THEN RETURN 'not_applied'; END IF;
    approval:=relay_hosted.owner_action_id(proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible);
    IF approval IS NOT NULL AND NOT EXISTS (SELECT FROM relay_hosted.owner_action_approvals a
        WHERE (a.id,a.purpose,a.operation_id)=(approval,'source_remove',op)) THEN RETURN 'expired'; END IF;
    IF proof_credential IS NOT NULL
        AND relay_hosted.lock_supply_signer(ss.user_id,proof_credential) IS DISTINCT FROM true THEN RETURN 'expired'; END IF;
    IF act='remove' AND proof_credential IS NOT NULL THEN
        PERFORM pg_advisory_xact_lock(98653249,1);
    END IF;
    FOR model_id IN SELECT DISTINCT i.model FROM relay_hosted.text_inventory i
        WHERE (i.scope_id,i.source_id)=(scope,source) ORDER BY i.model
    LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended('text-publication:'||scope::text||':'||model_id,0));
    END LOOP;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||source::text,0));
    PERFORM FROM relay_hosted.connection_secret_slots s WHERE s.installation_id=iid AND s.connection_id=source
        AND s.purpose='provider' AND s.generation IS NOT NULL FOR SHARE;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    SELECT * INTO v FROM relay_hosted.source_serving s WHERE (s.installation_id,s.source_id)=(iid,source);
    epoch:=coalesce(v.inventory_epoch,0);
    IF coalesce(v.revision,0)<>expected OR (v.action IS NOT DISTINCT FROM 'trash')<>(act IN ('restore','remove'))
        OR (act='pause' AND v.paused) OR (act='resume' AND NOT coalesce(v.paused,false))
        OR (act='park' AND NOT coalesce(relay_hosted.source_in_pool(scope,source,epoch),false)) THEN RETURN 'conflict'; END IF;
    IF act IN ('resume','remove') AND (relay_hosted.text_source_in_flight(source) OR relay_hosted.text_probe_in_flight(source))
        THEN RETURN 'draining'; END IF;
    stamp:=clock_timestamp();
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    IF act='remove' THEN
        IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;
        SELECT p.outcome,p.confirmer,p.verified_at INTO proof_result,confirmed,stamp FROM relay_hosted.confirm_owner_payment(
            ss,proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible,proof_deadline_ms) p;
        IF proof_result<>'verified' THEN RETURN proof_result; END IF;
        UPDATE relay_hosted.connection_secret_slots SET generation=NULL,manifest_digest=NULL,revision=revision+1
            WHERE (installation_id,connection_id)=(iid,source) AND generation IS NOT NULL;
        INSERT INTO relay_hosted.connection_secret_slots(installation_id,connection_id,purpose,revision)
            VALUES(iid,source,'proxy',1) ON CONFLICT DO NOTHING;
    END IF;
    INSERT INTO relay_hosted.source_serving_changes(installation_id,source_id,revision,operation_id,actor,paused,changed_at,
        confirmed_by_passkey_id,action,inventory_epoch,approval_id)
        VALUES(iid,source,expected+1,op,ss.user_id,act<>'resume',stamp,confirmed,act,
            CASE WHEN act IN ('park','trash','restore','remove') THEN expected+1 ELSE epoch END,approval);
    RETURN 'applied';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.transition_customer_scope(origin text, owner_tag bytea, op uuid,
    expected bigint, target text, reason text, candidates uuid[], provider uuid, config_tag bytea,
    proof_credential bytea, proof_revision bigint, proof_counter bigint,
    proof_backup boolean, proof_eligible boolean, proof_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ctl relay_hosted.service_control; sess relay_hosted.admin_sessions; stamp timestamptz;
    ids uuid[]; prior relay_hosted.configuration_revisions; matched bigint; active_provider uuid;
    proof_result text; confirmed uuid; approval uuid;
BEGIN
    SELECT s.* INTO ctl FROM relay_hosted.service_control s JOIN relay_hosted.installations i ON i.id=s.installation_id
        WHERE i.public_origin=origin AND i.setup_state='claimed' AND s.restore_operation IS NULL FOR UPDATE OF i,s;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    SELECT ss.* INTO sess FROM relay_hosted.admin_sessions ss
        WHERE ss.verifier=owner_tag AND (relay_hosted.owner_passkey_session(origin,owner_tag)).user_id=ss.user_id
        FOR SHARE;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    IF op IS NULL OR expected IS NULL OR expected NOT BETWEEN 1 AND 9223372036854775806
        OR target IS NULL OR reason IS NULL OR candidates IS NULL
        OR cardinality(candidates)>16 OR array_position(candidates,NULL) IS NOT NULL THEN RETURN 'invalid'; END IF;
    ids:=ARRAY(SELECT DISTINCT id FROM unnest(candidates) id ORDER BY id);
    IF cardinality(ids)<>cardinality(candidates) OR NOT (
        (target='qualification' AND reason='verify_customer_access' AND cardinality(ids)>0)
        OR (target='maintenance' AND reason='pause_customer_access' AND cardinality(ids)=0)) THEN RETURN 'invalid'; END IF;
    SELECT * INTO prior FROM relay_hosted.configuration_revisions r WHERE r.id=op;
    IF FOUND THEN
        IF prior.actor_id=sess.user_id AND prior.expected_revision=expected AND prior.reason_code=reason
            AND prior.mode=target AND prior.candidate_ids=ids
            AND (target='maintenance' OR prior.provider_id=provider) THEN RETURN 'applied'; END IF;
        RETURN 'conflict';
    END IF;
    IF expected<>ctl.revision THEN RETURN 'conflict'; END IF;
    IF target='qualification' AND ctl.mode IN ('setup','maintenance') THEN
        active_provider:=provider;
        PERFORM FROM relay_hosted.identity_providers p WHERE p.id=provider AND p.binding=config_tag FOR UPDATE;
        IF NOT FOUND THEN RETURN 'invalid'; END IF;
    ELSIF target='maintenance' AND ctl.mode='qualification' THEN
        SELECT r.provider_id INTO STRICT active_provider FROM relay_hosted.configuration_revisions r WHERE r.id=ctl.qualification_scope_ref;
    ELSE RETURN 'conflict'; END IF;
    stamp:=clock_timestamp();
    IF sess.expires_at<=stamp OR sess.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    IF target='qualification' THEN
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
        ids,stamp,CASE WHEN target='qualification' THEN stamp+interval '24 hours' ELSE stamp END,confirmed,approval);
    IF target='qualification' THEN
        INSERT INTO relay_hosted.qualification_subjects(scope_id,subject_digest)
            SELECT op,c.subject_digest FROM relay_hosted.identity_candidates c
            WHERE c.provider_id=active_provider AND c.id=ANY(ids);
        DELETE FROM relay_hosted.identity_candidates WHERE provider_id=active_provider;
    END IF;
    UPDATE relay_hosted.service_control SET mode=target,revision=revision+1,admission_epoch=admission_epoch+1,
        qualification_scope_ref=CASE WHEN target='qualification' THEN op END,changed_at=stamp WHERE installation_id=ctl.installation_id;
    RETURN 'applied';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.customer_access_scope(ctl relay_hosted.service_control)
RETURNS uuid LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT CASE (ctl).mode
        WHEN 'qualification' THEN (ctl).qualification_scope_ref
        WHEN 'maintenance' THEN (
            SELECT q.id FROM relay_hosted.configuration_revisions m
            JOIN relay_hosted.configuration_revisions q ON q.revision=m.expected_revision
                AND q.mode='qualification' AND q.provider_id=m.provider_id
            WHERE m.revision=(ctl).revision AND m.mode='maintenance'
                AND num_nonnulls(m.confirmed_by_passkey_id,m.approval_id)=1)
        END
    WHERE (ctl).restore_operation IS NULL
$$;

CREATE OR REPLACE FUNCTION relay_hosted.owner_readiness_facts(origin text,tag bytea,provider uuid,binding bytea)
RETURNS TABLE(mode text,revision bigint,observed_at_ms bigint,scope_checked_at_ms bigint,
    scope_valid_until_ms bigint,scope_binding_matches boolean,offer_published boolean,sandbox_checkout boolean)
LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT s.mode,s.revision,floor(extract(epoch FROM statement_timestamp())*1000)::bigint,
        floor(extract(epoch FROM q.created_at)*1000)::bigint,
        floor(extract(epoch FROM q.expires_at)*1000)::bigint,
        coalesce(p.id=provider AND p.binding=binding,false),
        EXISTS(SELECT FROM relay_hosted.active_text_listings l WHERE l.public_origin=i.public_origin AND l.scope_id=q.id),
        relay_hosted.local_checkout(origin) AND EXISTS(SELECT FROM relay_hosted.checkout_methods WHERE disabled_at IS NULL)
    FROM relay_hosted.owner_passkey_session(origin,tag) a
    JOIN relay_hosted.installations i ON i.public_origin=origin AND i.authorization_epoch=a.installation_epoch
    JOIN relay_hosted.service_control s ON s.installation_id=i.id
    LEFT JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
        AND q.mode='qualification' AND q.revision=s.revision AND num_nonnulls(q.confirmed_by_passkey_id,q.approval_id)=1
    LEFT JOIN relay_hosted.identity_providers p ON p.id=q.provider_id
    WHERE a.verifier IS NOT NULL AND s.restore_operation IS NULL
$$;
