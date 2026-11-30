ALTER TABLE relay_hosted.source_serving_changes ALTER COLUMN confirmed_by_passkey_id DROP NOT NULL;
ALTER TABLE relay_hosted.source_serving_changes ADD CONSTRAINT source_removal_confirmation
    CHECK (action IS DISTINCT FROM 'remove' OR confirmed_by_passkey_id IS NOT NULL);

DROP FUNCTION relay_hosted.change_source_serving(text,bytea,uuid,uuid,bigint,text,bytea,bigint,bigint,boolean,boolean,bigint);
CREATE FUNCTION relay_hosted.change_source_serving(origin text,tag bytea,source uuid,op uuid,expected bigint,act text,
    proof_credential bytea,proof_revision bigint,proof_counter bigint,proof_backup boolean,proof_eligible boolean,
    proof_deadline_ms bigint,receipt_only boolean)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; iid uuid; scope uuid; prior relay_hosted.source_serving_changes; v relay_hosted.source_serving;
    epoch bigint; model_id text; proof_result text; confirmed uuid; stamp timestamptz;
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
    IF proof_credential IS NOT NULL
        AND relay_hosted.lock_supply_signer(ss.user_id,proof_credential) IS DISTINCT FROM true THEN RETURN 'passkey_changed'; END IF;

    -- Only approved permanent removal takes the exclusive vault lock.
    IF act='remove' AND proof_credential IS NOT NULL THEN
        PERFORM pg_advisory_xact_lock(98653249,1);
    END IF;
    FOR model_id IN SELECT DISTINCT i.model FROM relay_hosted.text_inventory i
        WHERE (i.scope_id,i.source_id)=(scope,source) ORDER BY i.model
    LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended('text-publication:'||scope::text||':'||model_id,0));
    END LOOP;
    -- Dispatch may hold rule row locks while waiting here; never write them.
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
        SELECT outcome,confirmer,verified_at INTO proof_result,confirmed,stamp FROM relay_hosted.confirm_owner_payment(
            ss,proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible,proof_deadline_ms);
        IF proof_result<>'verified' THEN RETURN proof_result; END IF;
        UPDATE relay_hosted.connection_secret_slots SET generation=NULL,manifest_digest=NULL,revision=revision+1
            WHERE (installation_id,connection_id)=(iid,source) AND generation IS NOT NULL;
        -- Fence late writers even when the source had no proxy configured.
        INSERT INTO relay_hosted.connection_secret_slots(installation_id,connection_id,purpose,revision)
            VALUES(iid,source,'proxy',1) ON CONFLICT DO NOTHING;
    END IF;
    INSERT INTO relay_hosted.source_serving_changes(installation_id,source_id,revision,operation_id,actor,paused,changed_at,
        confirmed_by_passkey_id,action,inventory_epoch)
        VALUES(iid,source,expected+1,op,ss.user_id,act<>'resume',stamp,confirmed,act,
            CASE WHEN act IN ('park','trash','restore','remove') THEN expected+1 ELSE epoch END);
    RETURN 'applied';
END $$;

DROP FUNCTION relay_hosted.change_purchase_limit(text,bytea,uuid,uuid,bigint,bigint,bytea,bigint,bigint,boolean,boolean,bigint);
CREATE FUNCTION relay_hosted.change_purchase_limit(origin text,tag bytea,source uuid,op uuid,expected bigint,lim bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; prior relay_hosted.text_purchase_limit_changes; current_revision bigint; stamp timestamptz;
BEGIN
    IF source IS NULL OR source='00000000-0000-0000-0000-000000000000'
        OR op IS NULL OR op='00000000-0000-0000-0000-000000000000' OR expected IS NULL
        OR expected NOT BETWEEN 0 AND 9223372036854775806 OR lim<0 THEN RETURN 'invalid'; END IF;
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('purchase-limit-operation:'||op::text,0));
    IF ss.expires_at<=clock_timestamp() OR ss.last_seen_at<=clock_timestamp()-interval '20 minutes'
        THEN RETURN 'denied'; END IF;
    SELECT * INTO prior FROM relay_hosted.text_purchase_limit_changes WHERE operation=op;
    IF FOUND THEN RETURN CASE WHEN (prior.source_id,prior.revision-1,prior.actor,prior.limit_micro_usd)
        IS NOT DISTINCT FROM (source,expected,ss.user_id,lim) THEN 'applied' ELSE 'conflict' END; END IF;
    -- Match admission and expense posting on the physical connection.
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||source::text,0));
    PERFORM FROM relay_hosted.installations i JOIN relay_hosted.connection_secret_slots s ON s.installation_id=i.id
        WHERE i.public_origin=origin AND s.connection_id=source AND s.purpose='provider' AND s.generation IS NOT NULL
        FOR SHARE OF s;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    SELECT max(revision) INTO current_revision FROM relay_hosted.text_purchase_limit_changes WHERE source_id=source;
    IF coalesce(current_revision,0)<>expected THEN RETURN 'conflict'; END IF;
    stamp:=clock_timestamp();
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    INSERT INTO relay_hosted.text_purchase_limit_changes(source_id,revision,operation,actor,limit_micro_usd,recorded_at)
        VALUES(source,expected+1,op,ss.user_id,lim,stamp);
    RETURN 'applied';
END $$;

DROP FUNCTION relay_hosted.change_service_notice(text,bytea,uuid,uuid,integer,text,text,text,bytea,bigint,bigint,boolean,boolean,bigint);
CREATE FUNCTION relay_hosted.change_service_notice(origin text,tag bytea,nid uuid,op uuid,expected integer,
    verb text,heading text,body text)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ctl relay_hosted.service_control; ss relay_hosted.admin_sessions; stamp timestamptz;
    prior relay_hosted.service_notice_operations; note relay_hosted.service_notices; digest bytea;
    audience uuid[]; scope_until timestamptz;
BEGIN
    IF nid IS NULL OR nid='00000000-0000-0000-0000-000000000000' OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR expected IS NULL OR expected NOT BETWEEN 0 AND 2147483646 OR verb IS NULL
        OR (verb='save' AND (heading IS NULL OR body IS NULL OR char_length(heading) NOT BETWEEN 1 AND 120
            OR char_length(body) NOT BETWEEN 1 AND 4000 OR btrim(heading)='' OR btrim(body)=''))
        OR (verb<>'save' AND (verb NOT IN ('publish','discard') OR expected=0 OR heading IS NOT NULL OR body IS NOT NULL))
        THEN RETURN 'invalid'; END IF;
    IF (relay_hosted.owner_passkey_session(origin,tag)).verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT s.* INTO ctl FROM relay_hosted.service_control s JOIN relay_hosted.installations i ON i.id=s.installation_id
        WHERE i.singleton AND i.public_origin=origin AND i.setup_state='claimed'
            AND s.restore_operation IS NULL FOR UPDATE OF i,s;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;

    digest:=sha256(convert_to(jsonb_build_array(heading,body)::text,'UTF8'));
    SELECT * INTO prior FROM relay_hosted.service_notice_operations h WHERE h.operation_id=op;
    IF FOUND THEN
        RETURN CASE WHEN (prior.actor_id,prior.notice_id,prior.action,prior.expected_revision,prior.content_digest)
            =(ss.user_id,nid,verb,expected,digest) THEN 'applied' ELSE 'conflict' END;
    END IF;
    IF (SELECT count(*) FROM relay_hosted.service_notice_operations)>=2048 THEN RETURN 'capacity'; END IF;
    SELECT * INTO note FROM relay_hosted.service_notices n WHERE n.id=nid FOR UPDATE;
    stamp:=clock_timestamp();
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    IF expected=0 AND NOT FOUND THEN
        IF EXISTS(SELECT FROM relay_hosted.service_notice_operations h WHERE h.notice_id=nid) THEN RETURN 'conflict'; END IF;
        IF (SELECT count(*) FROM relay_hosted.service_notices WHERE published_at IS NULL)>=16 THEN RETURN 'capacity'; END IF;
        INSERT INTO relay_hosted.service_notices(id,revision,title,message,updated_at)
            VALUES(nid,1,heading,body,stamp);
    ELSIF NOT FOUND OR note.published_at IS NOT NULL OR note.revision<>expected THEN
        RETURN 'conflict';
    ELSIF verb='save' THEN
        UPDATE relay_hosted.service_notices SET title=heading,message=body,revision=expected+1,updated_at=stamp WHERE id=nid;
    ELSIF verb='discard' THEN
        DELETE FROM relay_hosted.service_notices WHERE id=nid;
    ELSE
        IF (SELECT count(*) FROM relay_hosted.service_notices
            WHERE expires_at>stamp AND suspension_operation IS NULL AND publication_plan_id IS NULL)>=32 THEN RETURN 'capacity'; END IF;
        IF ctl.mode<>'qualification' THEN RETURN 'no_audience'; END IF;
        SELECT expires_at INTO scope_until FROM relay_hosted.configuration_revisions WHERE id=ctl.qualification_scope_ref FOR SHARE;
        IF scope_until IS NULL OR scope_until<=stamp THEN RETURN 'no_audience'; END IF;
        SELECT array_agg(eligible.id) INTO audience FROM (
            SELECT w.id FROM relay_hosted.qualification_subjects q
            JOIN relay_hosted.configuration_revisions r ON r.id=q.scope_id
            JOIN relay_hosted.workspaces w ON w.id=q.workspace_id
            JOIN relay_hosted.users u ON u.id=w.owner_user_id
            JOIN relay_hosted.external_identities e ON e.provider_id=r.provider_id
              AND e.subject_digest=q.subject_digest AND e.user_id=u.id
            WHERE q.scope_id=ctl.qualification_scope_ref AND u.disabled_at IS NULL AND e.revoked_at IS NULL
            ORDER BY w.id FOR SHARE OF w,u,e
        ) eligible;
        IF audience IS NULL THEN RETURN 'no_audience'; END IF;
        stamp:=clock_timestamp();
        IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
        IF scope_until<=stamp THEN RETURN 'no_audience'; END IF;
        INSERT INTO relay_hosted.service_notice_inbox(notice_id,workspace_id,user_id)
            SELECT nid,w.id,w.owner_user_id FROM relay_hosted.workspaces w WHERE w.id=ANY(audience) ORDER BY w.id;
        UPDATE relay_hosted.service_notices SET revision=expected+1,updated_at=stamp,published_at=stamp,
            expires_at=stamp+interval '720 hours',scope_id=ctl.qualification_scope_ref,
            recipient_count=cardinality(audience) WHERE id=nid;
    END IF;
    INSERT INTO relay_hosted.service_notice_operations(operation_id,actor_id,notice_id,action,expected_revision,content_digest,applied_at)
        VALUES(op,ss.user_id,nid,verb,expected,digest,stamp);
    RETURN 'applied';
END $$;

REVOKE ALL ON FUNCTION relay_hosted.change_source_serving(text,bytea,uuid,uuid,bigint,text,bytea,bigint,bigint,boolean,boolean,bigint,boolean),
    relay_hosted.change_purchase_limit(text,bytea,uuid,uuid,bigint,bigint),
    relay_hosted.change_service_notice(text,bytea,uuid,uuid,integer,text,text,text)
    FROM PUBLIC;
