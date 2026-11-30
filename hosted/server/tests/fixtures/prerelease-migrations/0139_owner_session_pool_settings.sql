ALTER TABLE relay_hosted.text_pool_rotation_changes ALTER COLUMN confirmed_by_passkey_id DROP NOT NULL;
ALTER TABLE relay_hosted.source_model_policy_changes ALTER COLUMN confirmed_by_passkey_id DROP NOT NULL;

DROP FUNCTION relay_hosted.change_pool_rotation(text,bytea,uuid,uuid,text,text,uuid[],bytea,bigint,bigint,boolean,boolean,bigint);
DROP FUNCTION relay_hosted.change_member_models(text,bytea,uuid,uuid,uuid,bigint,bigint,jsonb,bytea,bigint,bigint,boolean,boolean,bigint);

CREATE FUNCTION relay_hosted.change_pool_rotation(origin text,tag bytea,op uuid,scope uuid,expected text,
    strategy text,desired uuid[])
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; sc relay_hosted.service_control; prior relay_hosted.text_pool_rotation_changes;
    snapshot jsonb; ord uuid[]; stamp timestamptz;
BEGIN
    IF op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR scope IS NULL OR scope='00000000-0000-0000-0000-000000000000'
        OR expected IS NULL OR expected COLLATE "C" !~ '^[0-9a-f]{64}$'
        OR strategy IS NULL OR strategy NOT IN ('automatic','round_robin','failover') OR desired IS NULL
        OR cardinality(desired)>128 OR array_ndims(desired)>1 OR array_lower(desired,1)<>1
        OR (strategy<>'automatic' AND cardinality(desired)=0)
        THEN RETURN 'invalid'; END IF;
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT s.* INTO STRICT sc FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        WHERE h.public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-rotation-operation:'||op::text,0));
    IF ss.expires_at<=clock_timestamp() OR ss.last_seen_at<=clock_timestamp()-interval '20 minutes' THEN RETURN 'denied'; END IF;
    SELECT * INTO prior FROM relay_hosted.text_pool_rotation_changes p WHERE p.operation_id=op;
    IF FOUND THEN RETURN CASE WHEN (prior.installation_id,prior.scope_id,prior.expected_revision,prior.actor,prior.mode,prior.member_order)
        =(sc.installation_id,scope,expected,ss.user_id,strategy,desired) THEN 'applied' ELSE 'conflict' END; END IF;
    IF sc.mode<>'qualification' OR sc.qualification_scope_ref IS DISTINCT FROM scope THEN RETURN 'conflict'; END IF;

    -- Serialize policy writes with new holds.
    PERFORM pg_advisory_xact_lock(hashtextextended('text-pool-rotation:'||scope::text,0));
    IF NOT EXISTS(SELECT FROM relay_hosted.configuration_revisions q WHERE q.id=scope AND q.expires_at>clock_timestamp())
        THEN RETURN 'conflict'; END IF;
    prior:=relay_hosted.current_text_pool_rotation(scope);
    snapshot:=relay_hosted.text_pool_rotation_view(sc.installation_id,scope,prior);
    IF snapshot ? 'error' THEN RETURN snapshot->>'error'; END IF;
    IF snapshot->>'revision'<>expected THEN RETURN 'conflict'; END IF;
    SELECT ARRAY(SELECT (item->>'source_id')::uuid FROM jsonb_array_elements(snapshot->'members') item) INTO ord;
    IF ARRAY(SELECT id FROM unnest(desired) a(id) ORDER BY id)<>ARRAY(SELECT id FROM unnest(ord) a(id) ORDER BY id)
        OR array_position(desired,NULL) IS NOT NULL OR (strategy='automatic' AND desired<>ord) THEN RETURN 'invalid'; END IF;
    IF (strategy,desired)=(snapshot->>'mode',ord) THEN RETURN 'conflict'; END IF;
    stamp:=clock_timestamp();
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    INSERT INTO relay_hosted.text_pool_rotation_changes(operation_id,installation_id,scope_id,revision,expected_revision,
        mode,member_order,actor,changed_at)
        VALUES(op,sc.installation_id,scope,coalesce(prior.revision,0)+1,expected,strategy,desired,ss.user_id,stamp);
    RETURN 'applied';
END $$;

CREATE FUNCTION relay_hosted.change_member_models(origin text,tag bytea,source uuid,op uuid,scope uuid,lifecycle_rev bigint,
    expected bigint,delta jsonb)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; sc relay_hosted.service_control; v relay_hosted.source_serving;
    prior relay_hosted.source_model_policy_changes; model_id text; known text[]; stamp timestamptz;
BEGIN
    IF source IS NULL OR source='00000000-0000-0000-0000-000000000000'
        OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR scope IS NULL OR scope='00000000-0000-0000-0000-000000000000'
        OR lifecycle_rev IS NULL OR lifecycle_rev<0 OR expected IS NULL OR expected NOT BETWEEN 0 AND 9223372036854775806
        OR jsonb_typeof(delta) IS DISTINCT FROM 'object' OR delta='{}'::jsonb OR octet_length(delta::text)>57344
        THEN RETURN 'invalid'; END IF;
    IF (SELECT count(*) FROM jsonb_each(delta))>384 OR EXISTS(SELECT FROM jsonb_each(delta) d
        WHERE d.key COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$' OR jsonb_typeof(d.value)<>'boolean')
        THEN RETURN 'invalid'; END IF;

    -- The owner session holds the service row against catalog refresh.
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT s.* INTO STRICT sc FROM relay_hosted.service_control s JOIN relay_hosted.installations h ON h.id=s.installation_id
        WHERE h.public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('source-model-operation:'||op::text,0));
    IF ss.expires_at<=clock_timestamp() OR ss.last_seen_at<=clock_timestamp()-interval '20 minutes' THEN RETURN 'denied'; END IF;
    SELECT * INTO prior FROM relay_hosted.source_model_policy_changes p
        WHERE p.installation_id=sc.installation_id AND p.operation_id=op;
    IF FOUND THEN RETURN CASE WHEN (prior.source_id,prior.scope_id,prior.source_revision,prior.revision-1,prior.actor,prior.changes)
        =(source,scope,lifecycle_rev,expected,ss.user_id,delta) THEN 'applied' ELSE 'conflict' END; END IF;
    IF sc.mode<>'qualification' OR sc.qualification_scope_ref IS DISTINCT FROM scope THEN RETURN 'conflict'; END IF;

    -- Match lifecycle lock order and leave rule rows to dispatch.
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    FOR model_id IN SELECT key FROM jsonb_each(delta) ORDER BY key COLLATE "C" LOOP
        PERFORM pg_advisory_xact_lock(hashtextextended('text-publication:'||scope::text||':'||model_id,0));
    END LOOP;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||source::text,0));
    PERFORM FROM relay_hosted.connection_secret_slots cs WHERE (cs.installation_id,cs.connection_id,cs.purpose)
        =(sc.installation_id,source,'provider') AND cs.generation IS NOT NULL FOR SHARE;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    SELECT * INTO v FROM relay_hosted.source_serving l WHERE (l.installation_id,l.source_id)=(sc.installation_id,source);
    IF coalesce(v.revision,0)<>lifecycle_rev OR v.action='trash' OR expected<>coalesce(
        (SELECT max(p.revision) FROM relay_hosted.source_model_policy_changes p
            WHERE (p.installation_id,p.source_id)=(sc.installation_id,source)),0) THEN RETURN 'conflict'; END IF;
    known:=ARRAY(SELECT relay_hosted.member_source_model_ids(sc.installation_id,source,scope,
        coalesce(v.inventory_epoch,0),clock_timestamp()));
    IF EXISTS(SELECT FROM jsonb_each(delta) d
        LEFT JOIN relay_hosted.source_model_blocks b
            ON (b.installation_id,b.source_id,b.model)=(sc.installation_id,source,d.key COLLATE "C")
        WHERE (d.value='true'::jsonb)=(b.model IS NULL) OR NOT (d.key COLLATE "C"=ANY(known)))
        THEN RETURN 'conflict'; END IF;
    stamp:=clock_timestamp();
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;

    INSERT INTO relay_hosted.source_model_policy_changes(installation_id,source_id,revision,operation_id,actor,scope_id,
        source_revision,changes,changed_at)
        VALUES(sc.installation_id,source,expected+1,op,ss.user_id,scope,lifecycle_rev,delta,stamp);
    DELETE FROM relay_hosted.source_model_blocks b
        WHERE (b.installation_id,b.source_id)=(sc.installation_id,source) AND delta->b.model='true'::jsonb;
    INSERT INTO relay_hosted.source_model_blocks(installation_id,source_id,model)
        SELECT sc.installation_id,source,d.key FROM jsonb_each(delta) d WHERE d.value='false'::jsonb;
    RETURN 'applied';
END $$;

REVOKE ALL ON FUNCTION relay_hosted.change_pool_rotation(text,bytea,uuid,uuid,text,text,uuid[]),
    relay_hosted.change_member_models(text,bytea,uuid,uuid,uuid,bigint,bigint,jsonb) FROM PUBLIC;
