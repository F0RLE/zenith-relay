ALTER TABLE relay_hosted.text_pool_rotation_changes
    DROP CONSTRAINT text_pool_rotation_changes_mode_check,
    ADD CONSTRAINT text_pool_rotation_changes_mode_check CHECK (mode IN ('automatic','round_robin','failover'));

CREATE OR REPLACE FUNCTION relay_hosted.change_pool_rotation(origin text,tag bytea,op uuid,scope uuid,expected text,
    strategy text,desired uuid[],proof_credential bytea,proof_revision bigint,proof_counter bigint,proof_backup boolean,
    proof_eligible boolean,proof_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; sc relay_hosted.service_control; prior relay_hosted.text_pool_rotation_changes;
    snapshot jsonb; ord uuid[]; proof_result text; confirmed uuid; stamp timestamptz;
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
    IF proof_credential IS NOT NULL
        AND relay_hosted.lock_supply_signer(ss.user_id,proof_credential) IS DISTINCT FROM true THEN RETURN 'passkey_changed'; END IF;

    -- Serialize policy writes with holds, independently of provider and wallet locks.
    IF proof_credential IS NOT NULL THEN
        PERFORM pg_advisory_xact_lock(hashtextextended('text-pool-rotation:'||scope::text,0));
    END IF;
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
    IF proof_credential IS NULL THEN
        IF ss.expires_at<=clock_timestamp() OR ss.last_seen_at<=clock_timestamp()-interval '20 minutes'
            THEN RETURN 'denied'; END IF;
        RETURN 'fresh_required';
    END IF;
    SELECT outcome,confirmer,verified_at INTO proof_result,confirmed,stamp FROM relay_hosted.confirm_owner_payment(
        ss,proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible,proof_deadline_ms);
    IF proof_result<>'verified' THEN RETURN proof_result; END IF;
    INSERT INTO relay_hosted.text_pool_rotation_changes(operation_id,installation_id,scope_id,revision,expected_revision,
        mode,member_order,actor,confirmed_by_passkey_id,changed_at)
        VALUES(op,sc.installation_id,scope,coalesce(prior.revision,0)+1,expected,strategy,desired,ss.user_id,confirmed,stamp);
    RETURN 'applied';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.request_text_candidates(origin text,rid uuid,aid uuid,kid uuid,tag bytea)
RETURNS jsonb LANGUAGE sql VOLATILE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('scope',o.scope_id,'mode',coalesce(p.mode,'automatic'),'items',coalesce((
        SELECT jsonb_agg(jsonb_build_object('item',i.id,'source',i.source_id,'model',i.model,'endpoint',i.base_url,
            'provider_revision',i.provider_revision,'proxy_revision',i.proxy_revision,'uses_proxy',i.uses_proxy,
            'direct_ipv4',host(i.direct_ipv4),'input_bytes',o.max_input_bytes,
            'rate_revision',i.rate_revision,'cost',v.cost,'busy',a.state='busy','priority',i.priority)
            ORDER BY i.id)
        FROM (
            SELECT b.*,CASE p.mode
                WHEN 'round_robin' THEN -coalesce(array_position(p.member_order,b.source_id),129)
                WHEN 'failover' THEN
                    -(row_number() OVER (ORDER BY array_position(p.member_order,b.source_id) NULLS LAST,b.source_id))::integer
                ELSE 0 END AS priority
            FROM relay_hosted.text_offer_supply(o) b WHERE b.id=ANY(coalesce(r.supply_items,ARRAY[o.inventory_id]))
        ) i
        CROSS JOIN LATERAL (SELECT relay_hosted.text_cost_bound(r.input_bound,r.output_bound,i.input_rate,i.cached_rate,i.output_rate) cost) v
        CROSS JOIN LATERAL (SELECT relay_hosted.text_source_state(i.source_id,i.model,v.cost,clock_timestamp()) state) a
        WHERE a.state<>'blocked'
    ),'[]'::jsonb))
    FROM relay_hosted.text_requests r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
    LEFT JOIN relay_hosted.text_pool_rotation_changes p ON (p.operation_id,p.scope_id)=(r.rotation_operation_id,o.scope_id)
    JOIN relay_hosted.text_model_rules rule ON rule.id=o.inventory_id AND rule.enabled AND o.revision>=rule.first_live_revision
    JOIN relay_hosted.service_control s ON s.qualification_scope_ref=o.scope_id AND s.admission_epoch=r.authority_epoch
    JOIN relay_hosted.customer_keys k ON k.id=r.key_id
    WHERE (r.id,r.attempt_id,r.key_id,r.send_tag)=($2,$3,$4,$5) AND r.execution='reserved' AND r.claim_by>clock_timestamp()
        AND relay_hosted.qualified_key_workspace($1,k.id,k.verifier)=r.workspace_id
$$;

CREATE OR REPLACE FUNCTION relay_hosted.owner_pool_activity(origin text,tag bytea)
RETURNS jsonb LANGUAGE plpgsql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE scope uuid; policy relay_hosted.text_pool_rotation_changes;
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    SELECT s.qualification_scope_ref INTO STRICT scope
        FROM relay_hosted.service_control s JOIN relay_hosted.installations h ON h.id=s.installation_id
        WHERE h.public_origin=origin;
    policy:=relay_hosted.current_text_pool_rotation(scope);
    RETURN jsonb_build_object(
        'strategy',CASE WHEN scope IS NOT NULL THEN coalesce(policy.mode,'automatic') END,
        'member_order',CASE WHEN policy.mode IN ('round_robin','failover') THEN policy.member_order ELSE '{}'::uuid[] END,
        'items',coalesce((
            SELECT jsonb_agg(jsonb_build_object('source_id',a.source_id,'source',a.label,'model',a.model,'requests',a.requests)
                ORDER BY a.source_id,a.model)
            FROM (
                SELECT i.source_id,min(i.source_label) AS label,o.model,count(*) AS requests
                FROM relay_hosted.text_offers o JOIN relay_hosted.text_requests r ON r.offer_id=o.id
                JOIN relay_hosted.text_purchase_attempts p ON p.attempt_id=r.attempt_id
                JOIN relay_hosted.text_inventory i ON (i.id,i.scope_id)=(p.item,o.scope_id)
                WHERE o.scope_id=scope AND r.execution='dispatched' AND r.closed_at IS NULL
                    AND r.claimed_at IS NOT NULL AND r.close_by>statement_timestamp()
                GROUP BY i.source_id,o.model
            ) a
        ),'[]'::jsonb)
    );
END $$;
