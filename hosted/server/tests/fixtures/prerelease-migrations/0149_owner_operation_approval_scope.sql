ALTER TABLE relay_hosted.checkout_builder_operations
    ADD COLUMN approval_id uuid REFERENCES relay_hosted.owner_action_approvals(id),
    ADD CHECK (approval_id IS NULL OR (confirmed_by_passkey_id IS NULL AND action IN ('publish','disable')));
ALTER TABLE relay_hosted.payment_refund_reviews
    ADD COLUMN approval_id uuid REFERENCES relay_hosted.owner_action_approvals(id),
    ADD CHECK (num_nonnulls(confirmed_by_passkey_id,approval_id)<=1);
ALTER TABLE relay_hosted.referral_owner_actions
    ADD COLUMN approval_id uuid REFERENCES relay_hosted.owner_action_approvals(id),
    ADD CHECK (num_nonnulls(confirmed_by,approval_id)<=1);
ALTER TABLE relay_hosted.customer_access_changes
    ADD COLUMN approval_id uuid REFERENCES relay_hosted.owner_action_approvals(id),
    ADD CHECK (num_nonnulls(confirmed_by,approval_id)<=1);
ALTER TABLE relay_hosted.diagnostic_capture_audit
    ADD COLUMN approval_id uuid REFERENCES relay_hosted.owner_action_approvals(id),
    ADD CHECK (approval_id IS NULL OR (confirmed_by_passkey_id IS NULL AND action='start'));
ALTER TABLE relay_hosted.device_changes
    ADD COLUMN approval_id uuid REFERENCES relay_hosted.owner_action_approvals(id),
    ADD CHECK (num_nonnulls(confirmed_by_passkey_id,approval_id)<=1);

CREATE FUNCTION relay_hosted.confirm_owner_operation(sess relay_hosted.admin_sessions,credential bytea,
    expected_revision bigint,counter bigint,backup boolean,eligible boolean,deadline_ms bigint,
    action_name text,operation uuid,OUT outcome text,OUT confirmer uuid,OUT verified_at timestamptz,OUT approval_id uuid)
LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    approval_id:=relay_hosted.owner_action_id(credential,expected_revision,counter,backup,eligible);
    IF approval_id IS NOT NULL AND NOT EXISTS (
        SELECT FROM relay_hosted.owner_action_approvals a
        WHERE (a.id,a.purpose,a.operation_id)=(approval_id,action_name,operation)
    ) THEN
        outcome:='expired';
        RETURN;
    END IF;
    SELECT p.outcome,p.confirmer,p.verified_at INTO outcome,confirmer,verified_at
        FROM relay_hosted.confirm_owner_payment(sess,credential,expected_revision,counter,backup,eligible,deadline_ms) p;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.confirm_owner_operation(
    relay_hosted.admin_sessions,bytea,bigint,bigint,boolean,boolean,bigint,text,uuid) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.change_checkout_builder(origin text,tag bytea,op uuid,expected bigint,
    verb text,draft_input jsonb,target uuid,proof_credential bytea,proof_revision bigint,proof_counter bigint,
    proof_backup boolean,proof_eligible boolean,proof_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE b relay_hosted.checkout_builder; prior relay_hosted.checkout_builder_operations;
    ss relay_hosted.admin_sessions; stamp timestamptz; fingerprint bytea; retired relay_hosted.checkout_methods;
    proof_result text; confirmed uuid; approval uuid;
BEGIN
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    IF op IS NULL OR op='00000000-0000-0000-0000-000000000000' OR expected IS NULL
        OR expected NOT BETWEEN 1 AND 9223372036854775806
        OR verb IS NULL OR verb NOT IN ('save','check','publish','disable')
        OR (verb='save')<>(draft_input IS NOT NULL) OR (verb='disable')<>(target IS NOT NULL)
        THEN RETURN 'invalid'; END IF;
    IF NOT relay_hosted.local_checkout(origin) THEN RETURN 'unavailable'; END IF;
    SELECT * INTO STRICT b FROM relay_hosted.checkout_builder FOR UPDATE;
    stamp:=clock_timestamp();
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    fingerprint:=sha256(convert_to(jsonb_build_array(draft_input,target)::text,'UTF8'));
    SELECT * INTO prior FROM relay_hosted.checkout_builder_operations WHERE operation_id=op;
    IF FOUND THEN
        IF (ss.user_id,expected,verb,fingerprint)=(prior.actor_id,prior.expected_revision,prior.action,prior.digest)
            THEN RETURN 'applied'; END IF;
        RETURN 'conflict';
    END IF;
    IF b.revision<>expected THEN RETURN 'conflict'; END IF;
    IF verb='publish' AND (b.checked_until IS NULL OR b.checked_until<=stamp) THEN RETURN 'check_required'; END IF;
    IF verb='disable' THEN
        SELECT * INTO retired FROM relay_hosted.checkout_methods WHERE id=target AND disabled_at IS NULL FOR NO KEY UPDATE;
        IF NOT FOUND THEN RETURN 'conflict'; END IF;
    END IF;
    IF verb IN ('publish','disable') THEN
        IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;
        SELECT p.outcome,p.confirmer,p.verified_at,p.approval_id INTO proof_result,confirmed,stamp,approval
            FROM relay_hosted.confirm_owner_operation(ss,proof_credential,proof_revision,proof_counter,
                proof_backup,proof_eligible,proof_deadline_ms,'payment_method',op) p;
        IF proof_result<>'verified' THEN RETURN proof_result; END IF;
        IF verb='publish' AND b.checked_until<=stamp THEN RETURN 'check_required'; END IF;
    END IF;

    IF verb='save' THEN
        IF NOT relay_hosted.valid_checkout_draft(draft_input) THEN RETURN 'invalid'; END IF;
        UPDATE relay_hosted.checkout_builder SET draft=draft_input,revision=revision+1,checked_until=NULL;
    ELSIF verb='check' THEN
        IF NOT relay_hosted.valid_checkout_draft(b.draft) THEN RETURN 'invalid'; END IF;
        UPDATE relay_hosted.checkout_builder SET checked_until=stamp+interval '10 minutes';
    ELSIF verb='publish' THEN
        PERFORM relay_hosted.publish_checkout(b.draft,stamp);
        UPDATE relay_hosted.checkout_builder SET revision=revision+1,checked_until=NULL;
    ELSE
        UPDATE relay_hosted.checkout_methods SET disabled_at=stamp WHERE id=target;
        UPDATE relay_hosted.checkout_builder SET revision=revision+1,checked_until=NULL,
            draft=jsonb_set(b.draft,'{methods}',coalesce((SELECT jsonb_agg(s.item ORDER BY s.n)
                FROM jsonb_array_elements(b.draft->'methods') WITH ORDINALITY s(item,n)
                WHERE (s.item->>'binding_id',(s.item->>'code') COLLATE "C")
                    <>(retired.merchant_binding_id::text,retired.method_code)),'[]'));
    END IF;
    INSERT INTO relay_hosted.checkout_builder_operations(operation_id,actor_id,expected_revision,action,digest,
        target_method,publication,applied_at,confirmed_by_passkey_id,approval_id)
        VALUES(op,ss.user_id,expected,verb,fingerprint,target,CASE WHEN verb='publish' THEN b.draft END,stamp,confirmed,approval);
    RETURN 'applied';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.review_payment_refund(origin text,tag bytea,target uuid,op uuid,expected text,verb text,
    proof_credential bytea,proof_revision bigint,proof_counter bigint,proof_backup boolean,proof_eligible boolean,
    proof_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; r relay_hosted.payment_refunds;
    i relay_hosted.payment_intents; w relay_hosted.wallets; stamp timestamptz; proof_result text; confirmed uuid; approval uuid;
BEGIN
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    IF target IS NULL OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR expected IS DISTINCT FROM 'requested' OR verb IS NULL OR verb NOT IN ('approve','decline')
        THEN RETURN 'invalid'; END IF;
    IF NOT relay_hosted.local_checkout(origin) THEN RETURN 'unavailable'; END IF;
    SELECT * INTO w FROM relay_hosted.wallets x
        WHERE x.workspace_id=(SELECT workspace_id FROM relay_hosted.payment_refunds WHERE id=target) FOR NO KEY UPDATE;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    SELECT * INTO STRICT r FROM relay_hosted.payment_refunds WHERE id=target FOR UPDATE;
    stamp:=clock_timestamp();
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN 'denied'; END IF;
    IF EXISTS (SELECT FROM relay_hosted.payment_refund_reviews x WHERE x.operation_id=op) THEN
        IF EXISTS (SELECT FROM relay_hosted.payment_refund_reviews x WHERE x.operation_id=op
            AND (x.refund_id,x.actor_id,x.action)=(target,ss.user_id,verb)) THEN RETURN 'applied'; END IF;
        RETURN 'conflict';
    END IF;
    IF r.state<>expected THEN RETURN 'conflict'; END IF;
    IF verb='approve' THEN
        SELECT * INTO STRICT i FROM relay_hosted.payment_intents WHERE id=r.payment_id;
        IF r.amount_micro_usd>relay_hosted.refundable_credit(i) THEN RETURN 'remainder'; END IF;
        IF r.amount_micro_usd>w.available_micro_usd THEN RETURN 'balance'; END IF;
    END IF;
    IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;
    SELECT p.outcome,p.confirmer,p.verified_at,p.approval_id INTO proof_result,confirmed,stamp,approval
        FROM relay_hosted.confirm_owner_operation(ss,proof_credential,proof_revision,proof_counter,
            proof_backup,proof_eligible,proof_deadline_ms,'payment_refund',op) p;
    IF proof_result<>'verified' THEN RETURN proof_result; END IF;
    INSERT INTO relay_hosted.payment_refund_reviews(refund_id,operation_id,actor_id,action,reason_code,reviewed_at,
        confirmed_by_passkey_id,approval_id)
        VALUES(target,op,ss.user_id,verb,CASE verb WHEN 'approve' THEN 'customer_requested' ELSE 'owner_declined' END,
            stamp,confirmed,approval)
        ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN 'conflict'; END IF;
    IF verb='decline' THEN
        UPDATE relay_hosted.payment_refunds SET state='declined',resolved_at=stamp WHERE id=target;
    ELSE
        UPDATE relay_hosted.wallets SET available_micro_usd=available_micro_usd-r.amount_micro_usd,
            reserved_micro_usd=reserved_micro_usd+r.amount_micro_usd,
            refund_reserved_micro_usd=refund_reserved_micro_usd+r.amount_micro_usd,revision=revision+1
            WHERE workspace_id=r.workspace_id;
        UPDATE relay_hosted.payment_refunds SET state='queued' WHERE id=target RETURNING * INTO STRICT r;
        PERFORM relay_hosted.record_refund_journal(r,'refund_hold');
    END IF;
    RETURN 'applied';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.change_owner_referrals(origin text,tag bytea,op uuid,verb text,target uuid,method_code text,
    value bigint,reference uuid,proof_credential bytea,proof_revision bigint,proof_counter bigint,proof_backup boolean,
    proof_eligible boolean,proof_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; proof_result text; confirmed uuid; stamp timestamptz; approval uuid;
    command jsonb; prior relay_hosted.referral_owner_actions; p relay_hosted.referral_payouts;
    space uuid; invoice relay_hosted.payment_intents; sponsor uuid; free numeric;
BEGIN
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    IF op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR (CASE verb
            WHEN 'method' THEN target IS NOT NULL OR coalesce(method_code NOT IN ('card','usdt'),true)
                OR value IS NULL OR value NOT BETWEEN -1 AND 49990000 OR (value>=0 AND value%10000<>0)
                OR reference IS NOT NULL
            WHEN 'destination' THEN target IS NULL OR coalesce(method_code NOT IN ('card','usdt'),true) OR value IS NOT NULL
            WHEN 'partner' THEN target IS NULL OR method_code IS NOT NULL OR value IS NULL OR value NOT IN (0,1) OR reference IS NOT NULL
            WHEN 'promo' THEN target IS NULL OR method_code IS NOT NULL OR value IS NULL
                OR (value<>0 AND value NOT BETWEEN 700 AND 1000) OR reference IS NOT NULL
            WHEN 'risk' THEN target IS NULL OR method_code IS NOT NULL OR value IS NULL OR value NOT IN (0,1) OR reference IS NOT NULL
            WHEN 'start' THEN target IS NULL OR method_code IS NOT NULL OR value IS NOT NULL OR reference IS NOT NULL
            WHEN 'paid' THEN target IS NULL OR method_code IS NOT NULL OR value IS NOT NULL OR reference IS NULL
            WHEN 'decline' THEN target IS NULL OR method_code IS NOT NULL OR value IS NOT NULL OR reference IS NOT NULL
            WHEN 'failed' THEN target IS NULL OR method_code IS NOT NULL OR value IS NOT NULL OR reference IS NOT NULL
            ELSE true END)
        OR reference='00000000-0000-0000-0000-000000000000' THEN RETURN 'invalid'; END IF;
    command:=jsonb_build_array(verb,target,method_code,value,reference);
    SELECT * INTO prior FROM relay_hosted.referral_owner_actions WHERE operation_id=op;
    IF FOUND THEN
        RETURN CASE WHEN prior.actor=ss.user_id AND prior.command=command THEN 'applied' ELSE 'conflict' END;
    END IF;

    IF verb IN ('start','paid','decline','failed') THEN
        SELECT workspace_id INTO space FROM relay_hosted.referral_payouts WHERE id=target;
        IF NOT FOUND THEN RETURN 'missing'; END IF;
        PERFORM relay_hosted.lock_referral_account(space);
        SELECT * INTO STRICT p FROM relay_hosted.referral_payouts WHERE id=target FOR UPDATE;
        IF (verb IN ('start','decline') AND p.state<>'requested')
            OR (verb IN ('paid','failed') AND p.state<>'processing') THEN RETURN 'conflict'; END IF;
        IF verb='start' THEN
            IF p.due_at>clock_timestamp() THEN RETURN 'not_due'; END IF;
            SELECT t.mature-t.spent-t.reserved INTO free FROM relay_hosted.referral_totals(space,clock_timestamp()) t;
            IF free<0 THEN RETURN 'balance'; END IF;
        END IF;
    ELSIF verb IN ('partner','promo','destination') THEN
        PERFORM FROM relay_hosted.wallets w WHERE w.workspace_id=target FOR NO KEY UPDATE;
        IF NOT FOUND THEN RETURN 'missing'; END IF;
        PERFORM relay_hosted.lock_referral_account(target);
        IF verb='promo' AND value>0 AND relay_hosted.referral_level(target,
            relay_hosted.referral_volume(target,clock_timestamp()))<>1000 THEN RETURN 'conflict'; END IF;
        IF verb='destination' AND NOT EXISTS (SELECT FROM relay_hosted.referral_payout_methods m WHERE m.code=method_code)
            THEN RETURN 'missing'; END IF;
    ELSIF verb='risk' THEN
        SELECT i.* INTO invoice FROM relay_hosted.payment_intents i JOIN relay_hosted.referral_payments r ON r.payment_id=i.id
            WHERE i.id=target;
        IF NOT FOUND THEN RETURN 'missing'; END IF;
        PERFORM FROM relay_hosted.wallets w WHERE w.workspace_id=invoice.workspace_id FOR NO KEY UPDATE;
        SELECT inviter_workspace_id INTO STRICT sponsor FROM relay_hosted.customer_referrals WHERE invited_workspace_id=invoice.workspace_id;
        PERFORM relay_hosted.lock_referral_account(sponsor);
    END IF;

    IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;
    SELECT a.outcome,a.confirmer,a.verified_at,a.approval_id INTO proof_result,confirmed,stamp,approval
        FROM relay_hosted.confirm_owner_operation(ss,proof_credential,proof_revision,proof_counter,
            proof_backup,proof_eligible,proof_deadline_ms,'referral_payment',op) a;
    IF proof_result<>'verified' THEN RETURN proof_result; END IF;
    INSERT INTO relay_hosted.referral_owner_actions(operation_id,actor,confirmed_by,command,applied_at,approval_id)
        VALUES(op,ss.user_id,confirmed,command,stamp,approval) ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN 'conflict'; END IF;

    CASE verb
    WHEN 'method' THEN
        INSERT INTO relay_hosted.referral_payout_methods VALUES(method_code,value>=0,greatest(value,0))
            ON CONFLICT (code) DO UPDATE SET enabled=excluded.enabled,fee_micro_usd=excluded.fee_micro_usd;
    WHEN 'destination' THEN
        IF reference IS NULL THEN
            DELETE FROM relay_hosted.referral_payout_destinations d WHERE d.workspace_id=target AND d.method=method_code;
        ELSE
            INSERT INTO relay_hosted.referral_payout_destinations VALUES(target,method_code,reference)
                ON CONFLICT (workspace_id,method) DO UPDATE SET reference=excluded.reference;
        END IF;
    WHEN 'partner' THEN
        INSERT INTO relay_hosted.customer_referral_codes(workspace_id,partner_override) VALUES(target,value=1)
            ON CONFLICT (workspace_id) DO UPDATE SET partner_override=excluded.partner_override;
    WHEN 'promo' THEN
        INSERT INTO relay_hosted.customer_referral_codes(workspace_id,promo_code,promo_bps)
            VALUES(target,CASE WHEN value>0 THEN gen_random_uuid() END,nullif(value,0))
            ON CONFLICT (workspace_id) DO UPDATE SET promo_code=excluded.promo_code,promo_bps=excluded.promo_bps;
    WHEN 'risk' THEN
        IF value=1 THEN INSERT INTO relay_hosted.referral_risk_holds VALUES(target) ON CONFLICT DO NOTHING;
        ELSE DELETE FROM relay_hosted.referral_risk_holds WHERE payment_id=target; END IF;
        PERFORM relay_hosted.sync_referral_welcome(target,invoice.workspace_id,sponsor);
    ELSE
        UPDATE relay_hosted.referral_payouts SET state=CASE verb WHEN 'start' THEN 'processing'
            WHEN 'decline' THEN 'declined' ELSE verb END,external_reference=reference WHERE id=target;
    END CASE;
    RETURN 'applied';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.change_customer_access(origin text, tag bytea, target uuid, op uuid,
    expected bigint, verb text, reason text, proof_credential bytea, proof_revision bigint,
    proof_counter bigint, proof_backup boolean, proof_eligible boolean, proof_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; u relay_hosted.users; prior relay_hosted.customer_access_changes; state text;
    proof_result text; confirmer uuid; stamp timestamptz; approval uuid;
BEGIN
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    IF target IS NULL OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR expected IS NULL OR expected NOT BETWEEN 1 AND 9223372036854775806
        OR NOT ((verb='suspend' AND reason IN ('security_review','policy_review'))
            OR (verb='reinstate' AND reason='review_complete')
            OR (verb='close' AND reason='verified_customer_request')) IS TRUE THEN RETURN 'invalid'; END IF;

    SELECT person.* INTO u FROM relay_hosted.workspaces w JOIN relay_hosted.users person ON person.id=w.owner_user_id
    WHERE w.id=target AND NOT EXISTS(SELECT FROM relay_hosted.admin_assignments a WHERE a.user_id=person.id)
    FOR NO KEY UPDATE OF person;
    IF NOT FOUND THEN RETURN 'not_found'; END IF;
    IF ss.expires_at<=clock_timestamp() OR ss.last_seen_at<=clock_timestamp()-interval '20 minutes'
        THEN RETURN 'denied'; END IF;
    SELECT * INTO prior FROM relay_hosted.customer_access_changes c WHERE c.operation_id=op;
    IF FOUND THEN
        RETURN CASE WHEN (prior.workspace_id,prior.actor_id,prior.expected_revision,prior.action,prior.reason_code)
            =(target,ss.user_id,expected,verb,reason) THEN 'applied' ELSE 'conflict' END;
    END IF;
    state:=relay_hosted.customer_access_state(u);
    IF u.authorization_epoch<>expected OR state='closed' OR (verb='suspend' AND state<>'active')
        OR (verb='reinstate' AND state<>'suspended') THEN RETURN 'conflict'; END IF;
    IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;
    SELECT p.outcome,p.confirmer,p.verified_at,p.approval_id INTO proof_result,confirmer,stamp,approval
        FROM relay_hosted.confirm_owner_operation(ss,proof_credential,proof_revision,proof_counter,
            proof_backup,proof_eligible,proof_deadline_ms,'customer_access',op) p;
    IF proof_result<>'verified' THEN RETURN proof_result; END IF;
    INSERT INTO relay_hosted.customer_access_changes(operation_id,workspace_id,user_id,expected_revision,
        previous_state,action,reason_code,actor_id,confirmed_by,applied_at,approval_id)
        VALUES(op,target,u.id,expected,state,verb,reason,ss.user_id,confirmer,stamp,approval);
    RETURN 'applied';
EXCEPTION WHEN unique_violation THEN
    RETURN 'conflict';
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.start_diagnostic_capture(
    p_origin text,p_tag bytea,p_operation uuid,p_request uuid,p_reason relay_hosted.capture_reason,
    seconds integer,max_seconds integer,event_limit integer,byte_limit integer,rate_limit integer,
    proof_credential bytea,proof_revision bigint,proof_counter bigint,proof_backup boolean,proof_eligible boolean,
    proof_deadline_ms bigint
) RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog SET lock_timeout='150ms' AS $$
DECLARE ss relay_hosted.admin_sessions; d relay_hosted.diagnostic_sessions; prior uuid;
    stamp timestamptz; cause relay_hosted.capture_stop; request_deadline timestamptz;
    proof_result text; confirmer uuid; approval uuid;
BEGIN
    IF relay_hosted.owner_usage_session(p_origin,p_tag) IS NOT TRUE THEN RETURN NULL; END IF;
    IF p_operation IS NULL OR p_operation='00000000-0000-0000-0000-000000000000'
        OR p_request IS NULL OR p_request='00000000-0000-0000-0000-000000000000'
        OR p_reason IS NULL OR seconds IS NULL OR seconds NOT BETWEEN 1 AND 1800
    THEN RETURN '{"error":"invalid_capture"}'; END IF;

    PERFORM pg_advisory_xact_lock(65082942);
    SELECT session_id INTO prior FROM relay_hosted.diagnostic_capture_audit WHERE operation_id=p_operation;
    IF prior IS NOT NULL THEN
        SELECT * INTO d FROM relay_hosted.diagnostic_sessions WHERE id=prior;
    ELSE
        -- Like stop and append, acquire the capture row before owner locks.
        SELECT * INTO d FROM relay_hosted.diagnostic_sessions WHERE ended_at IS NULL FOR UPDATE;
    END IF;
    ss:=relay_hosted.lock_owner_payment_session(p_origin,p_tag);
    IF ss.verifier IS NULL THEN RETURN NULL; END IF;
    stamp:=clock_timestamp();
    IF prior IS NOT NULL THEN
        IF d.id IS NULL OR coalesce(d.ended_at,d.expires_at)<=stamp-interval '336 hours'
        THEN RETURN '{"error":"capture_retired"}'; END IF;
        IF d.origin<>p_origin OR d.request_id<>p_request OR d.reason<>p_reason
            OR d.expires_at-d.started_at<>make_interval(secs=>seconds)
        THEN RETURN '{"error":"capture_conflict"}'; END IF;
        RETURN jsonb_build_object('version',1,'as_of_ms',relay_hosted.capture_millis(stamp),
            'session',relay_hosted.capture_summary(d,stamp));
    END IF;
    IF max_seconds IS NULL OR event_limit IS NULL OR byte_limit IS NULL OR rate_limit IS NULL
    THEN RETURN '{"error":"capture_disabled"}'; END IF;
    IF max_seconds NOT BETWEEN 1 AND 1800 OR seconds>max_seconds OR event_limit NOT BETWEEN 1 AND 128
        OR byte_limit NOT BETWEEN 128 AND 32768 OR rate_limit NOT BETWEEN 1 AND 16
    THEN RETURN '{"error":"invalid_capture"}'; END IF;
    IF d.id IS NOT NULL THEN
        cause:=relay_hosted.capture_stop_condition(d,stamp);
        IF cause IS NULL THEN RETURN '{"error":"capture_busy"}'; END IF;
    END IF;
    IF (SELECT count(*) FROM relay_hosted.diagnostic_capture_audit WHERE action='start')>=1024
    THEN RETURN '{"error":"capture_history_full"}'; END IF;

    SELECT r.close_by INTO request_deadline FROM relay_hosted.text_requests r WHERE r.id=p_request
        AND r.started_at<=stamp AND r.closed_at IS NULL AND r.execution IN ('reserved','dispatched')
        FOR SHARE OF r;
    stamp:=clock_timestamp();
    IF request_deadline IS NULL OR request_deadline<=stamp THEN RETURN '{"error":"capture_request_unavailable"}'; END IF;
    IF ss.expires_at<=stamp OR ss.last_seen_at<=stamp-interval '20 minutes' THEN RETURN NULL; END IF;
    IF proof_credential IS NULL THEN RETURN '{"error":"fresh_required"}'; END IF;
    SELECT p.outcome,p.confirmer,p.verified_at,p.approval_id INTO proof_result,confirmer,stamp,approval
        FROM relay_hosted.confirm_owner_operation(ss,proof_credential,proof_revision,proof_counter,
            proof_backup,proof_eligible,proof_deadline_ms,'diagnostic_capture',p_operation) p;
    IF proof_result='denied' THEN RETURN NULL; END IF;
    IF proof_result<>'verified' THEN RETURN jsonb_build_object('error',proof_result); END IF;
    IF request_deadline<=stamp THEN RETURN '{"error":"capture_request_unavailable"}'; END IF;

    IF d.id IS NOT NULL THEN PERFORM relay_hosted.close_diagnostic_capture(d.id,cause,stamp); END IF;
    INSERT INTO relay_hosted.diagnostic_sessions(operation_id,request_id,origin,proof_tag,reason,started_at,expires_at,
        max_events,max_bytes,max_rate)
    VALUES(p_operation,p_request,p_origin,p_tag,p_reason,stamp,stamp+make_interval(secs=>seconds),
        event_limit,byte_limit,rate_limit) RETURNING * INTO d;
    INSERT INTO relay_hosted.diagnostic_capture_audit(
        session_id,action,operation_id,actor_id,at,reason,confirmed_by_passkey_id,approval_id)
        VALUES(d.id,'start',p_operation,ss.user_id,stamp,p_reason,confirmer,approval);
    RETURN jsonb_build_object('version',1,'as_of_ms',relay_hosted.capture_millis(stamp),
        'session',relay_hosted.capture_summary(d,stamp));
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.change_device(origin text,tag bytea,op uuid,device uuid,rev bigint,act text,name text,proof bytea,
    scopes text[],pool_grant boolean,proof_credential bytea,proof_revision bigint,proof_counter bigint,proof_backup boolean,
    proof_eligible boolean,proof_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; iid uuid; stamp timestamptz; proof_result text; confirmer uuid; approval uuid;
    d relay_hosted.management_devices; prior relay_hosted.device_changes;
BEGIN
    IF op IS NULL OR device IS NULL OR op='00000000-0000-0000-0000-000000000000'
        OR device='00000000-0000-0000-0000-000000000000'
        OR rev IS NULL OR rev NOT BETWEEN 0 AND 2 OR act IS NULL OR (op=device)<>(act='invite')
        OR act NOT IN ('invite','approve','revoke') OR (act='invite')<>(name IS NOT NULL)
        OR (act='approve')<>(proof IS NOT NULL) OR octet_length(proof)<>32
        OR octet_length(name) NOT BETWEEN 1 AND 64 OR name<>btrim(name) OR name ~ '[[:cntrl:]]'
        OR scopes IS NULL OR scopes NOT IN ('{}', '{overview.read}', '{usage.read}', '{overview.read,usage.read}')
        OR pool_grant IS NULL OR (act='revoke' AND (scopes<>'{}' OR pool_grant))
        THEN RETURN 'invalid'; END IF;
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT id INTO STRICT iid FROM relay_hosted.installations WHERE public_origin=origin;
    PERFORM pg_advisory_xact_lock(hashtextextended('relay-devices:'||iid::text,0));
    SELECT * INTO d FROM relay_hosted.management_devices WHERE id=device AND installation_id=iid
        AND owner_id=ss.user_id AND installation_epoch=ss.installation_epoch AND owner_epoch=ss.user_epoch FOR UPDATE;
    IF ss.expires_at<=clock_timestamp() OR ss.last_seen_at<=clock_timestamp()-interval '20 minutes'
        THEN RETURN 'denied'; END IF;
    SELECT * INTO prior FROM relay_hosted.device_changes WHERE operation=op;
    IF FOUND THEN
        IF d.id IS NOT NULL AND (prior.device_id,prior.action,prior.expected)=(device,act,rev)
            AND (act='revoke' OR (d.read_scopes,d.manage_pool)=(scopes,pool_grant))
            AND (name IS NULL OR name=d.label) AND (proof IS NULL OR proof=d.verifier) THEN RETURN 'applied'; END IF;
        RETURN 'conflict';
    END IF;
    IF proof_credential IS NOT NULL
        AND relay_hosted.lock_supply_signer(ss.user_id,proof_credential) IS DISTINCT FROM true THEN RETURN 'expired'; END IF;
    stamp:=clock_timestamp();
    IF act='invite' THEN
        IF d.id IS NOT NULL OR rev<>0 OR EXISTS(SELECT FROM relay_hosted.management_devices WHERE id=device)
            THEN RETURN 'conflict'; END IF;
        IF (SELECT count(*) FROM relay_hosted.management_devices WHERE installation_id=iid AND owner_id=ss.user_id
            AND installation_epoch=ss.installation_epoch AND owner_epoch=ss.user_epoch
            AND revoked_at IS NULL AND coalesce(expires_at,approve_by)>stamp)>=16 THEN RETURN 'limit'; END IF;
    ELSIF d.id IS NULL OR rev<>d.revision OR d.scope<>'connections.read' OR d.revoked_at IS NOT NULL
        OR coalesce(d.expires_at,d.approve_by)<=stamp
        OR (act='approve' AND (d.approved_at IS NOT NULL OR (d.read_scopes,d.manage_pool)<>(scopes,pool_grant)))
        THEN RETURN 'conflict';
    END IF;
    IF proof_credential IS NULL THEN RETURN 'fresh_required'; END IF;
    SELECT a.outcome,a.confirmer,a.verified_at,a.approval_id INTO proof_result,confirmer,stamp,approval
        FROM relay_hosted.confirm_owner_operation(ss,proof_credential,proof_revision,proof_counter,
            proof_backup,proof_eligible,proof_deadline_ms,'desktop_device',op) a;
    IF proof_result<>'verified' THEN RETURN proof_result; END IF;
    IF act<>'invite' AND coalesce(d.expires_at,d.approve_by)<=stamp THEN RETURN 'conflict'; END IF;

    IF act='invite' THEN
        INSERT INTO relay_hosted.management_devices(id,installation_id,owner_id,installation_epoch,owner_epoch,label,scope,
            read_scopes,manage_pool,invited_at,approve_by)
            VALUES(device,iid,ss.user_id,ss.installation_epoch,ss.user_epoch,name,'connections.read',scopes,pool_grant,stamp,
                stamp+interval '5 minutes');
    ELSIF act='approve' THEN
        UPDATE relay_hosted.management_devices SET approved_at=stamp,expires_at=stamp+interval '24 hours',
            verifier=proof,revision=revision+1 WHERE id=device;
    ELSE
        UPDATE relay_hosted.management_devices SET revoked_at=stamp,revision=revision+1 WHERE id=device;
    END IF;
    INSERT INTO relay_hosted.device_changes(operation,device_id,action,expected,at,confirmed_by_passkey_id,approval_id)
        VALUES(op,device,act,rev,stamp,confirmer,approval);
    RETURN 'applied';
END $$;
