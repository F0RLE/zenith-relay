CREATE FUNCTION pg_temp.top_up(space uuid, merchant uuid, label text, amount bigint)
RETURNS uuid LANGUAGE plpgsql AS $$
DECLARE invoice uuid;
BEGIN
    INSERT INTO relay_hosted.payment_intents(workspace_id,operation_id,quote_id,merchant_binding_id,
        merchant_reference,quoted_currency,quoted_amount_minor,credit_micro_usd)
    VALUES(space,gen_random_uuid(),gen_random_uuid(),merchant,label,'USD',amount/10000,amount)
    RETURNING id INTO invoice;
    SET LOCAL ROLE fixture_payment;
    ASSERT relay_hosted.post_verified_payment(merchant,label,label,'USD',amount/10000) IS NOT NULL;
    ASSERT relay_hosted.post_verified_payment(merchant,label,label,'USD',amount/10000) IS NOT NULL;
    RESET ROLE;
    RETURN invoice;
END $$;

DO $$
DECLARE origin text; owner_id uuid:=gen_random_uuid(); provider uuid:=gen_random_uuid(); scope uuid:=gen_random_uuid();
    instance uuid:=gen_random_uuid(); deadline bigint:=floor(extract(epoch FROM clock_timestamp())*1000)::bigint+120000;
    binding bytea:=decode(repeat('11',32),'hex'); sponsor_session bytea:=decode(repeat('44',32),'hex');
    b bytea:=decode(repeat('55',32),'hex'); c bytea:=decode(repeat('66',32),'hex');
    d bytea:=decode(repeat('77',32),'hex'); e bytea:=decode(repeat('88',32),'hex');
    f bytea:=decode(repeat('99',32),'hex'); person bytea; token bytea; idx integer:=0;
    sponsor uuid; guest uuid; manual uuid; no_invite uuid; paid uuid; promo_guest uuid;
    code uuid; other_code uuid; promo uuid; live uuid; sandbox uuid; test_method uuid; invoice uuid; small uuid; first uuid;
    admin_tag bytea:=decode(repeat('aa',32),'hex'); result jsonb;
BEGIN
    SELECT public_origin INTO STRICT origin FROM relay_hosted.installations;
    PERFORM relay_hosted.bind_first_owner((SELECT id FROM relay_hosted.installations),1,origin,owner_id,'\x42',
        '{"cred":{"counter":0,"backup_state":false,"backup_eligible":false}}',deadline);
    INSERT INTO relay_hosted.identity_providers VALUES(provider,'https://identity.example','fixture',binding);
    INSERT INTO relay_hosted.configuration_revisions
        (id,revision,expected_revision,mode,reason_code,actor_id,provider_id,candidate_ids,created_at,expires_at)
    VALUES(scope,2,1,'qualification','verify_customer_access',owner_id,provider,
        ARRAY[gen_random_uuid(),gen_random_uuid()],now(),now()+interval '30 minutes');
    UPDATE relay_hosted.service_control SET mode='qualification',revision=2,qualification_scope_ref=scope;
    PERFORM relay_hosted.insert_owner_session(owner_id,'\x42',(SELECT authorization_epoch FROM relay_hosted.installations),
        1,admin_tag,clock_timestamp());
    ASSERT (relay_hosted.lock_owner_payment_session(origin,admin_tag)).user_id=owner_id;

    FOREACH token IN ARRAY ARRAY[sponsor_session,b,c,d,e] LOOP
        idx:=idx+1; person:=decode(repeat(lpad(idx::text,2,'0'),32),'hex');
        INSERT INTO relay_hosted.qualification_subjects(scope_id,subject_digest) VALUES(scope,person);
        SET LOCAL ROLE fixture_runtime;
        ASSERT (SELECT r.result FROM relay_hosted.finish_customer_login(origin,provider,'https://identity.example','fixture',
            binding,person,2,deadline,token,instance,false,CASE WHEN token IN (b,c) THEN code END,500) r)='signed_in';
        IF token=sponsor_session THEN code:=(relay_hosted.read_customer_referrals(origin,provider,binding,token,500)->>'code')::uuid; END IF;
        RESET ROLE;
    END LOOP;
    SELECT workspace_id INTO STRICT sponsor FROM relay_hosted.customer_sessions WHERE verifier=sponsor_session;
    SELECT workspace_id INTO STRICT guest FROM relay_hosted.customer_sessions WHERE verifier=b;
    SELECT workspace_id INTO STRICT manual FROM relay_hosted.customer_sessions WHERE verifier=c;
    SELECT workspace_id INTO STRICT no_invite FROM relay_hosted.customer_sessions WHERE verifier=d;
    SELECT workspace_id INTO STRICT paid FROM relay_hosted.customer_sessions WHERE verifier=e;
    UPDATE relay_hosted.referral_program SET starts_at=now()-interval '48 hours';

    INSERT INTO relay_hosted.merchant_bindings(provider_id,environment,merchant_identity)
        VALUES('fixture','live','synthetic') RETURNING id INTO live;
    INSERT INTO relay_hosted.merchant_bindings(provider_id,environment,merchant_identity)
        VALUES('fixture','sandbox','synthetic') RETURNING id INTO sandbox;
    INSERT INTO relay_hosted.checkout_methods(merchant_binding_id,method_code,label,position,min_credit_minor,max_credit_minor,fee_minor)
        VALUES(sandbox,'fixture','Test checkout',0,500,100000,0) RETURNING id INTO test_method;
    PERFORM pg_temp.top_up(paid,live,'without-invite',5000000);
    PERFORM pg_temp.top_up(manual,sandbox,'sandbox-first',100000000);

    SET LOCAL ROLE fixture_runtime;
    other_code:=(relay_hosted.read_customer_referrals(origin,provider,binding,c,500)->>'code')::uuid;
    FOREACH idx IN ARRAY ARRAY[2,4,5] LOOP
        person:=decode(repeat(lpad(idx::text,2,'0'),32),'hex');
        ASSERT (SELECT r.result FROM relay_hosted.finish_customer_login(origin,provider,'https://identity.example','fixture',
            binding,person,2,deadline,sha256(person),instance,false,CASE WHEN idx=2 THEN other_code ELSE code END,500) r)='signed_in';
    END LOOP;
    ASSERT relay_hosted.read_customer_referrals(origin,provider,binding,b,500)->'welcome'->>'bonus_bps'='500';
    ASSERT (SELECT q.outcome='ready' AND q.payload->>'welcome_bonus_micro_usd'='0'
        FROM relay_hosted.quote_checkout(origin,provider,binding,b,test_method,15000000) q), 'no sandbox bonus quote';
    RESET ROLE;
    ASSERT relay_hosted.read_customer_referrals(origin,provider,binding,sponsor_session,500)->>'invited'='2';
    ASSERT (SELECT inviter_workspace_id FROM relay_hosted.customer_referrals WHERE invited_workspace_id=guest)=sponsor;
    ASSERT (SELECT inviter_workspace_id FROM relay_hosted.customer_referrals WHERE invited_workspace_id=manual)=sponsor;
    ASSERT NOT EXISTS (SELECT FROM relay_hosted.customer_referrals WHERE invited_workspace_id IN (no_invite,paid)),
        'an existing workspace cannot add an invitation, even without a live payment';
    ASSERT to_regprocedure('relay_hosted.claim_customer_referral(text,uuid,bytea,bytea,uuid,integer)') IS NULL;
    ASSERT NOT has_function_privilege('fixture_runtime','relay_hosted.attribute_customer_referral(uuid,uuid,integer)','EXECUTE');

    PERFORM pg_temp.top_up(guest,sandbox,'sandbox',100000000);
    small:=pg_temp.top_up(guest,live,'small',5000000);
    ASSERT (SELECT welcome_bps FROM relay_hosted.referral_payments WHERE payment_id=small)=0;
    first:=pg_temp.top_up(guest,live,'first',495000000);
    ASSERT (SELECT reward_bps FROM relay_hosted.referral_payments WHERE payment_id=first)=500;
    ASSERT (SELECT available FROM relay_hosted.referral_api_balances WHERE workspace_id=guest)=15000000;
    ASSERT (SELECT count(*) FROM relay_hosted.referral_payments)=2, 'duplicates and sandbox do not accrue';
    result:=relay_hosted.read_customer_referrals(origin,provider,binding,sponsor_session,500);
    ASSERT result->>'pending_micro_usd'='25000000' AND result->>'available_micro_usd'='0';
    ASSERT relay_hosted.redeem_customer_referral(origin,provider,binding,sponsor_session,gen_random_uuid(),1,'api',0,0)='balance';

    -- Advance only the test fixture's clock for already confirmed payments.
    ALTER TABLE relay_hosted.referral_payments DISABLE TRIGGER immutable_referral_payment;
    UPDATE relay_hosted.referral_payments SET releases_at=now()-interval '1 hour';
    ALTER TABLE relay_hosted.referral_payments ENABLE TRIGGER immutable_referral_payment;
    result:=relay_hosted.read_customer_referrals(origin,provider,binding,sponsor_session,500);
    ASSERT result->>'volume_micro_usd'='500000000' AND result->>'reward_bps'='700';
    invoice:=pg_temp.top_up(manual,live,'adjusted',100000000);
    ASSERT (SELECT reward_bps FROM relay_hosted.referral_payments WHERE payment_id=invoice)=700;
    ASSERT (SELECT available FROM relay_hosted.referral_api_balances WHERE workspace_id=manual)=5000000;
    ASSERT (SELECT welcome_bps FROM relay_hosted.referral_payments WHERE payment_id=invoice)=500;

    SET LOCAL ROLE fixture_payment;
    ASSERT relay_hosted.record_referral_payment_evidence(live,'1901','adjusted',1,true,0), 'dispute';
    RESET ROLE;
    ASSERT (SELECT available FROM relay_hosted.referral_api_balances WHERE workspace_id=manual)=0;
    ASSERT (SELECT frozen FROM relay_hosted.referral_posted_payments(sponsor) WHERE payment_id=invoice);
    SET LOCAL ROLE fixture_payment;
    ASSERT relay_hosted.record_referral_payment_evidence(live,'1902','adjusted',2,false,40000000);
    ASSERT relay_hosted.record_referral_payment_evidence(live,'1902','adjusted',2,false,40000000), 'verified evidence retry';
    ASSERT NOT relay_hosted.record_referral_payment_evidence(live,'1902','adjusted',2,false,0);
    ASSERT NOT relay_hosted.record_referral_payment_evidence(live,'1903','adjusted',1,false,0), 'stale revision';
    RESET ROLE;
    ASSERT (SELECT reward FROM relay_hosted.referral_posted_payments(sponsor) WHERE payment_id=invoice)=4200000;
    ASSERT (SELECT available FROM relay_hosted.referral_api_balances WHERE workspace_id=manual)=3000000;
    SET LOCAL ROLE fixture_payment;
    ASSERT relay_hosted.record_referral_payment_evidence(live,'1904','adjusted',3,false,91000000);
    RESET ROLE;
    ASSERT (SELECT available FROM relay_hosted.referral_api_balances WHERE workspace_id=manual)=0, 'net below $10';
    ASSERT (SELECT reward FROM relay_hosted.referral_posted_payments(sponsor) WHERE payment_id=invoice)=630000;

    invoice:=pg_temp.top_up(manual,live,'second',1491000000);
    ASSERT (SELECT welcome_bps FROM relay_hosted.referral_payments WHERE payment_id=invoice)=0, 'one welcome credit even after refund';
    ASSERT (SELECT reward_bps FROM relay_hosted.referral_payments WHERE payment_id=invoice)=700;
    ALTER TABLE relay_hosted.referral_payments DISABLE TRIGGER immutable_referral_payment;
    UPDATE relay_hosted.referral_payments SET releases_at=now()-interval '1 hour';
    ALTER TABLE relay_hosted.referral_payments ENABLE TRIGGER immutable_referral_payment;
    result:=relay_hosted.read_customer_referrals(origin,provider,binding,sponsor_session,500);
    ASSERT result->>'volume_micro_usd'='2000000000' AND result->>'reward_bps'='1000';
    ASSERT result->>'available_micro_usd'='130000000';

    SET LOCAL ROLE fixture_runtime;
    ASSERT relay_hosted.change_owner_referrals(origin,admin_tag,gen_random_uuid(),'promo',sponsor,NULL,800,NULL,
        NULL,NULL,NULL,NULL,NULL,NULL)='fresh_required';
    ASSERT relay_hosted.change_owner_referrals(origin,admin_tag,gen_random_uuid(),'promo',sponsor,NULL,800,NULL,
        '\x42',1,0,false,false,deadline)='applied';
    promo:=(relay_hosted.read_customer_referrals(origin,provider,binding,sponsor_session,500)->'promo'->>'code')::uuid;
    RESET ROLE;
    person:=decode(repeat('06',32),'hex');
    INSERT INTO relay_hosted.qualification_subjects(scope_id,subject_digest) VALUES(scope,person);
    SET LOCAL ROLE fixture_runtime;
    ASSERT (SELECT r.result FROM relay_hosted.finish_customer_login(origin,provider,'https://identity.example','fixture',
        binding,person,2,deadline,f,instance,false,promo,500) r)='signed_in';
    RESET ROLE;
    SELECT workspace_id INTO STRICT promo_guest FROM relay_hosted.customer_sessions WHERE verifier=f;
    invoice:=pg_temp.top_up(promo_guest,live,'partner-invite',10000000);
    ASSERT (SELECT reward_bps FROM relay_hosted.referral_payments WHERE payment_id=invoice)=1000;
    ASSERT (SELECT available FROM relay_hosted.referral_api_balances WHERE workspace_id=promo_guest)=800000;
    ASSERT relay_hosted.referral_welcome_amount(promo_guest,100000000)=0;

    ASSERT NOT has_function_privilege('fixture_runtime',
        'relay_hosted.record_referral_payment_evidence(uuid,text,text,bigint,boolean,bigint)','EXECUTE');
    ASSERT NOT has_function_privilege('fixture_payment',
        'relay_hosted.change_owner_referrals(text,bytea,uuid,text,uuid,text,bigint,uuid,bytea,bigint,bigint,boolean,boolean,bigint)','EXECUTE');
END $$;
