DO $$
DECLARE origin text; owner_id uuid:=gen_random_uuid(); provider uuid:=gen_random_uuid();
    scope uuid:=gen_random_uuid(); instance uuid:=gen_random_uuid(); factor uuid:=gen_random_uuid();
    binding bytea:=decode(repeat('11',32),'hex'); inviter bytea:=decode(repeat('22',32),'hex');
    invited bytea:=decode(repeat('33',32),'hex'); session_a bytea:=decode(repeat('44',32),'hex');
    session_b bytea:=decode(repeat('55',32),'hex'); session_other bytea:=decode(repeat('66',32),'hex');
    challenge bytea:=decode(repeat('77',32),'hex'); challenge_b bytea:=decode(repeat('88',32),'hex');
    recovered bytea:=decode(repeat('99',32),'hex'); recovery bytea:=decode(repeat('aa',32),'hex');
    sealed bytea:=decode(repeat('bb',64),'hex'); live uuid; sandbox uuid; deadline bigint;
    space uuid; code uuid; invoice uuid; refund relay_hosted.payment_refunds; summary jsonb;
BEGIN
    SELECT public_origin INTO STRICT origin FROM relay_hosted.installations;
    deadline:=floor(extract(epoch FROM clock_timestamp())*1000)::bigint+120000;
    PERFORM relay_hosted.bind_first_owner((SELECT id FROM relay_hosted.installations),1,origin,
        owner_id,'\x42','{}',deadline);
    INSERT INTO relay_hosted.identity_providers VALUES(provider,'https://identity.example','fixture',binding);
    INSERT INTO relay_hosted.configuration_revisions
        (id,revision,expected_revision,mode,reason_code,actor_id,provider_id,candidate_ids,created_at,expires_at)
        VALUES(scope,2,1,'qualification','verify_customer_access',owner_id,provider,
            ARRAY[gen_random_uuid(),gen_random_uuid()],now(),now()+interval '30 minutes');
    INSERT INTO relay_hosted.qualification_subjects(scope_id,subject_digest) VALUES(scope,inviter),(scope,invited);
    UPDATE relay_hosted.service_control SET mode='qualification',revision=2,qualification_scope_ref=scope;
    ASSERT (SELECT result FROM relay_hosted.finish_customer_login(origin,provider,'https://identity.example','fixture',
        binding,inviter,2,deadline,session_a,instance,false))='signed_in', 'inviter enters customer scope';
    summary:=relay_hosted.read_customer_referrals(origin,provider,binding,session_a,500);
    code:=(summary->>'code')::uuid;
    ASSERT code IS NOT NULL;
    ASSERT relay_hosted.read_customer_referrals(origin,provider,binding,session_a,500)->>'code'=code::text;
    ASSERT relay_hosted.read_customer_referrals(origin,provider,binding,session_a,0)->>'code' IS NULL;
    PERFORM relay_hosted.finish_customer_login(origin,provider,'https://identity.example','fixture',
        binding,invited,2,deadline,session_b,instance,false,code,500);
    SELECT workspace_id INTO STRICT space FROM relay_hosted.customer_sessions WHERE verifier=session_b;
    PERFORM relay_hosted.finish_customer_login(origin,provider,'https://identity.example','fixture',
        binding,invited,2,deadline,session_other,instance,false,code,1000);
    ASSERT (SELECT reward_bps FROM relay_hosted.customer_referrals WHERE invited_workspace_id=space)=500;

    ASSERT (SELECT login_method IS NULL FROM relay_hosted.customer_account_snapshot(origin,provider,binding,session_b));
    ASSERT relay_hosted.set_customer_display_name(origin,provider,binding,session_b,'Мария 李');
    ASSERT (SELECT display_name FROM relay_hosted.customer_account_snapshot(origin,provider,binding,session_other))='Мария 李';
    ASSERT (SELECT display_name IS NULL FROM relay_hosted.customer_account_snapshot(origin,provider,binding,session_a));
    ASSERT NOT relay_hosted.set_customer_display_name(origin,provider,binding,challenge,'Unexpected');

    INSERT INTO relay_hosted.merchant_bindings(provider_id,environment,merchant_identity)
        VALUES('fixture','live','synthetic') RETURNING id INTO live;
    INSERT INTO relay_hosted.merchant_bindings(provider_id,environment,merchant_identity)
        VALUES('fixture','sandbox','synthetic') RETURNING id INTO sandbox;
    INSERT INTO relay_hosted.payment_intents(workspace_id,operation_id,quote_id,merchant_binding_id,
        merchant_reference,quoted_currency,quoted_amount_minor,credit_micro_usd) VALUES
        (space,gen_random_uuid(),gen_random_uuid(),live,'invited-live','USD',2000,20000000),
        (space,gen_random_uuid(),gen_random_uuid(),sandbox,'invited-dryrun','USD',10000,100000000);
    PERFORM relay_hosted.post_verified_payment(live,'evt-1','invited-live','USD',2000);
    PERFORM relay_hosted.post_verified_payment(live,'evt-1','invited-live','USD',2000);
    PERFORM relay_hosted.post_verified_payment(sandbox,'evt-2','invited-dryrun','USD',10000);
    summary:=relay_hosted.read_customer_referrals(origin,provider,binding,session_a,1000);
    ASSERT summary->>'invited'='1' AND summary->>'funded'='1' AND summary->>'earned_micro_usd'='1000000';
    SELECT id INTO STRICT invoice FROM relay_hosted.payment_intents WHERE merchant_reference='invited-live';
    INSERT INTO relay_hosted.payment_refunds(workspace_id,payment_id,merchant_binding_id,request_operation,
        amount_micro_usd,state,claimed_at,resolved_at,provider_reference)
        VALUES(space,invoice,live,gen_random_uuid(),5000000,'succeeded',now(),now(),'refund-fixture') RETURNING * INTO refund;
    PERFORM relay_hosted.record_refund_journal(refund,'refund_paid');
    ASSERT relay_hosted.read_customer_referrals(origin,provider,binding,session_a,0)->>'earned_micro_usd'='750000';
    ASSERT relay_hosted.read_customer_referrals(origin,provider,binding,session_b,500)->>'invited'='0';
    ASSERT relay_hosted.read_customer_referrals(origin,provider,binding,challenge,500) IS NULL;

    ASSERT NOT relay_hosted.customer_totp_status(origin,provider,binding,session_b);
    ASSERT relay_hosted.prepare_customer_totp(origin,provider,binding,session_b,factor,sealed,recovery)='ready';
    ASSERT (SELECT outcome FROM relay_hosted.claim_customer_totp_change(origin,provider,binding,session_b,true))='ready';
    ASSERT relay_hosted.apply_customer_totp_change(origin,provider,binding,session_b,factor,true,20,NULL);
    ASSERT relay_hosted.customer_totp_status(origin,provider,binding,session_b);
    ASSERT relay_hosted.customer_totp_status(origin,provider,binding,session_other) IS NULL;
    ASSERT (SELECT result FROM relay_hosted.complete_customer_proof(origin,provider,'https://identity.example','fixture',
        binding,invited,'oidc',2,deadline,session_other,instance,false,NULL,0,challenge))='totp';
    ASSERT relay_hosted.customer_totp_status(origin,provider,binding,session_other) IS NULL;
    ASSERT (SELECT outcome FROM relay_hosted.claim_customer_totp_login(origin,challenge,gen_random_uuid()))='expired';
    ASSERT (SELECT outcome FROM relay_hosted.claim_customer_totp_login(origin,challenge,instance))='ready';
    ASSERT NOT relay_hosted.complete_customer_totp_login(origin,challenge,instance,session_other,factor,20,NULL),
        'enrollment code cannot be reused';
    ASSERT relay_hosted.complete_customer_totp_login(origin,challenge,instance,session_other,factor,21,NULL);
    ASSERT NOT relay_hosted.complete_customer_totp_login(origin,challenge,instance,recovered,factor,22,NULL);
    ASSERT relay_hosted.customer_totp_status(origin,provider,binding,session_other);
    ASSERT (SELECT login_method FROM relay_hosted.customer_account_snapshot(origin,provider,binding,session_other))='oidc';
    ASSERT (SELECT display_name FROM relay_hosted.customer_account_snapshot(origin,provider,binding,session_other))='Мария 李';
    ASSERT relay_hosted.set_customer_display_name(origin,provider,binding,session_other,NULL);
    ASSERT (SELECT display_name IS NULL FROM relay_hosted.customer_account_snapshot(origin,provider,binding,session_other));
    ASSERT (SELECT result FROM relay_hosted.finish_customer_login(origin,provider,'https://identity.example','fixture',
        binding,invited,2,deadline,recovered,instance,false,NULL,0,challenge_b))='totp';
    ASSERT (SELECT outcome FROM relay_hosted.claim_customer_totp_login(origin,challenge_b,instance))='ready';
    ASSERT relay_hosted.complete_customer_totp_login(origin,challenge_b,instance,recovered,factor,NULL,recovery);
    ASSERT NOT relay_hosted.apply_customer_totp_change(origin,provider,binding,recovered,factor,false,NULL,recovery),
        'recovery code is single use';
    FOR i IN 1..7 LOOP
        ASSERT (SELECT outcome FROM relay_hosted.claim_customer_totp_change(origin,provider,binding,recovered,false))='ready';
    END LOOP;
    ASSERT (SELECT outcome FROM relay_hosted.claim_customer_totp_change(origin,provider,binding,recovered,false))='limited';
    UPDATE relay_hosted.customer_totp_budget SET reset_at=clock_timestamp()-interval '1 second';
    ASSERT (SELECT outcome FROM relay_hosted.claim_customer_totp_change(origin,provider,binding,recovered,false))='ready';
    ASSERT relay_hosted.apply_customer_totp_change(origin,provider,binding,recovered,factor,false,22,NULL);
    ASSERT NOT relay_hosted.customer_totp_status(origin,provider,binding,recovered);
    ASSERT relay_hosted.customer_totp_status(origin,provider,binding,session_other) IS NULL;
END $$;
