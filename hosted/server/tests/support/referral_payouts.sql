CREATE FUNCTION pg_temp.owner_referral(origin text,tag bytea,op uuid,verb text,target uuid,
    amount bigint DEFAULT NULL,reference text DEFAULT NULL)
RETURNS text LANGUAGE plpgsql AS $$
DECLARE revision bigint; result text;
BEGIN
    SELECT c.revision INTO STRICT revision FROM relay_hosted.admin_credentials c;
    SET LOCAL ROLE fixture_runtime;
    result:=relay_hosted.change_owner_referrals(origin,tag,op,verb,target,amount,reference,
        '\x42',revision,0,false,false,(extract(epoch FROM clock_timestamp())*1000)::bigint+120000);
    RESET ROLE;
    RETURN result;
END $$;

DO $$
DECLARE origin text; provider uuid; sponsor uuid; live uuid; due bigint;
    binding bytea:=decode(repeat('11',32),'hex'); token bytea:=decode(repeat('44',32),'hex');
    foreign_token bytea:=decode(repeat('55',32),'hex'); admin_tag bytea:=decode(repeat('aa',32),'hex');
    revision text:=repeat('a',64); revision_changed text:=repeat('b',64); code text:='usdt-tron';
    address text:='TDp4x8kCJ6aHz8wnqZgkaVQAm2ajH1og3L'; terms jsonb; snapshot jsonb;
    old_reference uuid:=gen_random_uuid(); reference text:=repeat('aB',32); legacy_paid uuid;
    op uuid; payout uuid; request uuid; transfer uuid; summary jsonb; inbox jsonb;
    requested_notice uuid; processing_notice uuid; paid_notice uuid; service_notice uuid:=gen_random_uuid();
    owner_seen timestamptz;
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

    INSERT INTO relay_hosted.referral_payouts(workspace_id,operation_id,method,destination_ref,amount_micro_usd,
        fee_micro_usd,requested_at,due_at,state,external_reference)
    SELECT workspace_id,gen_random_uuid(),'card',gen_random_uuid(),50000000,1000000,
        now()-interval '10 days',now()-interval '7 days','paid',old_reference
        FROM relay_hosted.customer_sessions WHERE verifier=foreign_token
    RETURNING id INTO legacy_paid;
    INSERT INTO relay_hosted.customer_profiles(user_id,display_name)
    SELECT user_id,'Fixture recipient' FROM relay_hosted.customer_sessions WHERE verifier=token;
    INSERT INTO relay_hosted.service_notices(id,revision,title,message,updated_at,published_at,expires_at,scope_id,recipient_count)
    SELECT service_notice,1,'Fixture title','Fixture message',now(),now(),now()+interval '1 day',scope_id,1
    FROM relay_hosted.customer_sessions WHERE verifier=token;
    INSERT INTO relay_hosted.service_notice_inbox(notice_id,workspace_id,user_id)
    SELECT service_notice,workspace_id,user_id FROM relay_hosted.customer_sessions WHERE verifier=token;

    due:=(relay_hosted.read_customer_referrals(origin,provider,binding,token,500)->>'next_payout_at_s')::bigint;
    terms:=jsonb_build_object('code',code,'asset','USDT','network','Tron (TRC20)','decimals',6,
        'usd_per_asset_micro_usd','1000000','fee_micro_usd','3000000','fee_payer','recipient','revision',revision);
    SET LOCAL ROLE fixture_runtime;
    ASSERT relay_hosted.redeem_customer_referral(origin,provider,binding,token,gen_random_uuid(),50000000,'usdt',0,due)='invalid';
    ASSERT relay_hosted.request_referral_payout(origin,provider,binding,token,gen_random_uuid(),49990000,code,revision,due,address,terms)='invalid';
    ASSERT relay_hosted.request_referral_payout(origin,provider,binding,token,gen_random_uuid(),50000000,code,revision_changed,due,address,terms)='method';
    ASSERT relay_hosted.request_referral_payout(origin,provider,binding,token,gen_random_uuid(),50000000,code,revision,due+1,address,terms)='method';
    ASSERT relay_hosted.request_referral_payout(origin,provider,binding,token,gen_random_uuid(),50000000,code,revision,due,'abc',terms)='invalid';
    ASSERT relay_hosted.request_referral_payout(origin,provider,binding,token,gen_random_uuid(),50000000,code,revision,due,address,NULL)='method';
    ASSERT relay_hosted.request_referral_payout(origin,provider,binding,token,transfer,50000000,code,revision,due,address,terms)='conflict';
    ASSERT relay_hosted.owner_referrals(origin,token,false,0) IS NULL;
    ASSERT relay_hosted.owner_referrals(origin,admin_tag,true,0)->'payouts'->0->>'id'=legacy_paid::text;
    ASSERT relay_hosted.owner_referrals(origin,admin_tag,true,0)->'payouts'->0->'wallet'='null'::jsonb;
    RESET ROLE;

    FOR round IN 1..3 LOOP
        request:=gen_random_uuid();
        IF round=2 THEN
            revision:=revision_changed;
            terms:=terms || jsonb_build_object('fee_payer','operator','revision',revision);
        ELSIF round=3 THEN
            revision:=repeat('c',64);
            terms:=terms || jsonb_build_object('usd_per_asset_micro_usd','1000003','revision',revision);
        END IF;
        SET LOCAL ROLE fixture_runtime;
        ASSERT relay_hosted.request_referral_payout(origin,provider,binding,token,request,50000000,code,revision,due,address,terms)='applied';
        ASSERT relay_hosted.request_referral_payout(origin,provider,binding,token,request,50000000,code,revision,due,address,NULL)='applied',
            'retry after the method changes or is disabled';
        ASSERT relay_hosted.request_referral_payout(origin,provider,binding,token,request,50000000,code,revision,due,address||'X',terms)='conflict';
        ASSERT relay_hosted.request_referral_payout(origin,provider,binding,token,gen_random_uuid(),50000000,code,revision,due,address,terms)='conflict';
        summary:=relay_hosted.read_customer_referrals(origin,provider,binding,token,500);
        ASSERT summary->>'available_micro_usd'='10000000' AND summary->>'reserved_micro_usd'='50000000';
        snapshot:=summary->'payouts'->0->'wallet';
        ASSERT snapshot->>'address'=address AND snapshot->>'network'='Tron (TRC20)' AND snapshot->>'fee_payer'=terms->>'fee_payer';
        ASSERT snapshot->>'asset_amount_atomic'=CASE round WHEN 1 THEN '47000000' WHEN 2 THEN '50000000' ELSE '49999850' END;
        ASSERT relay_hosted.owner_referrals(origin,admin_tag,false,0)->'payouts'->0->>'recipient_name'='Fixture recipient';
        ASSERT relay_hosted.owner_referrals(origin,admin_tag,false,0)->'payouts'->0->'wallet'=snapshot;
        ASSERT relay_hosted.owner_referrals(origin,admin_tag,false,1)->'payouts'='[]'::jsonb;
        ASSERT NOT (relay_hosted.read_customer_referrals(origin,provider,binding,foreign_token,500)::text LIKE '%'||address||'%');
        ASSERT relay_hosted.redeem_customer_referral(origin,provider,binding,token,gen_random_uuid(),11000000,'api',0,0)='balance';
        RESET ROLE;
        SELECT id INTO STRICT payout FROM relay_hosted.referral_payouts WHERE operation_id=request;
        SELECT id INTO STRICT requested_notice FROM relay_hosted.referral_payout_events WHERE payout_id=payout AND state='requested';
        SELECT last_seen_at INTO STRICT owner_seen FROM relay_hosted.admin_sessions WHERE verifier=admin_tag;
        SET LOCAL ROLE fixture_runtime;
        inbox:=relay_hosted.owner_referral_notices(origin,admin_tag);
        ASSERT jsonb_array_length(inbox->'items')=round, 'request replays do not create another notification';
        ASSERT NOT (inbox::text LIKE '%'||address||'%');
        ASSERT relay_hosted.owner_referral_notices(origin,token) IS NULL;
        ASSERT relay_hosted.read_customer_notifications(origin,provider,binding,token,ARRAY[requested_notice])='missing';
        ASSERT relay_hosted.read_owner_referral_notices(origin,admin_tag,ARRAY[requested_notice])='applied';
        RESET ROLE;
        ASSERT (SELECT last_seen_at FROM relay_hosted.admin_sessions WHERE verifier=admin_tag)=owner_seen, 'inbox does not extend idle session';
        BEGIN
            UPDATE relay_hosted.referral_payouts SET wallet_terms=wallet_terms || '{"address":"fixtureDeleted"}' WHERE id=payout;
            RAISE EXCEPTION 'wallet terms must be immutable';
        EXCEPTION WHEN check_violation THEN NULL;
        END;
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
            ASSERT pg_temp.owner_referral(origin,admin_tag,op,'start',payout)='applied';
            SELECT id INTO STRICT processing_notice FROM relay_hosted.referral_payout_events WHERE payout_id=payout AND state='processing';
            SET LOCAL ROLE fixture_runtime;
            ASSERT relay_hosted.customer_notifications(origin,provider,binding,token)->'items'
                @>jsonb_build_array(jsonb_build_object('id',processing_notice,'referral_event','processing','read',false));
            ASSERT NOT (relay_hosted.customer_notifications(origin,provider,binding,foreign_token)::text LIKE '%'||processing_notice::text||'%');
            ASSERT relay_hosted.read_customer_notifications(origin,provider,binding,foreign_token,ARRAY[processing_notice])='missing';
            ASSERT relay_hosted.read_customer_notifications(origin,provider,binding,token,ARRAY[processing_notice,requested_notice])='missing';
            ASSERT relay_hosted.read_customer_notifications(origin,provider,binding,token,ARRAY[processing_notice,service_notice])='applied';
            ASSERT relay_hosted.read_owner_referral_notices(origin,admin_tag,ARRAY[processing_notice])='missing';
            RESET ROLE;
            ASSERT (SELECT read_at IS NOT NULL FROM relay_hosted.referral_payout_events WHERE id=processing_notice);
            ASSERT (SELECT read_at IS NOT NULL FROM relay_hosted.service_notice_inbox WHERE notice_id=service_notice);
            op:=gen_random_uuid();
            IF round=2 THEN
                ASSERT pg_temp.owner_referral(origin,admin_tag,op,'failed',payout)='applied';
            ELSE
                ASSERT pg_temp.owner_referral(origin,admin_tag,op,'paid',payout,NULL,old_reference::text)='duplicate_reference';
                ASSERT pg_temp.owner_referral(origin,admin_tag,op,'paid',payout,NULL,'0x'||reference)='applied';
                ASSERT pg_temp.owner_referral(origin,admin_tag,op,'paid',payout,NULL,lower(reference))='applied';
                ASSERT pg_temp.owner_referral(origin,admin_tag,op,'paid',payout,NULL,gen_random_uuid()::text)='conflict';
                SELECT id INTO STRICT paid_notice FROM relay_hosted.referral_payout_events WHERE payout_id=payout AND state='paid';
                summary:=relay_hosted.owner_referrals(origin,admin_tag,true,0);
                ASSERT summary->>'count'='2' AND summary->'payouts'->0->>'external_reference'='0x'||reference;
                ASSERT relay_hosted.owner_referrals(origin,admin_tag,false,0)->>'count'='2';
            END IF;
        END IF;
    END LOOP;
    inbox:=relay_hosted.customer_notifications(origin,provider,binding,token);
    ASSERT jsonb_array_length(inbox->'items')=6 AND NOT (inbox::text LIKE '%'||address||'%');
    ASSERT inbox->'items' @> jsonb_build_array(jsonb_build_object('id',paid_notice,'referral_event','paid','read',false),
        '{"referral_event":"declined"}'::jsonb,'{"referral_event":"failed"}'::jsonb);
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
    ASSERT pg_temp.owner_referral(origin,admin_tag,gen_random_uuid(),'partner',sponsor,1)='applied';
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
    SELECT c.revision INTO STRICT proof_revision FROM relay_hosted.admin_credentials c;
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
