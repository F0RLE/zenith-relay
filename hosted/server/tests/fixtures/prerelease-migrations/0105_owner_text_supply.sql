CREATE FUNCTION relay_hosted.owner_text_supply(origin text,tag bytea,item uuid)
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE i relay_hosted.text_inventory; o relay_hosted.text_offers; p relay_hosted.text_supply_policies;
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    SELECT t.* INTO i FROM relay_hosted.text_inventory t
        JOIN relay_hosted.service_control s ON s.qualification_scope_ref=t.scope_id
        JOIN relay_hosted.installations h ON h.id=s.installation_id WHERE h.public_origin=origin AND t.id=item;
    IF NOT FOUND THEN RETURN jsonb_build_object('result','missing'); END IF;
    SELECT t.* INTO o FROM relay_hosted.text_offers t JOIN relay_hosted.text_model_rules r ON r.last_offer=t.id
        WHERE (r.scope_id,r.model)=(i.scope_id,i.model) AND r.enabled;
    p:=relay_hosted.current_text_supply_policy(i.scope_id,i.model);
    RETURN jsonb_build_object('result','ok','revision',coalesce(p.revision,0)::text,
        'primary',coalesce(p.primary_kind,'api'),'backup_sources',coalesce(p.backup_sources,ARRAY[]::uuid[]),
        'subscription_qualified',coalesce(relay_hosted.text_offer_has_subscription(o.id,statement_timestamp()),false),
        'api_sources',coalesce((
            SELECT jsonb_agg(jsonb_build_object('id',a.source_id,'label',a.source_label,
                'budgeted',relay_hosted.text_backup_budgeted(a.source_id),
                'eligible',EXISTS(SELECT FROM relay_hosted.text_offer_supply(o) x WHERE x.id=a.id),
                'below_cost',o.id IS NOT NULL AND (a.input_rate>o.input_rate OR a.cached_rate>o.cached_rate OR a.output_rate>o.output_rate))
                ORDER BY a.source_label,a.source_id)
            FROM relay_hosted.text_compatible_supply(i.scope_id,i.model,
                coalesce(o.max_input_bytes,i.max_input_bytes),coalesce(o.max_output_tokens,i.max_output_tokens),
                coalesce(o.tokens_per_byte,i.tokens_per_byte),coalesce(o.overhead_tokens,i.overhead_tokens),
                coalesce(o.close_after_s,i.close_after_s),false) a WHERE a.rate_revision IS NOT NULL
        ),'[]'));
END $$;

CREATE FUNCTION relay_hosted.change_text_supply_policy(origin text,tag bytea,item uuid,op uuid,rev bigint,
    primary_kind text,backup uuid[],proof_credential bytea,proof_revision bigint,proof_counter bigint,
    proof_backup boolean,proof_eligible boolean,proof_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; i relay_hosted.text_inventory; o relay_hosted.text_offers;
    prior relay_hosted.text_supply_policies; desired uuid[]; outcome text; confirmer uuid; stamp timestamptz;
BEGIN
    IF item IS NULL OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR rev IS NULL OR rev NOT BETWEEN 0 AND 9223372036854775806
        OR primary_kind IS NULL OR primary_kind NOT IN ('api','subscription') OR backup IS NULL
        OR cardinality(backup)>128 OR array_ndims(backup)>1 OR array_position(backup,NULL::uuid) IS NOT NULL
        OR (primary_kind='api' AND cardinality(backup)<>0) THEN RETURN 'invalid'; END IF;
    SELECT ARRAY(SELECT DISTINCT id FROM unnest(backup) a(id) ORDER BY id) INTO desired;
    IF cardinality(desired)<>cardinality(backup) THEN RETURN 'invalid'; END IF;
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT t.* INTO i FROM relay_hosted.text_inventory t
        JOIN relay_hosted.service_control s ON s.qualification_scope_ref=t.scope_id AND s.mode='qualification'
        JOIN relay_hosted.installations h ON h.id=s.installation_id WHERE h.public_origin=origin AND t.id=item;
    IF NOT FOUND THEN RETURN 'conflict'; END IF;
    IF proof_credential IS NOT NULL
        AND relay_hosted.lock_supply_signer(ss.user_id,proof_credential) IS DISTINCT FROM true
        THEN RETURN 'passkey_changed'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-supply-operation:'||op::text,0));
    SELECT t.* INTO o FROM relay_hosted.text_offers t JOIN relay_hosted.text_model_rules r ON r.last_offer=t.id
        WHERE (r.scope_id,r.model)=(i.scope_id,i.model) AND r.enabled FOR SHARE OF r;
    PERFORM pg_advisory_xact_lock(relay_hosted.text_supply_lock_key(i.scope_id,i.model));
    IF ss.expires_at<=clock_timestamp() OR ss.last_seen_at<=clock_timestamp()-interval '20 minutes'
        THEN RETURN 'denied'; END IF;
    SELECT * INTO prior FROM relay_hosted.text_supply_policies p WHERE p.operation_id=op;
    IF FOUND THEN RETURN CASE WHEN (prior.scope_id,prior.model,prior.revision,prior.actor,prior.primary_kind,prior.backup_sources)
        =(i.scope_id,i.model,rev+1,ss.user_id,primary_kind,desired) THEN 'applied' ELSE 'conflict' END; END IF;
    prior:=relay_hosted.current_text_supply_policy(i.scope_id,i.model);
    IF rev<>coalesce(prior.revision,0) THEN RETURN 'conflict'; END IF;
    -- Reducing existing consent must remain possible even after qualification
    -- expires or one of the already approved sources is no longer eligible.
    IF primary_kind='subscription'
        AND (prior.primary_kind IS DISTINCT FROM 'subscription' OR NOT (desired<@prior.backup_sources)) THEN
        IF relay_hosted.text_offer_has_subscription(o.id,clock_timestamp()) IS NOT TRUE
            THEN RETURN 'subscription_unqualified'; END IF;
        IF EXISTS(SELECT FROM unnest(desired) ids(id) WHERE NOT EXISTS(
            SELECT FROM relay_hosted.text_offer_supply(o) a WHERE a.source_id=ids.id))
            THEN RETURN 'backup_unavailable'; END IF;
    END IF;
    IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;
    SELECT k.outcome,k.confirmer,k.verified_at INTO outcome,confirmer,stamp FROM relay_hosted.confirm_owner_payment(
        ss,proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible,proof_deadline_ms) k;
    IF outcome<>'verified' THEN RETURN outcome; END IF;
    INSERT INTO relay_hosted.text_supply_policies VALUES(i.scope_id,i.model,rev+1,primary_kind,desired,op,ss.user_id,confirmer,stamp);
    RETURN 'applied';
END $$;

REVOKE ALL ON FUNCTION relay_hosted.owner_text_supply(text,bytea,uuid),
    relay_hosted.change_text_supply_policy(text,bytea,uuid,uuid,bigint,text,uuid[],bytea,bigint,bigint,boolean,boolean,bigint) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.owner_request_detail(origin text,tag bytea,target uuid)
RETURNS jsonb LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE result jsonb;
BEGIN
    IF relay_hosted.owner_usage_session(origin,tag) IS NOT TRUE THEN RETURN NULL; END IF;
    SELECT jsonb_build_object(
        'version',1,'as_of_ms',floor(extract(epoch FROM statement_timestamp())*1000)::bigint,
        'receipt',relay_hosted.usage_receipt(r),'workspace_id',r.workspace_id,'streaming',r.streaming,
        'issues',relay_hosted.owner_request_issues(r.execution,r.basis,r.closed_at IS NOT NULL,
            l.request_id IS NOT NULL,r.basis='provider_partial' AND r.charged>l.valued_micro_usd AND j.id IS NULL),
        'attempt',CASE WHEN r.claimed_at IS NOT NULL THEN jsonb_build_object(
            'id',r.attempt_id,'source_id',i.source_id,'purchase_revision',a.rate_revision::text,
            'valued_micro_usd',v.valued_micro_usd::text,'terminal',t.outcome)
            || CASE WHEN a.backup_policy_revision IS NULL THEN '{}'::jsonb ELSE jsonb_build_object(
                'backup',jsonb_build_object('policy_revision',a.backup_policy_revision::text,'observations',(
                    SELECT jsonb_agg(e.row->'observation' ORDER BY e.position)
                    FROM jsonb_array_elements(a.backup_exhaustion) WITH ORDINALITY e(row,position)
                ))) END END,
        'timeline',(SELECT jsonb_agg(jsonb_build_object('event',e.kind,
            'at_ms',floor(extract(epoch FROM e.at)*1000)::bigint) ORDER BY e.at,e.position)
            FROM (VALUES (1,'reserved',r.started_at),(2,'dispatch_permitted',r.claimed_at),
                (3,'terminal_observed',t.observed_at),(4,'terminal_applied',t.applied_at),
                (5,'hold_closed',r.closed_at),(6,'late_usage',l.observed_at),
                (7,'credit_posted',j.created_at)) e(position,kind,at) WHERE e.at IS NOT NULL),
        'diagnostics',coalesce(d.events,'[]'),
        'diagnostic_coverage',CASE WHEN d.events IS NULL THEN 'unavailable' ELSE 'partial' END
    ) INTO result FROM relay_hosted.text_requests r
    LEFT JOIN relay_hosted.text_purchase_attempts a ON a.attempt_id=r.attempt_id
    LEFT JOIN relay_hosted.text_inventory i ON i.id=a.item
    LEFT JOIN relay_hosted.text_purchase_results v ON v.attempt_id=r.attempt_id
    LEFT JOIN relay_hosted.text_terminal_evidence t ON t.request_id=r.id
    LEFT JOIN relay_hosted.text_late_usage l ON l.request_id=r.id
    LEFT JOIN relay_hosted.journal_transactions j ON j.request_id=r.id AND j.operation_kind='request_credit'
    LEFT JOIN LATERAL (
        SELECT jsonb_agg(relay_hosted.request_diagnostic_payload(d,k) ORDER BY d.sequence) AS events
        FROM relay_hosted.request_diagnostics d JOIN relay_hosted.request_diagnostic_kinds k USING(code)
        WHERE d.request_id=r.id AND d.expires_at>statement_timestamp()
    ) d ON true WHERE r.id=target;
    RETURN coalesce(result,'{"error":"not_found"}');
END $$;
