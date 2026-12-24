-- Desktop review verifies the owner before calling the current source lifecycle function.
CREATE OR REPLACE FUNCTION relay_hosted.apply_desktop_pool_review(origin text, tag bytea, op uuid, proof_credential bytea, proof_revision bigint, proof_counter bigint, proof_backup boolean, proof_eligible boolean, proof_deadline_ms bigint) RETURNS text
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE ss relay_hosted.admin_sessions; d relay_hosted.management_devices; r relay_hosted.desktop_pool_reviews;
    stamp timestamptz; confirmed uuid; outcome_code text; scope uuid; model_id text; deadline bigint; approval uuid;
BEGIN
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT m.* INTO d FROM relay_hosted.management_devices m JOIN relay_hosted.desktop_pool_reviews v ON v.device_id=m.id
        JOIN relay_hosted.installations h ON h.id=m.installation_id AND h.public_origin=origin
        WHERE v.operation_id=op AND m.owner_id=ss.user_id AND m.installation_epoch=ss.installation_epoch
            AND m.owner_epoch=ss.user_epoch AND m.manage_pool FOR SHARE OF m;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    SELECT * INTO r FROM relay_hosted.desktop_pool_reviews v WHERE v.operation_id=op FOR UPDATE;
    IF ss.expires_at<=clock_timestamp() OR ss.last_seen_at<=clock_timestamp()-interval '20 minutes'
        THEN RETURN 'denied'; END IF;
    IF r.operation_id IS NULL OR d.revoked_at IS NOT NULL OR d.revision<>r.device_revision
        OR d.expires_at<=clock_timestamp() THEN RETURN 'conflict'; END IF;
    IF r.applied_at IS NOT NULL THEN RETURN 'applied'; END IF;
    IF r.expires_at<=clock_timestamp() THEN RETURN 'conflict'; END IF;

    IF proof_credential IS NOT NULL THEN
        IF proof_deadline_ms IS NULL THEN RETURN 'expired'; END IF;
        IF r.plan->>'action'='exclude' THEN
            PERFORM pg_advisory_xact_lock(hashtextextended('source-serving-operation:'||op::text,0));
        END IF;
        approval:=relay_hosted.owner_action_id(proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible);
        IF approval IS NOT NULL AND NOT EXISTS (SELECT FROM relay_hosted.owner_action_approvals a
            WHERE (a.id,a.purpose,a.operation_id)=(approval,'desktop_pool',op)) THEN RETURN 'expired'; END IF;
        IF relay_hosted.lock_supply_signer(ss.user_id,proof_credential) IS DISTINCT FROM true THEN RETURN 'expired'; END IF;
        PERFORM pg_advisory_xact_lock_shared(98653249,1);
        SELECT qualification_scope_ref INTO STRICT scope FROM relay_hosted.service_control WHERE installation_id=d.installation_id;
        FOR model_id IN SELECT DISTINCT i.model FROM relay_hosted.text_inventory i
            WHERE (i.scope_id,i.source_id)=(scope,r.source_id) ORDER BY i.model
        LOOP
            PERFORM pg_advisory_xact_lock(hashtextextended('text-publication:'||scope::text||':'||model_id,0));
        END LOOP;
        IF r.plan->>'action'='include' THEN
            PERFORM FROM relay_hosted.text_model_rules m JOIN jsonb_array_elements(r.plan->'items') i ON m.id=(i->>'id')::uuid
                ORDER BY m.model,m.id FOR NO KEY UPDATE OF m;
        END IF;
        PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||r.source_id::text,0));
    END IF;
    IF r.expires_at<=clock_timestamp() OR r.plan IS DISTINCT FROM relay_hosted.desktop_pool_plan(d.installation_id,r.source_id)
        THEN RETURN 'conflict'; END IF;
    IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;
    deadline:=least(proof_deadline_ms,floor(extract(epoch FROM least(r.expires_at,d.expires_at))*1000)::bigint);
    SELECT p.outcome,p.confirmer,p.verified_at INTO outcome_code,confirmed,stamp
        FROM relay_hosted.confirm_owner_payment(ss,proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible,deadline) p;
    IF outcome_code<>'verified' THEN RETURN outcome_code; END IF;
    IF r.plan IS DISTINCT FROM relay_hosted.desktop_pool_plan(d.installation_id,r.source_id) THEN RETURN 'conflict'; END IF;
    IF r.plan->>'action'='exclude' THEN
        outcome_code:=relay_hosted.change_source_serving(origin,tag,r.source_id,op,(r.plan->>'source_revision')::bigint,
            'park',false);
        IF outcome_code<>'applied' THEN RETURN outcome_code; END IF;
    ELSE
        UPDATE relay_hosted.text_model_rules m SET admitted=true,revision=m.revision+1
            FROM jsonb_array_elements(r.plan->'items') i WHERE m.id=(i->>'id')::uuid;
    END IF;
    UPDATE relay_hosted.desktop_pool_reviews SET applied_at=stamp,confirmed_by_passkey_id=confirmed,approval_id=approval
        WHERE operation_id=op;
    RETURN 'applied';
END $$;
