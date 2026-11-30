CREATE FUNCTION relay_hosted.owner_referrals(origin text,tag bytea)
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
    IF relay_hosted.read_admin_overview(origin,tag) IS NULL THEN RETURN NULL; END IF;
    RETURN jsonb_build_object(
        'methods',(SELECT coalesce(jsonb_agg(jsonb_build_object('code',m.code,'enabled',m.enabled,
            'fee_micro_usd',m.fee_micro_usd::text) ORDER BY m.code),'[]') FROM relay_hosted.referral_payout_methods m),
        'payouts',(SELECT coalesce(jsonb_agg(relay_hosted.referral_payout_summary(p) || jsonb_build_object(
            'workspace_id',p.workspace_id,'destination_ref',p.destination_ref,'external_reference',p.external_reference)),'[]')
            FROM (SELECT * FROM relay_hosted.referral_payouts x
                ORDER BY CASE WHEN x.state='processing' THEN 0 WHEN x.state='requested' THEN 1 ELSE 2 END,
                    CASE WHEN x.state IN ('processing','requested') THEN x.due_at END, x.requested_at DESC,x.id LIMIT 32) p));
END $$;

CREATE FUNCTION relay_hosted.change_owner_referrals(origin text,tag bytea,op uuid,verb text,target uuid,method_code text,
    value bigint,reference uuid,proof_credential bytea,proof_revision bigint,proof_counter bigint,proof_backup boolean,
    proof_eligible boolean,proof_deadline_ms bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.admin_sessions; proof_result text; confirmed uuid; stamp timestamptz;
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
    SELECT outcome,confirmer,verified_at INTO proof_result,confirmed,stamp FROM relay_hosted.confirm_owner_payment(
        ss,proof_credential,proof_revision,proof_counter,proof_backup,proof_eligible,proof_deadline_ms);
    IF proof_result<>'verified' THEN RETURN proof_result; END IF;
    INSERT INTO relay_hosted.referral_owner_actions VALUES(op,ss.user_id,confirmed,command,stamp) ON CONFLICT DO NOTHING;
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

REVOKE ALL ON FUNCTION relay_hosted.owner_referrals(text,bytea),
    relay_hosted.change_owner_referrals(text,bytea,uuid,text,uuid,text,bigint,uuid,bytea,bigint,bigint,boolean,boolean,bigint)
    FROM PUBLIC;
