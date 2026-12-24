ALTER TABLE relay_hosted.referral_payouts
    ALTER COLUMN destination_ref DROP NOT NULL,
    DROP CONSTRAINT referral_payouts_method_fkey,
    DROP CONSTRAINT referral_payouts_check,
    ADD COLUMN wallet_terms jsonb,
    ADD COLUMN state_changed_at timestamptz,
    ADD COLUMN transfer_reference text,
    ADD CONSTRAINT referral_payout_destination CHECK (
        (destination_ref IS NOT NULL AND wallet_terms IS NULL AND method IN ('card','usdt'))
        OR (destination_ref IS NULL AND jsonb_typeof(wallet_terms) IS NOT DISTINCT FROM 'object'
            AND method NOT IN ('card','usdt','api') AND method COLLATE "C" ~ '^[a-z][a-z0-9-]{1,47}$')
    ),
    ADD CONSTRAINT referral_payout_transfer CHECK (
        (state='paid') = (num_nonnulls(external_reference,transfer_reference)=1)
        AND num_nonnulls(external_reference,transfer_reference)<=1
        AND (transfer_reference IS NULL OR transfer_reference COLLATE "C" ~ '^[A-Za-z0-9][A-Za-z0-9._:/-]{7,159}$')
    );

CREATE FUNCTION relay_hosted.referral_transfer_key(reference text) RETURNS text
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT CASE
        WHEN reference COLLATE "C" ~ '^(0[xX])?[0-9A-Fa-f]{64}$' THEN lower(regexp_replace(reference,'^0[xX]',''))
        WHEN reference COLLATE "C" ~ '^[0-9A-Fa-f]{8}(-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}$' THEN lower(reference)
        ELSE reference END
$$;
REVOKE ALL ON FUNCTION relay_hosted.referral_transfer_key(text) FROM PUBLIC;

CREATE UNIQUE INDEX referral_payout_transfer_once ON relay_hosted.referral_payouts
    (relay_hosted.referral_transfer_key(coalesce(transfer_reference,external_reference::text))) WHERE state='paid';

CREATE INDEX referral_payout_history ON relay_hosted.referral_payouts
    (state,(coalesce(state_changed_at,requested_at)) DESC,id DESC);

CREATE TRIGGER fixed_referral_wallet_terms
    BEFORE UPDATE OF wallet_terms ON relay_hosted.referral_payouts FOR EACH ROW
    EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

-- One event per transition, without copying identities, amounts or addresses into the inbox.
CREATE TABLE relay_hosted.referral_payout_events (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    payout_id uuid NOT NULL REFERENCES relay_hosted.referral_payouts(id),
    state text NOT NULL CHECK (state IN ('requested','processing','paid','declined','failed')),
    published_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    read_at timestamptz,
    UNIQUE (payout_id,state)
);
CREATE INDEX referral_payout_event_inbox ON relay_hosted.referral_payout_events
    (published_at DESC,id DESC);

CREATE FUNCTION relay_hosted.notify_referral_payout() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
BEGIN
    IF TG_OP='INSERT' OR OLD.state IS DISTINCT FROM NEW.state THEN
        INSERT INTO relay_hosted.referral_payout_events(payout_id,state) VALUES(NEW.id,NEW.state)
        ON CONFLICT (payout_id,state) DO NOTHING;
    END IF;
    RETURN NULL;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.notify_referral_payout() FROM PUBLIC;
CREATE TRIGGER referral_payout_event AFTER INSERT OR UPDATE OF state ON relay_hosted.referral_payouts
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.notify_referral_payout();

CREATE OR REPLACE FUNCTION relay_hosted.referral_payout_summary(p relay_hosted.referral_payouts) RETURNS jsonb
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT jsonb_build_object('id',p.id,'method',p.method,'state',p.state,'amount_micro_usd',p.amount_micro_usd::text,
        'fee_micro_usd',p.fee_micro_usd::text,'due_at_s',floor(extract(epoch FROM p.due_at))::bigint,
        'requested_at_s',floor(extract(epoch FROM p.requested_at))::bigint,
        'state_changed_at_s',floor(extract(epoch FROM p.state_changed_at))::bigint,
        'external_reference',coalesce(p.transfer_reference,p.external_reference::text),
        'wallet',p.wallet_terms - ARRAY['code','revision','usd_per_asset_micro_usd','fee_micro_usd'])
$$;

CREATE OR REPLACE FUNCTION relay_hosted.read_customer_referrals(origin text, provider uuid, binding bytea, token bytea, rate integer) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE ss relay_hosted.customer_sessions; codes relay_hosted.customer_referral_codes; a relay_hosted.customer_referrals;
    totals record; bps integer; stamp timestamptz:=statement_timestamp(); threshold bigint;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,false);
    IF ss.verifier IS NULL THEN RETURN NULL; END IF;
    IF rate>0 THEN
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
        'can_redeem',relay_hosted.customer_effects_open(ss.scope_id),
        'welcome',CASE WHEN a.invited_workspace_id IS NOT NULL THEN jsonb_build_object('bonus_bps',a.welcome_bps,
            'used',EXISTS (SELECT FROM relay_hosted.referral_payments p WHERE p.invited_workspace_id=ss.workspace_id AND p.welcome_bps>0)) END,
        'next_payout_at_s',floor(extract(epoch FROM relay_hosted.next_referral_payout(stamp)))::bigint,
        'payouts',(SELECT coalesce(jsonb_agg(relay_hosted.referral_payout_summary(p)
            ORDER BY (p.state IN ('requested','processing')) DESC,coalesce(p.state_changed_at,p.requested_at) DESC,p.id DESC),'[]')
            FROM (SELECT x.* FROM (VALUES (false),(true)) tabs(paid)
                CROSS JOIN LATERAL (SELECT * FROM relay_hosted.referral_payouts x
                    WHERE x.workspace_id=ss.workspace_id AND (x.state='paid')=tabs.paid
                    ORDER BY (x.state IN ('requested','processing')) DESC,coalesce(x.state_changed_at,x.requested_at) DESC,x.id DESC LIMIT 8) x
            ) p));
END $$;

-- Both kinds of redemption share the existing wallet/referral lock order and reserve check.
CREATE FUNCTION relay_hosted.lock_referral_redemption(origin text, provider uuid, binding bytea, token bytea)
RETURNS relay_hosted.customer_sessions LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
DECLARE ss relay_hosted.customer_sessions;
BEGIN
    ss:=relay_hosted.key_authority(origin,provider,binding,token,true);
    IF ss.verifier IS NULL THEN RETURN NULL; END IF;
    PERFORM FROM relay_hosted.wallets w WHERE w.workspace_id=ss.workspace_id FOR NO KEY UPDATE;
    PERFORM relay_hosted.lock_referral_account(ss.workspace_id);
    IF ss.expires_at<=clock_timestamp() OR NOT EXISTS (SELECT FROM relay_hosted.configuration_revisions r
        WHERE r.id=ss.scope_id AND r.expires_at>clock_timestamp()) THEN RETURN NULL; END IF;
    RETURN ss;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.lock_referral_redemption(text,uuid,bytea,bytea) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.redeem_customer_referral(origin text, provider uuid, binding bytea, token bytea,
    op uuid, amount bigint, method_code text, expected_fee bigint, expected_due bigint) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE ss relay_hosted.customer_sessions; receipt uuid; prior bigint;
BEGIN
    ss:=relay_hosted.lock_referral_redemption(origin,provider,binding,token);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    IF op='00000000-0000-0000-0000-000000000000' OR amount<=0 OR method_code<>'api' OR expected_fee<>0 OR expected_due<>0
        THEN RETURN 'invalid'; END IF;
    SELECT x.amount_micro_usd INTO prior FROM relay_hosted.referral_transfers x
        WHERE (x.workspace_id,x.operation_id)=(ss.workspace_id,op);
    IF FOUND THEN RETURN CASE WHEN prior=amount THEN 'applied' ELSE 'conflict' END; END IF;
    IF EXISTS (SELECT FROM relay_hosted.referral_payouts x WHERE (x.workspace_id,x.operation_id)=(ss.workspace_id,op))
        THEN RETURN 'conflict'; END IF;
    IF NOT relay_hosted.customer_effects_open(ss.scope_id) THEN RETURN 'closed'; END IF;
    IF (SELECT t.mature-t.spent-t.reserved FROM relay_hosted.referral_totals(ss.workspace_id,clock_timestamp()) t)<amount
        THEN RETURN 'balance'; END IF;
    receipt:=relay_hosted.credit_referral_api(ss.workspace_id,'referral_transfer',amount);
    INSERT INTO relay_hosted.referral_transfers VALUES(ss.workspace_id,op,amount,receipt);
    RETURN 'applied';
END $$;

CREATE FUNCTION relay_hosted.request_referral_payout(origin text, provider uuid, binding bytea, token bytea,
    op uuid, amount bigint, method_code text, revision text, expected_due bigint, address text, terms jsonb) RETURNS text
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE ss relay_hosted.customer_sessions; p relay_hosted.referral_payouts;
    fee bigint; precision smallint; rate bigint; atoms numeric; stamp timestamptz; due timestamptz;
BEGIN
    ss:=relay_hosted.lock_referral_redemption(origin,provider,binding,token);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    IF op IS NULL OR op='00000000-0000-0000-0000-000000000000' OR amount IS NULL OR amount<50000000 OR amount%10000<>0
        OR NOT coalesce(method_code NOT IN ('card','usdt','api') AND method_code COLLATE "C" ~ '^[a-z][a-z0-9-]{1,47}$',false)
        OR NOT coalesce(revision COLLATE "C" ~ '^[a-f0-9]{64}$',false) OR expected_due IS NULL OR expected_due<=0
        OR NOT coalesce(address COLLATE "C" ~ '^[A-Za-z0-9][A-Za-z0-9._:/-]{7,159}$',false)
        THEN RETURN 'invalid'; END IF;
    SELECT x.* INTO p FROM relay_hosted.referral_payouts x WHERE (x.workspace_id,x.operation_id)=(ss.workspace_id,op);
    IF FOUND THEN
        RETURN CASE WHEN (p.amount_micro_usd,p.method,p.wallet_terms->>'revision',p.wallet_terms->>'address',
            floor(extract(epoch FROM p.due_at))::bigint)=(amount,method_code,revision,address,expected_due)
            THEN 'applied' ELSE 'conflict' END;
    END IF;
    IF EXISTS (SELECT FROM relay_hosted.referral_transfers x WHERE (x.workspace_id,x.operation_id)=(ss.workspace_id,op))
        THEN RETURN 'conflict'; END IF;
    IF NOT relay_hosted.customer_effects_open(ss.scope_id) THEN RETURN 'closed'; END IF;
    stamp:=clock_timestamp();
    due:=relay_hosted.next_referral_payout(stamp);
    IF jsonb_typeof(terms) IS DISTINCT FROM 'object' OR terms->>'code' IS DISTINCT FROM method_code
        OR terms->>'revision' IS DISTINCT FROM revision OR floor(extract(epoch FROM due))::bigint<>expected_due
        THEN RETURN 'method'; END IF;
    IF NOT coalesce(
        terms->>'asset' COLLATE "C" ~ '^[A-Z][A-Z0-9]{1,11}$'
        AND terms->>'network' COLLATE "C" ~ '^[A-Za-z0-9][A-Za-z0-9 .()/_-]{0,39}$'
        AND terms->>'fee_payer' IN ('recipient','operator')
        AND terms->>'fee_micro_usd' COLLATE "C" ~ '^(0|[1-9][0-9]{0,7})$'
        AND terms->>'usd_per_asset_micro_usd' COLLATE "C" ~ '^[1-9][0-9]{0,18}$'
        AND terms->>'decimals' COLLATE "C" ~ '^(0|[1-9]|1[0-8])$',false) THEN RETURN 'invalid'; END IF;
    fee:=(terms->>'fee_micro_usd')::bigint;
    precision:=(terms->>'decimals')::smallint;
    IF fee>=50000000 OR fee%10000<>0 OR (terms->>'usd_per_asset_micro_usd')::numeric>9223372036854775807
        THEN RETURN 'invalid'; END IF;
    rate:=(terms->>'usd_per_asset_micro_usd')::bigint;
    atoms:=div((amount - CASE terms->>'fee_payer' WHEN 'recipient' THEN fee ELSE 0 END)::numeric
        * power(10::numeric,precision),rate);
    IF atoms<=0 THEN RETURN 'invalid'; END IF;
    IF EXISTS (SELECT FROM relay_hosted.referral_payouts x WHERE x.workspace_id=ss.workspace_id
        AND x.state IN ('requested','processing')) THEN RETURN 'conflict'; END IF;
    IF (SELECT t.mature-t.spent-t.reserved FROM relay_hosted.referral_totals(ss.workspace_id,stamp) t)<amount
        THEN RETURN 'balance'; END IF;
    INSERT INTO relay_hosted.referral_payouts(workspace_id,operation_id,method,wallet_terms,amount_micro_usd,
        fee_micro_usd,requested_at,due_at)
    VALUES(ss.workspace_id,op,method_code,terms || jsonb_build_object('address',address,'asset_amount_atomic',atoms::text),
        amount,fee,stamp,due);
    RETURN 'applied';
END $$;
REVOKE ALL ON FUNCTION relay_hosted.request_referral_payout(text,uuid,bytea,bytea,uuid,bigint,text,text,bigint,text,jsonb) FROM PUBLIC;

DROP FUNCTION relay_hosted.owner_referrals(text,bytea);
CREATE FUNCTION relay_hosted.owner_referrals(origin text, tag bytea, paid boolean, page_index integer) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
BEGIN
    IF relay_hosted.read_admin_overview(origin,tag) IS NULL THEN RETURN NULL; END IF;
    RETURN jsonb_build_object(
        'count',(SELECT count(*) FROM relay_hosted.referral_payouts x WHERE (x.state='paid')=paid),
        'payouts',(SELECT coalesce(jsonb_agg(p.summary ORDER BY p.priority,p.due,p.recent DESC,p.id DESC),'[]')
            FROM (SELECT relay_hosted.referral_payout_summary(x) || jsonb_build_object(
                    'workspace_id',w.id,'recipient_name',profile.display_name,'destination_ref',x.destination_ref) AS summary,
                    CASE x.state WHEN 'processing' THEN 0 WHEN 'requested' THEN 1 ELSE 2 END AS priority,
                    CASE WHEN x.state IN ('processing','requested') THEN x.due_at END AS due,
                    coalesce(x.state_changed_at,x.requested_at) AS recent,x.id
                FROM relay_hosted.referral_payouts x JOIN relay_hosted.workspaces w ON w.id=x.workspace_id
                LEFT JOIN relay_hosted.customer_profiles profile ON profile.user_id=w.owner_user_id
                WHERE (x.state='paid')=paid ORDER BY priority,due,recent DESC,x.id DESC
                LIMIT 16 OFFSET greatest(0,page_index)::bigint*16) p));
END $$;
REVOKE ALL ON FUNCTION relay_hosted.owner_referrals(text,bytea,boolean,integer) FROM PUBLIC;

DROP FUNCTION relay_hosted.change_owner_referrals(text,bytea,uuid,text,uuid,text,bigint,uuid,bytea,bigint,bigint,boolean,boolean,bigint);
CREATE FUNCTION relay_hosted.change_owner_referrals(origin text, tag bytea, op uuid, verb text, target uuid, value bigint,
    reference text, proof_credential bytea, proof_revision bigint, proof_counter bigint,
    proof_backup boolean, proof_eligible boolean, proof_deadline_ms bigint) RETURNS text
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE ss relay_hosted.admin_sessions; proof_result text; confirmed uuid; stamp timestamptz; approval uuid;
    command jsonb; prior relay_hosted.referral_owner_actions; p relay_hosted.referral_payouts;
    space uuid; invoice relay_hosted.payment_intents; sponsor uuid; free numeric; reference_key text;
BEGIN
    ss:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF ss.verifier IS NULL THEN RETURN 'denied'; END IF;
    IF op IS NULL OR op='00000000-0000-0000-0000-000000000000' OR target IS NULL
        OR (CASE verb
            WHEN 'partner' THEN value IS NULL OR value NOT IN (0,1) OR reference IS NOT NULL
            WHEN 'promo' THEN value IS NULL OR (value<>0 AND value NOT BETWEEN 700 AND 1000) OR reference IS NOT NULL
            WHEN 'risk' THEN value IS NULL OR value NOT IN (0,1) OR reference IS NOT NULL
            WHEN 'paid' THEN value IS NOT NULL OR NOT coalesce(reference COLLATE "C" ~ '^[A-Za-z0-9][A-Za-z0-9._:/-]{7,159}$',false)
                OR reference='00000000-0000-0000-0000-000000000000'
            WHEN 'start' THEN value IS NOT NULL OR reference IS NOT NULL
            WHEN 'decline' THEN value IS NOT NULL OR reference IS NOT NULL
            WHEN 'failed' THEN value IS NOT NULL OR reference IS NOT NULL
            ELSE true END) THEN RETURN 'invalid'; END IF;
    reference_key:=relay_hosted.referral_transfer_key(reference);
    command:=jsonb_build_array(verb,target,NULL,value,reference_key);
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
        ELSIF verb='paid' THEN
            PERFORM pg_advisory_xact_lock(hashtextextended(reference_key,17492));
            IF EXISTS (SELECT FROM relay_hosted.referral_payouts x WHERE x.state='paid'
                AND relay_hosted.referral_transfer_key(coalesce(x.transfer_reference,x.external_reference::text))=reference_key)
                THEN RETURN 'duplicate_reference'; END IF;
        END IF;
    ELSIF verb IN ('partner','promo') THEN
        PERFORM FROM relay_hosted.wallets w WHERE w.workspace_id=target FOR NO KEY UPDATE;
        IF NOT FOUND THEN RETURN 'missing'; END IF;
        PERFORM relay_hosted.lock_referral_account(target);
        IF verb='promo' AND value>0 AND relay_hosted.referral_level(target,
            relay_hosted.referral_volume(target,clock_timestamp()))<>1000 THEN RETURN 'conflict'; END IF;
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
            WHEN 'decline' THEN 'declined' ELSE verb END,state_changed_at=stamp,transfer_reference=reference WHERE id=target;
    END CASE;
    RETURN 'applied';
END $$;
REVOKE ALL ON FUNCTION relay_hosted.change_owner_referrals(text,bytea,uuid,text,uuid,bigint,text,bytea,bigint,bigint,boolean,boolean,bigint) FROM PUBLIC;

CREATE FUNCTION relay_hosted.referral_notice_json(e relay_hosted.referral_payout_events) RETURNS jsonb
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT jsonb_build_object('id',e.id,'referral_event',e.state,'read',e.read_at IS NOT NULL,
        'published_at_ms',floor(extract(epoch FROM e.published_at)*1000)::bigint)
$$;
REVOKE ALL ON FUNCTION relay_hosted.referral_notice_json(relay_hosted.referral_payout_events) FROM PUBLIC;

CREATE FUNCTION relay_hosted.customer_notifications(origin text, provider uuid, binding bytea, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE services jsonb; space uuid;
BEGIN
    services:=relay_hosted.customer_service_notices(origin,provider,binding,tag);
    IF services IS NULL THEN RETURN NULL; END IF;
    SELECT s.workspace_id INTO STRICT space FROM relay_hosted.customer_sessions s WHERE s.verifier=tag;
    RETURN jsonb_build_object('items', (SELECT coalesce(jsonb_agg(n ORDER BY (n->>'published_at_ms')::bigint DESC,n->>'id'),'[]')
        FROM (SELECT n FROM (
            SELECT n FROM jsonb_array_elements(services->'items') n
            UNION ALL
            SELECT relay_hosted.referral_notice_json(e) FROM relay_hosted.referral_payout_events e
                JOIN relay_hosted.referral_payouts p ON p.id=e.payout_id
                WHERE p.workspace_id=space AND e.state<>'requested' AND e.published_at>statement_timestamp()-interval '30 days'
        ) combined ORDER BY (n->>'published_at_ms')::bigint DESC,n->>'id' LIMIT 96) visible));
END $$;
REVOKE ALL ON FUNCTION relay_hosted.customer_notifications(text,uuid,bytea,bytea) FROM PUBLIC;

CREATE FUNCTION relay_hosted.read_customer_notifications(origin text, provider uuid, binding bytea, tag bytea, ids uuid[]) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE space uuid; stamp timestamptz; referral_ids uuid[]; service_ids uuid[]; outcome text;
BEGIN
    IF cardinality(ids) NOT BETWEEN 1 AND 96 OR array_position(ids,NULL) IS NOT NULL
        OR (SELECT count(DISTINCT id) FROM unnest(ids) id)<>cardinality(ids) THEN RETURN 'invalid'; END IF;
    PERFORM FROM relay_hosted.service_control s JOIN relay_hosted.installations i ON i.id=s.installation_id
        WHERE i.singleton AND i.public_origin=origin FOR SHARE OF s;
    SELECT a.workspace_id INTO space FROM relay_hosted.customer_account(origin,provider,binding,tag) a;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    stamp:=clock_timestamp();
    SELECT ARRAY(SELECT e.id FROM relay_hosted.referral_payout_events e
        JOIN relay_hosted.referral_payouts p ON p.id=e.payout_id
        WHERE p.workspace_id=space AND e.id=ANY(ids) AND e.state<>'requested'
            AND e.published_at>stamp-interval '30 days' ORDER BY e.id FOR UPDATE OF e) INTO referral_ids;
    SELECT ARRAY(SELECT id FROM unnest(ids) id WHERE id<>ALL(referral_ids)) INTO service_ids;
    IF cardinality(service_ids)>0 THEN
        outcome:=relay_hosted.read_service_notices(origin,provider,binding,tag,service_ids);
        IF outcome<>'applied' THEN RETURN outcome; END IF;
    END IF;
    UPDATE relay_hosted.referral_payout_events SET read_at=stamp WHERE id=ANY(referral_ids) AND read_at IS NULL;
    RETURN 'applied';
END $$;
REVOKE ALL ON FUNCTION relay_hosted.read_customer_notifications(text,uuid,bytea,bytea,uuid[]) FROM PUBLIC;

CREATE FUNCTION relay_hosted.owner_referral_notices(origin text, tag bytea) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
BEGIN
    IF (relay_hosted.owner_passkey_session(origin,tag)).verifier IS NULL THEN RETURN NULL; END IF;
    RETURN jsonb_build_object('items',(SELECT coalesce(jsonb_agg(relay_hosted.referral_notice_json(e)
        ORDER BY e.published_at DESC,e.id DESC),'[]') FROM
        (SELECT * FROM relay_hosted.referral_payout_events x WHERE x.state='requested'
            AND x.published_at>statement_timestamp()-interval '30 days'
            ORDER BY x.published_at DESC,x.id DESC LIMIT 96) e));
END $$;
REVOKE ALL ON FUNCTION relay_hosted.owner_referral_notices(text,bytea) FROM PUBLIC;

CREATE FUNCTION relay_hosted.read_owner_referral_notices(origin text, tag bytea, ids uuid[]) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE stamp timestamptz; matched integer;
BEGIN
    IF (relay_hosted.lock_owner_payment_session(origin,tag)).verifier IS NULL THEN RETURN 'denied'; END IF;
    IF cardinality(ids) NOT BETWEEN 1 AND 96 OR array_position(ids,NULL) IS NOT NULL THEN RETURN 'invalid'; END IF;
    stamp:=clock_timestamp();
    SELECT count(*) INTO matched FROM (
        SELECT e.id FROM relay_hosted.referral_payout_events e WHERE e.id=ANY(ids) AND e.state='requested'
            AND e.published_at>stamp-interval '30 days' ORDER BY e.id FOR UPDATE) own;
    IF matched<>cardinality(ids) THEN RETURN 'missing'; END IF;
    UPDATE relay_hosted.referral_payout_events SET read_at=stamp WHERE id=ANY(ids) AND read_at IS NULL;
    RETURN 'applied';
END $$;
REVOKE ALL ON FUNCTION relay_hosted.read_owner_referral_notices(text,bytea,uuid[]) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.prune_service_notices() RETURNS void
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
BEGIN
    DELETE FROM relay_hosted.service_notices WHERE id IN (
        SELECT id FROM relay_hosted.service_notices WHERE published_at IS NOT NULL AND expires_at<=statement_timestamp()
        ORDER BY expires_at,id LIMIT 32 FOR UPDATE SKIP LOCKED);
    DELETE FROM relay_hosted.service_notice_operations WHERE operation_id IN (
        SELECT operation_id FROM relay_hosted.service_notice_operations WHERE applied_at<=statement_timestamp()-interval '720 hours'
        ORDER BY applied_at,operation_id LIMIT 128 FOR UPDATE SKIP LOCKED);
    DELETE FROM relay_hosted.referral_payout_events WHERE id IN (
        SELECT id FROM relay_hosted.referral_payout_events WHERE published_at<=statement_timestamp()-interval '30 days'
        ORDER BY published_at,id LIMIT 128 FOR UPDATE SKIP LOCKED);
END $$;
