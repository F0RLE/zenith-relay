CREATE TABLE relay_hosted.referral_transfers (
    workspace_id uuid NOT NULL REFERENCES relay_hosted.wallets,
    operation_id uuid NOT NULL,
    amount_micro_usd bigint NOT NULL CHECK (amount_micro_usd>0),
    receipt_id uuid NOT NULL UNIQUE REFERENCES relay_hosted.journal_transactions,
    PRIMARY KEY (workspace_id,operation_id)
);

CREATE TABLE relay_hosted.referral_payout_methods (
    code text PRIMARY KEY CHECK (code IN ('card','usdt')),
    enabled boolean NOT NULL,
    fee_micro_usd bigint NOT NULL CHECK (fee_micro_usd BETWEEN 0 AND 49990000 AND fee_micro_usd%10000=0)
);

CREATE TABLE relay_hosted.referral_payout_destinations (
    workspace_id uuid NOT NULL REFERENCES relay_hosted.wallets,
    method text NOT NULL REFERENCES relay_hosted.referral_payout_methods,
    reference uuid NOT NULL UNIQUE CHECK (reference<>'00000000-0000-0000-0000-000000000000'),
    PRIMARY KEY (workspace_id,method)
);

CREATE TABLE relay_hosted.referral_payouts (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id uuid NOT NULL REFERENCES relay_hosted.wallets,
    operation_id uuid NOT NULL,
    method text NOT NULL REFERENCES relay_hosted.referral_payout_methods,
    destination_ref uuid NOT NULL,
    amount_micro_usd bigint NOT NULL CHECK (amount_micro_usd>=50000000 AND amount_micro_usd%10000=0),
    fee_micro_usd bigint NOT NULL CHECK (fee_micro_usd BETWEEN 0 AND 49990000 AND fee_micro_usd%10000=0),
    requested_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    due_at timestamptz NOT NULL,
    state text NOT NULL DEFAULT 'requested' CHECK (state IN ('requested','processing','paid','declined','failed')),
    external_reference uuid UNIQUE,
    UNIQUE(workspace_id,operation_id),
    CHECK ((state='paid')=(external_reference IS NOT NULL)),
    CHECK (due_at>requested_at)
);
CREATE UNIQUE INDEX one_open_referral_payout ON relay_hosted.referral_payouts(workspace_id)
    WHERE state IN ('requested','processing');
CREATE INDEX referral_payout_queue ON relay_hosted.referral_payouts(due_at,id)
    WHERE state IN ('requested','processing');
CREATE INDEX referral_payout_customer_history ON relay_hosted.referral_payouts(workspace_id,requested_at DESC,id DESC);

CREATE TABLE relay_hosted.referral_owner_actions (
    operation_id uuid PRIMARY KEY,
    actor uuid NOT NULL REFERENCES relay_hosted.users,
    confirmed_by uuid NOT NULL REFERENCES relay_hosted.admin_credentials(passkey_id),
    command jsonb NOT NULL,
    applied_at timestamptz NOT NULL
);
CREATE TRIGGER immutable_referral_transfer BEFORE UPDATE OR DELETE ON relay_hosted.referral_transfers
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();
CREATE TRIGGER fixed_referral_payout BEFORE UPDATE OF id,workspace_id,operation_id,method,destination_ref,
    amount_micro_usd,fee_micro_usd,requested_at,due_at OR DELETE ON relay_hosted.referral_payouts
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();
CREATE TRIGGER sealed_referral_payout BEFORE UPDATE ON relay_hosted.referral_payouts
    FOR EACH ROW WHEN (OLD.state IN ('paid','declined','failed')) EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();
CREATE TRIGGER immutable_referral_owner_action BEFORE UPDATE OR DELETE ON relay_hosted.referral_owner_actions
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();
CREATE TRIGGER fence_restored_referral_evidence BEFORE INSERT ON relay_hosted.referral_payment_evidence
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_restored_payment_write();

CREATE FUNCTION relay_hosted.referral_totals(space uuid, stamp timestamptz)
RETURNS TABLE(mature numeric, pending numeric, reserved numeric, spent numeric, paid_out numeric, volume numeric,
    earned numeric, funded bigint, next_release timestamptz)
LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT coalesce(sum(p.reward) FILTER (WHERE p.releases_at<=stamp AND NOT p.frozen),0),
        coalesce(sum(p.reward) FILTER (WHERE p.releases_at>stamp OR p.frozen),0), x.reserved,
        x.paid+(SELECT coalesce(sum(t.amount_micro_usd),0) FROM relay_hosted.referral_transfers t WHERE t.workspace_id=space),
        x.paid, coalesce(sum(p.net) FILTER (WHERE p.releases_at<=stamp AND NOT p.frozen),0),
        coalesce(sum(p.reward),0),count(DISTINCT p.invited_workspace_id) FILTER (WHERE p.net>0),
        min(p.releases_at) FILTER (WHERE p.releases_at>stamp AND NOT p.frozen AND p.reward>0)
    FROM (SELECT coalesce(sum(y.amount_micro_usd) FILTER (WHERE y.state IN ('requested','processing')),0) AS reserved,
        coalesce(sum(y.amount_micro_usd) FILTER (WHERE y.state='paid'),0) AS paid
        FROM relay_hosted.referral_payouts y WHERE y.workspace_id=space) x
    LEFT JOIN relay_hosted.referral_posted_payments(space) p ON true
    GROUP BY x.reserved,x.paid
$$;

CREATE FUNCTION relay_hosted.referral_payout_summary(p relay_hosted.referral_payouts)
RETURNS jsonb LANGUAGE sql IMMUTABLE STRICT SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('id',p.id,'method',p.method,'state',p.state,'amount_micro_usd',p.amount_micro_usd::text,
        'fee_micro_usd',p.fee_micro_usd::text,'due_at_s',floor(extract(epoch FROM p.due_at))::bigint)
$$;

CREATE FUNCTION relay_hosted.next_referral_payout(stamp timestamptz)
RETURNS timestamptz LANGUAGE sql IMMUTABLE STRICT SET search_path=pg_catalog AS $$
    SELECT (monday + CASE WHEN stamp>=monday AT TIME ZONE 'UTC' THEN interval '7 days' ELSE interval '0' END)
        AT TIME ZONE 'UTC'
    FROM (SELECT date_trunc('week',stamp AT TIME ZONE 'UTC')+interval '12 hours' AS monday) t
$$;

CREATE OR REPLACE FUNCTION relay_hosted.read_customer_referrals(origin text,provider uuid,binding bytea,token bytea,rate integer)
RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions; codes relay_hosted.customer_referral_codes; a relay_hosted.customer_referrals;
    totals record; bps integer; stamp timestamptz:=statement_timestamp(); threshold bigint; writing boolean;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,false);
    IF ss.verifier IS NULL THEN RETURN NULL; END IF;
    writing:=relay_hosted.customer_effects_open(ss.scope_id);
    IF rate>0 THEN
        INSERT INTO relay_hosted.customer_referral_codes(workspace_id) VALUES(ss.workspace_id) ON CONFLICT DO NOTHING;
        SELECT * INTO STRICT codes FROM relay_hosted.customer_referral_codes WHERE workspace_id=ss.workspace_id;
    END IF;
    SELECT * INTO totals FROM relay_hosted.referral_totals(ss.workspace_id,stamp);
    bps:=relay_hosted.referral_level(ss.workspace_id,totals.volume);
    threshold:=CASE bps WHEN 500 THEN 500000000 WHEN 700 THEN 2000000000 END;
    SELECT * INTO a FROM relay_hosted.customer_referrals WHERE invited_workspace_id=ss.workspace_id AND welcome_bps>0;
    RETURN jsonb_build_object(
        'code',codes.code,'reward_bps',CASE WHEN codes.code IS NOT NULL THEN bps ELSE 0 END,
        'promo',CASE WHEN bps=1000 AND codes.promo_bps IS NOT NULL
            THEN jsonb_build_object('code',codes.promo_code,'bonus_bps',codes.promo_bps) END,
        'invited',(SELECT count(*) FROM relay_hosted.customer_referrals x WHERE x.inviter_workspace_id=ss.workspace_id),
        'funded',totals.funded,'earned_micro_usd',totals.earned::text,'volume_micro_usd',totals.volume::text,
        'next_threshold_micro_usd',threshold::text,
        'pending_micro_usd',totals.pending::text,'available_micro_usd',greatest(0,totals.mature-totals.spent-totals.reserved)::text,
        'reserved_micro_usd',totals.reserved::text,'paid_micro_usd',totals.paid_out::text,
        'offset_due_micro_usd',greatest(0,totals.spent-totals.mature)::text,
        'next_release_at_s',floor(extract(epoch FROM totals.next_release))::bigint,
        'can_claim',rate>0 AND writing AND relay_hosted.referral_claim_open(ss.workspace_id),
        'can_redeem',writing,
        'welcome',CASE WHEN a.invited_workspace_id IS NOT NULL THEN jsonb_build_object('bonus_bps',a.welcome_bps,
            'used',EXISTS (SELECT FROM relay_hosted.referral_payments p WHERE p.invited_workspace_id=ss.workspace_id AND p.welcome_bps>0)) END,
        'next_payout_at_s',floor(extract(epoch FROM relay_hosted.next_referral_payout(stamp)))::bigint,
        'payout_methods',(SELECT coalesce(jsonb_agg(jsonb_build_object('code',m.code,'fee_micro_usd',m.fee_micro_usd::text)
            ORDER BY m.code),'[]') FROM relay_hosted.referral_payout_methods m JOIN relay_hosted.referral_payout_destinations d
            ON d.method=m.code AND d.workspace_id=ss.workspace_id WHERE m.enabled),
        'payouts',(SELECT coalesce(jsonb_agg(relay_hosted.referral_payout_summary(p) ORDER BY p.requested_at DESC,p.id DESC),'[]')
            FROM (SELECT * FROM relay_hosted.referral_payouts x WHERE x.workspace_id=ss.workspace_id
                ORDER BY (x.state IN ('requested','processing')) DESC,x.requested_at DESC,x.id DESC LIMIT 8) p));
END $$;

CREATE FUNCTION relay_hosted.redeem_customer_referral(origin text,provider uuid,binding bytea,token bytea,
    op uuid,amount bigint,method_code text,expected_fee bigint,expected_due bigint)
RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions; fee bigint; destination uuid; receipt uuid; free numeric; stamp timestamptz; due timestamptz;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,true);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    IF op='00000000-0000-0000-0000-000000000000' OR amount<=0 OR expected_fee NOT BETWEEN 0 AND amount-1
        OR (method_code='api' AND (expected_fee<>0 OR expected_due<>0)) OR
        (method_code<>'api' AND (method_code NOT IN ('card','usdt') OR amount<50000000 OR amount%10000<>0))
        THEN RETURN 'invalid'; END IF;
    PERFORM FROM relay_hosted.wallets w WHERE w.workspace_id=ss.workspace_id FOR NO KEY UPDATE;
    PERFORM relay_hosted.lock_referral_account(ss.workspace_id);
    IF ss.expires_at<=clock_timestamp() OR NOT EXISTS (SELECT FROM relay_hosted.configuration_revisions r
        WHERE r.id=ss.scope_id AND r.expires_at>clock_timestamp()) THEN RETURN 'denied'; END IF;
    IF EXISTS (SELECT FROM relay_hosted.referral_transfers x WHERE (x.workspace_id,x.operation_id)=(ss.workspace_id,op))
        OR EXISTS (SELECT FROM relay_hosted.referral_payouts x WHERE (x.workspace_id,x.operation_id)=(ss.workspace_id,op)) THEN
        IF method_code='api' AND EXISTS (SELECT FROM relay_hosted.referral_transfers x
            WHERE (x.workspace_id,x.operation_id,x.amount_micro_usd)=(ss.workspace_id,op,amount))
            OR EXISTS (SELECT FROM relay_hosted.referral_payouts x WHERE
                (x.workspace_id,x.operation_id,x.amount_micro_usd,x.method,x.fee_micro_usd,
                    floor(extract(epoch FROM x.due_at))::bigint)
                =(ss.workspace_id,op,amount,method_code,expected_fee,expected_due))
            THEN RETURN 'applied'; END IF;
        RETURN 'conflict';
    END IF;
    IF NOT relay_hosted.customer_effects_open(ss.scope_id) THEN RETURN 'closed'; END IF;
    stamp:=clock_timestamp();
    SELECT t.mature-t.spent-t.reserved INTO free FROM relay_hosted.referral_totals(ss.workspace_id,stamp) t;
    IF free<amount THEN RETURN 'balance'; END IF;
    IF method_code='api' THEN
        receipt:=relay_hosted.credit_referral_api(ss.workspace_id,'referral_transfer',amount);
        INSERT INTO relay_hosted.referral_transfers VALUES(ss.workspace_id,op,amount,receipt);
    ELSE
        due:=relay_hosted.next_referral_payout(stamp);
        SELECT m.fee_micro_usd,d.reference INTO fee,destination FROM relay_hosted.referral_payout_methods m
        JOIN relay_hosted.referral_payout_destinations d ON d.method=m.code
        WHERE d.workspace_id=ss.workspace_id AND m.code=method_code AND m.enabled FOR SHARE OF m,d;
        IF destination IS NULL OR fee<>expected_fee OR floor(extract(epoch FROM due))::bigint<>expected_due
            THEN RETURN 'method'; END IF;
        IF EXISTS (SELECT FROM relay_hosted.referral_payouts p WHERE p.workspace_id=ss.workspace_id
            AND p.state IN ('requested','processing')) THEN RETURN 'conflict'; END IF;
        INSERT INTO relay_hosted.referral_payouts(workspace_id,operation_id,method,destination_ref,amount_micro_usd,
            fee_micro_usd,requested_at,due_at)
            VALUES(ss.workspace_id,op,method_code,destination,amount,fee,stamp,due);
    END IF;
    RETURN 'applied';
END $$;

CREATE FUNCTION relay_hosted.record_referral_payment_evidence(binding uuid,event_ref text,invoice_ref text,
    expected_revision bigint,disputed boolean,deducted bigint)
RETURNS boolean LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE i relay_hosted.payment_intents; sponsor uuid; prior relay_hosted.referral_payment_evidence;
BEGIN
    SELECT x.* INTO i FROM relay_hosted.payment_intents x
        JOIN relay_hosted.referral_payments p ON p.payment_id=x.id
        WHERE x.merchant_binding_id=binding AND x.merchant_reference=invoice_ref COLLATE "C";
    IF NOT FOUND OR deducted NOT BETWEEN 0 AND i.credit_micro_usd THEN RETURN false; END IF;
    -- The restore guard is acquired before wallet locks, like verified credits.
    PERFORM FROM relay_hosted.service_control s WHERE s.restore_operation IS NULL FOR SHARE;
    IF NOT FOUND THEN RETURN false; END IF;
    PERFORM FROM relay_hosted.wallets WHERE workspace_id=i.workspace_id FOR NO KEY UPDATE;
    SELECT inviter_workspace_id INTO STRICT sponsor FROM relay_hosted.customer_referrals WHERE invited_workspace_id=i.workspace_id;
    PERFORM relay_hosted.lock_referral_account(sponsor);
    SELECT * INTO prior FROM relay_hosted.referral_payment_evidence e
        WHERE e.merchant_binding_id=binding AND e.event_ref=record_referral_payment_evidence.event_ref COLLATE "C";
    IF FOUND THEN RETURN (prior.payment_id,prior.revision,prior.disputed,prior.deducted_micro_usd)
        =(i.id,expected_revision,disputed,deducted); END IF;
    IF expected_revision<=coalesce((SELECT max(e.revision) FROM relay_hosted.referral_payment_evidence e WHERE e.payment_id=i.id),0)
        THEN RETURN false; END IF;
    INSERT INTO relay_hosted.referral_payment_evidence VALUES(i.id,binding,event_ref,expected_revision,disputed,deducted)
        ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN false; END IF;
    PERFORM relay_hosted.sync_referral_welcome(i.id,i.workspace_id,sponsor);
    RETURN true;
END $$;

ALTER FUNCTION relay_hosted.customer_history(text,uuid,bytea,bytea,text,integer,uuid,uuid) RENAME TO customer_request_history;

CREATE FUNCTION relay_hosted.customer_history(origin text,provider uuid,binding bytea,token bytea,kind text,
    hours integer,before_id uuid,target uuid)
RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE space uuid; anchor timestamptz:=statement_timestamp(); cursor_at timestamptz;
BEGIN
    IF kind IS DISTINCT FROM 'wallet' THEN
        RETURN relay_hosted.customer_request_history(origin,provider,binding,token,kind,hours,before_id,target);
    END IF;
    SELECT a.workspace_id INTO space FROM relay_hosted.customer_account(origin,provider,binding,token) a;
    IF NOT FOUND OR hours IS NULL OR hours NOT IN (24,168,720) THEN RETURN NULL; END IF;
    IF before_id IS NOT NULL THEN
        SELECT created_at INTO cursor_at FROM relay_hosted.journal_transactions WHERE workspace_id=space AND id=before_id;
        IF NOT FOUND THEN RETURN '[]'::jsonb; END IF;
    END IF;
    RETURN (SELECT coalesce(jsonb_agg(p.entry ORDER BY p.created_at DESC,p.id DESC),'[]')
        FROM (SELECT j.created_at,j.id,jsonb_build_object('id',j.id,'kind',j.operation_kind,
                'request_id',j.request_id,'refund_id',j.refund_id,
                'posted_at_s',floor(extract(epoch FROM j.created_at))::bigint,
                'amount_micro_usd',coalesce(abs(b.amount),f.amount_micro_usd,CASE j.operation_kind
                    WHEN 'payment_credit' THEN i.credit_micro_usd WHEN 'request_hold' THEN r.held
                    WHEN 'request_credit' THEN c.amount_micro_usd ELSE r.charged END)::text) AS entry
            FROM relay_hosted.journal_transactions j LEFT JOIN relay_hosted.payment_intents i ON i.id=j.payment_id
            LEFT JOIN relay_hosted.text_requests r ON r.id=j.request_id
            LEFT JOIN relay_hosted.text_customer_credits c ON c.request_id=r.id AND j.operation_kind='request_credit'
            LEFT JOIN relay_hosted.payment_refunds f ON f.id=j.refund_id
            LEFT JOIN relay_hosted.referral_api_entries b ON b.id=j.referral_entry_id
            WHERE j.workspace_id=space AND (target IS NULL OR j.id=target)
                AND (target IS NOT NULL OR j.created_at BETWEEN anchor-hours*interval '1 hour' AND anchor)
                AND (before_id IS NULL OR (j.created_at,j.id)<(cursor_at,before_id))
            ORDER BY j.created_at DESC,j.id DESC LIMIT 33) p);
END $$;

ALTER FUNCTION relay_hosted.quote_checkout(text,uuid,bytea,bytea,uuid,bigint) RENAME TO quote_checkout_terms;

CREATE FUNCTION relay_hosted.quote_checkout(origin text,provider uuid,binding bytea,token bytea,method uuid,credit bigint)
RETURNS TABLE(outcome text,payload jsonb) LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE ss relay_hosted.customer_sessions; bonus bigint:=0;
BEGIN
    SELECT x.outcome,x.payload INTO outcome,payload FROM relay_hosted.quote_checkout_terms(origin,provider,binding,token,method,credit) x;
    IF outcome='ready' THEN
        IF EXISTS (SELECT FROM relay_hosted.checkout_methods m JOIN relay_hosted.merchant_bindings b
            ON b.id=m.merchant_binding_id AND b.environment='live' WHERE m.id=method) THEN
            ss:=relay_hosted.key_authority(origin,provider,binding,token,false);
            bonus:=relay_hosted.referral_welcome_amount(ss.workspace_id,credit);
        END IF;
        payload:=payload||jsonb_build_object('welcome_bonus_micro_usd',bonus::text);
    END IF;
    RETURN NEXT;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.referral_totals(uuid,timestamptz),
    relay_hosted.referral_payout_summary(relay_hosted.referral_payouts),relay_hosted.next_referral_payout(timestamptz),
    relay_hosted.redeem_customer_referral(text,uuid,bytea,bytea,uuid,bigint,text,bigint,bigint),
    relay_hosted.customer_history(text,uuid,bytea,bytea,text,integer,uuid,uuid),relay_hosted.quote_checkout(text,uuid,bytea,bytea,uuid,bigint),
    relay_hosted.record_referral_payment_evidence(uuid,text,text,bigint,boolean,bigint) FROM PUBLIC;
