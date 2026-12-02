CREATE FUNCTION pg_temp.owner_referral(origin text,tag bytea,op uuid,verb text,target uuid DEFAULT NULL,
    method text DEFAULT NULL,amount bigint DEFAULT NULL,destination uuid DEFAULT NULL)
RETURNS text LANGUAGE plpgsql AS $$
DECLARE revision bigint; result text;
BEGIN
    SELECT c.revision INTO STRICT revision FROM relay_hosted.admin_credentials c;
    SET LOCAL ROLE fixture_runtime;
    result:=relay_hosted.change_owner_referrals(origin,tag,op,verb,target,method,amount,destination,
        '\x42',revision,0,false,false,(extract(epoch FROM clock_timestamp())*1000)::bigint+120000);
    RESET ROLE;
    RETURN result;
END $$;

DO $$
DECLARE origin text; provider uuid; sponsor uuid; live uuid; due bigint; reference uuid:=gen_random_uuid();
    binding bytea:=decode(repeat('11',32),'hex'); token bytea:=decode(repeat('44',32),'hex');
    admin_tag bytea:=decode(repeat('aa',32),'hex'); op uuid; payout uuid; request uuid; transfer uuid; summary jsonb;
    refundable uuid; refund uuid; proof_revision bigint; wallet_available bigint; verdict text;
BEGIN
    SELECT public_origin INTO STRICT origin FROM relay_hosted.installations;
    SELECT id INTO STRICT provider FROM relay_hosted.identity_providers;
    SELECT workspace_id INTO STRICT sponsor FROM relay_hosted.customer_sessions WHERE verifier=token;
    SELECT id INTO STRICT live FROM relay_hosted.merchant_bindings WHERE environment='live';
    SELECT operation_id INTO STRICT transfer FROM relay_hosted.referral_transfers WHERE workspace_id=sponsor;
    ASSERT relay_hosted.redeem_customer_referral(origin,provider,binding,token,transfer,71000000,'api',0,0)='conflict';
    ASSERT (SELECT available FROM relay_hosted.referral_api_balances WHERE workspace_id=sponsor)=70000000;
    ASSERT (SELECT count(*) FROM relay_hosted.journal_transactions WHERE workspace_id=sponsor
        AND operation_kind='referral_transfer')=1;

    due:=(relay_hosted.read_customer_referrals(origin,provider,binding,token,500)->>'next_payout_at_s')::bigint;
    ASSERT relay_hosted.redeem_customer_referral(origin,provider,binding,token,gen_random_uuid(),50000000,'usdt',0,due)='method';
    ASSERT pg_temp.owner_referral(origin,admin_tag,gen_random_uuid(),'method',NULL,'usdt',1000000)='applied';
    ASSERT pg_temp.owner_referral(origin,admin_tag,gen_random_uuid(),'destination',sponsor,'usdt',NULL,gen_random_uuid())='applied';
    ASSERT relay_hosted.owner_referrals(origin,admin_tag)->'methods'->0->>'fee_micro_usd'='1000000';
    SET LOCAL ROLE fixture_runtime;
    ASSERT relay_hosted.redeem_customer_referral(origin,provider,binding,token,gen_random_uuid(),49990000,'usdt',1000000,due)='invalid';
    ASSERT relay_hosted.redeem_customer_referral(origin,provider,binding,token,gen_random_uuid(),50000000,'usdt',0,due)='method';
    ASSERT relay_hosted.redeem_customer_referral(origin,provider,binding,token,gen_random_uuid(),50000000,'usdt',1000000,due+1)='method';
    RESET ROLE;

    FOR round IN 1..3 LOOP
        request:=gen_random_uuid();
        SET LOCAL ROLE fixture_runtime;
        ASSERT relay_hosted.redeem_customer_referral(origin,provider,binding,token,request,50000000,'usdt',1000000,due)='applied';
        ASSERT relay_hosted.redeem_customer_referral(origin,provider,binding,token,request,50000000,'usdt',1000000,due)='applied';
        summary:=relay_hosted.read_customer_referrals(origin,provider,binding,token,500);
        ASSERT summary->>'available_micro_usd'='10000000' AND summary->>'reserved_micro_usd'='50000000';
        ASSERT relay_hosted.redeem_customer_referral(origin,provider,binding,token,gen_random_uuid(),11000000,'api',0,0)='balance';
        RESET ROLE;
        SELECT id INTO STRICT payout FROM relay_hosted.referral_payouts WHERE operation_id=request;
        op:=gen_random_uuid();
        ASSERT pg_temp.owner_referral(origin,admin_tag,op,'start',payout)='not_due';
        IF round=1 THEN
            ASSERT pg_temp.owner_referral(origin,admin_tag,op,'decline',payout)='applied';
            ASSERT pg_temp.owner_referral(origin,admin_tag,op,'decline',payout)='applied', 'owner replay without a new debit';
        ELSE
            ALTER TABLE relay_hosted.referral_payouts DISABLE TRIGGER fixed_referral_payout;
            UPDATE relay_hosted.referral_payouts SET due_at=now()-interval '1 hour',requested_at=now()-interval '2 hours'
                WHERE id=payout;
            ALTER TABLE relay_hosted.referral_payouts ENABLE TRIGGER fixed_referral_payout;
            IF round=2 THEN
                SET LOCAL ROLE fixture_payment;
                ASSERT relay_hosted.record_referral_payment_evidence(live,'dispute-after-request','second',1,true,0);
                RESET ROLE;
                ASSERT pg_temp.owner_referral(origin,admin_tag,op,'start',payout)='balance', 'recheck reserve after dispute';
                SET LOCAL ROLE fixture_payment;
                ASSERT relay_hosted.record_referral_payment_evidence(live,'dispute-cleared','second',2,false,0);
                RESET ROLE;
            END IF;
            ASSERT pg_temp.owner_referral(origin,admin_tag,op,'start',payout)='applied';
            op:=gen_random_uuid();
            IF round=2 THEN
                ASSERT pg_temp.owner_referral(origin,admin_tag,op,'failed',payout)='applied';
            ELSE
                ASSERT pg_temp.owner_referral(origin,admin_tag,op,'paid',payout,NULL,NULL,reference)='applied';
                ASSERT pg_temp.owner_referral(origin,admin_tag,op,'paid',payout,NULL,NULL,reference)='applied';
                ASSERT pg_temp.owner_referral(origin,admin_tag,op,'paid',payout,NULL,NULL,gen_random_uuid())='conflict';
            END IF;
        END IF;
    END LOOP;
    summary:=relay_hosted.read_customer_referrals(origin,provider,binding,token,500);
    ASSERT summary->>'paid_micro_usd'='50000000' AND summary->>'available_micro_usd'='10000000';

    SELECT available_micro_usd INTO STRICT wallet_available FROM relay_hosted.wallets WHERE workspace_id=sponsor;
    SET LOCAL ROLE fixture_payment;
    ASSERT relay_hosted.record_referral_payment_evidence(live,'loss-after-payout','second',3,false,1491000000);
    RESET ROLE;
    summary:=relay_hosted.read_customer_referrals(origin,provider,binding,token,500);
    ASSERT summary->>'available_micro_usd'='0' AND summary->>'reward_bps'='700'
        AND summary->>'offset_due_micro_usd'='94370000', 'reversal affects future rewards';
    ASSERT (SELECT available_micro_usd FROM relay_hosted.wallets WHERE workspace_id=sponsor)=wallet_available,
        'no debit to the customer wallet after a partner payout';
    ASSERT pg_temp.owner_referral(origin,admin_tag,gen_random_uuid(),'partner',sponsor,NULL,1)='applied';
    ASSERT relay_hosted.read_customer_referrals(origin,provider,binding,token,500)->>'reward_bps'='1000';

    -- A payment can be refundable even after its cash balance was spent.
    -- The transferred API credit must not fund a cash refund on that payment.
    INSERT INTO relay_hosted.payment_intents(workspace_id,operation_id,quote_id,merchant_binding_id,
        merchant_reference,quoted_currency,quoted_amount_minor,credit_micro_usd)
    VALUES(sponsor,gen_random_uuid(),gen_random_uuid(),live,'cash-refund','USD',500,5000000)
    RETURNING id INTO refundable;
    PERFORM relay_hosted.post_verified_payment(live,'cash-refund','cash-refund','USD',500);
    UPDATE relay_hosted.wallets SET available_micro_usd=available_micro_usd-1000000 WHERE workspace_id=sponsor;
    INSERT INTO relay_hosted.payment_refunds(workspace_id,payment_id,merchant_binding_id,request_operation,amount_micro_usd)
    VALUES(sponsor,refundable,live,gen_random_uuid(),5000000) RETURNING id INTO refund;
    SELECT revision INTO STRICT proof_revision FROM relay_hosted.admin_credentials;
    BEGIN
        SET LOCAL ROLE fixture_runtime;
        SELECT relay_hosted.review_payment_refund(origin,admin_tag,refund,gen_random_uuid(),'requested','approve',
            '\x42',proof_revision,0,false,false,(extract(epoch FROM clock_timestamp())*1000)::bigint+120000) INTO verdict;
        RAISE EXCEPTION 'refund guard did not reject the credit: %',verdict;
    EXCEPTION WHEN SQLSTATE 'RH004' THEN NULL;
    END;
    ASSERT (SELECT state FROM relay_hosted.payment_refunds WHERE id=refund)='requested';
    ASSERT (SELECT available FROM relay_hosted.referral_api_balances WHERE workspace_id=sponsor)=wallet_available;
END $$;
