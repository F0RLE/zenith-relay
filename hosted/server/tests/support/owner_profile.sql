DO $$
DECLARE origin text; installation uuid; owner_id uuid:=gen_random_uuid(); realm uuid:=gen_random_uuid();
    instance uuid:=gen_random_uuid(); factor uuid:=gen_random_uuid(); revision bigint; deadline bigint;
    issuer constant text:='https://identity.example'; client constant text:='fixture';
    tag bytea:=decode(repeat('01',32),'hex'); third bytea:=decode(repeat('02',32),'hex');
    binding bytea:=decode(repeat('03',32),'hex'); private_subject bytea:=decode(repeat('04',32),'hex');
    customer bytea:=decode(repeat('05',32),'hex'); google bytea:=decode(repeat('06',32),'hex');
    email bytea:=decode(repeat('07',32),'hex'); foreign_google bytea:=decode(repeat('08',32),'hex');
    other bytea:=decode(repeat('09',32),'hex'); challenge bytea:=decode(repeat('0a',32),'hex');
    another_device bytea:=decode(repeat('0b',32),'hex'); alt_session bytea:=decode(repeat('0c',32),'hex');
    foreign_session uuid; admin_session uuid; remote_session uuid; customer_session uuid; person uuid;
    link record; listing jsonb; count_users bigint; count_subjects bigint; step bigint;
BEGIN
    SELECT i.public_origin,i.id INTO STRICT origin,installation FROM relay_hosted.installations i;
    ASSERT relay_hosted.bind_first_owner(installation,1,origin,owner_id,'\x01','{}',
        floor(extract(epoch FROM clock_timestamp())*1000)::bigint+180000);
    PERFORM relay_hosted.enable_runtime_workspace(origin);
    SELECT c.revision,c.deadline_ms INTO STRICT revision,deadline
        FROM relay_hosted.customer_login_context(origin,realm,binding,NULL,NULL,false) c;
    INSERT INTO relay_hosted.admin_sessions
        (verifier,user_id,credential_id,installation_epoch,user_epoch,created_at,last_seen_at,expires_at)
        SELECT v, a.user_id,a.credential_id,a.installation_epoch,a.user_epoch,now(),now(),now()+interval '1 hour'
        FROM relay_hosted.active_owner_credentials a CROSS JOIN unnest(ARRAY[tag,third]) v;

    ASSERT relay_hosted.read_owner_profile(origin,customer,realm,binding,NULL) IS NULL;
    ASSERT relay_hosted.set_owner_profile_name(origin,tag,realm,binding,NULL,'Owner name');
    ASSERT relay_hosted.open_owner_customer_profile(origin,tag,realm,issuer,client,binding,customer,instance,
        challenge,NULL,NULL,private_subject)='signed_in', 'first owner cabinet opens without a second registration';
    SELECT e.user_id INTO STRICT person FROM relay_hosted.external_identities e
        WHERE e.provider_id=realm AND e.subject_digest=private_subject;
    ASSERT person<>owner_id AND (SELECT display_name FROM relay_hosted.customer_profiles WHERE user_id=person)='Owner name';
    ASSERT relay_hosted.open_owner_customer_profile(origin,tag,realm,issuer,client,binding,other,instance,
        challenge,customer,NULL,other)='existing';
    ASSERT relay_hosted.read_owner_profile(origin,customer,realm,binding,NULL) IS NULL, 'customer cookie cannot act as owner';

    ASSERT relay_hosted.link_owner_profile_method(origin,tag,realm,issuer,client,binding,'google',google,revision,0,NULL)='denied';
    ASSERT NOT EXISTS (SELECT FROM relay_hosted.customer_login_methods WHERE proof_digest=google);
    ASSERT relay_hosted.link_owner_profile_method(origin,tag,realm,issuer,client,binding,'google',google,revision,deadline,NULL)='linked';
    ASSERT relay_hosted.link_owner_profile_method(origin,tag,realm,issuer,client,binding,'google',google,revision,deadline,NULL)='conflict';
    ASSERT NOT EXISTS (SELECT FROM relay_hosted.owner_profile_sign_in(origin,realm,binding,'google',google)),
        'linked credential alone does not enable owner sign-in before 2FA enrollment';
    ASSERT (SELECT result FROM relay_hosted.complete_customer_proof(origin,realm,issuer,client,binding,
        google,'google',revision,deadline,another_device,instance,false,NULL,0,challenge,NULL,NULL))='signed_in';
    ASSERT (SELECT user_id FROM relay_hosted.customer_sessions WHERE verifier=another_device)=person;
    ASSERT relay_hosted.set_customer_display_name(origin,realm,binding,customer,'Shared name');
    ASSERT relay_hosted.read_owner_profile(origin,tag,realm,binding,NULL)->>'display_name'='Shared name';

    ASSERT (SELECT result FROM relay_hosted.complete_customer_proof(origin,realm,issuer,client,binding,
        foreign_google,'telegram',revision,deadline,other,instance,false,NULL,0,challenge,NULL,NULL))='signed_in';
    SELECT count(*) INTO count_users FROM relay_hosted.users;
    SELECT count(*) INTO count_subjects FROM relay_hosted.qualification_subjects;
    ASSERT relay_hosted.link_owner_profile_method(origin,tag,realm,issuer,client,binding,
        'telegram',foreign_google,revision,deadline,NULL)='conflict';
    ASSERT (SELECT count(*) FROM relay_hosted.users)=count_users;
    ASSERT (SELECT count(*) FROM relay_hosted.qualification_subjects)=count_subjects;
    ASSERT relay_hosted.open_owner_customer_profile(origin,tag,realm,issuer,client,binding,decode(repeat('0d',32),'hex'),
        instance,challenge,other,NULL,other)='another_account', 'never overwrite another active customer login';

    UPDATE relay_hosted.admin_sessions SET created_at=now()-interval '6 minutes' WHERE verifier=tag;
    ASSERT relay_hosted.link_owner_profile_method(origin,tag,realm,issuer,client,binding,'email',email,revision,deadline,NULL)='recent_login';
    step:=floor(extract(epoch FROM clock_timestamp())/30)::bigint;
    INSERT INTO relay_hosted.owner_totp_factors VALUES(owner_id,factor,decode('5a485631'||repeat('ab',48),'hex'),step-1,now(),0);
    UPDATE relay_hosted.admin_sessions SET verified_totp_factor=factor,verified_totp_at=now() WHERE verifier=tag;
    ASSERT relay_hosted.link_owner_profile_method(origin,tag,realm,issuer,client,binding,'email',email,revision,deadline,NULL)='linked';
    ASSERT NOT EXISTS (SELECT FROM relay_hosted.owner_profile_sign_in(origin,realm,binding,'email',google));
    SELECT * INTO STRICT link FROM relay_hosted.owner_profile_sign_in(origin,realm,binding,'email',email);
    ASSERT link.factor_id=factor AND link.owner_id=owner_id;
    ASSERT relay_hosted.finish_owner_totp_login(origin,owner_id,NULL,link.link_id,link.installation_epoch,link.user_epoch,
        link.login_revision,factor,link.deadline_ms,step-1,alt_session)='invalid', 'a used code cannot sign in';
    ASSERT relay_hosted.finish_owner_totp_login(origin,owner_id,NULL,link.link_id,link.installation_epoch,link.user_epoch,
        link.login_revision,factor,link.deadline_ms,step,alt_session)='signed_in', 'verified profile proof can complete with a fresh code';

    PERFORM relay_hosted.record_profile_device(tag,true,'{"platform":"windows","browser":"edge","country":"CA","city":"Toronto"}');
    PERFORM relay_hosted.record_profile_device(tag,true,'{"platform":"windows","browser":"edge","client":"desktop"}');
    PERFORM relay_hosted.record_profile_device(tag,true,'{"platform":"mac","browser":"safari"}');
    PERFORM relay_hosted.record_profile_device(third,true,'{"platform":"windows","browser":"edge"}');
    PERFORM relay_hosted.record_profile_device(customer,false,'{"platform":"windows","browser":"edge","client":"desktop"}');
    listing:=relay_hosted.owner_profile_sessions(origin,tag,realm,binding,NULL,customer);
    ASSERT jsonb_array_length(listing)=5;
    ASSERT listing @> '[{"scope":"owner","current":true,"device":{"client":"desktop","platform":"windows","browser":"edge","city":"Toronto"}}]';
    ASSERT listing @> '[{"scope":"customer","current":true,"device":{"client":"desktop"}}]';
    ASSERT (SELECT device FROM relay_hosted.admin_sessions WHERE verifier=third)='{"platform":"windows","browser":"edge"}'::jsonb;
    SELECT id INTO STRICT admin_session FROM relay_hosted.admin_sessions WHERE verifier=tag;
    SELECT id INTO STRICT remote_session FROM relay_hosted.admin_sessions WHERE verifier=third;
    SELECT id INTO STRICT customer_session FROM relay_hosted.customer_sessions WHERE verifier=customer;
    SELECT id INTO STRICT foreign_session FROM relay_hosted.customer_sessions WHERE verifier=other;
    ASSERT NOT relay_hosted.end_profile_session(origin,tag,realm,binding,NULL,customer,admin_session,true);
    ASSERT NOT relay_hosted.end_profile_session(origin,tag,realm,binding,NULL,customer,customer_session,false);
    ASSERT NOT relay_hosted.end_profile_session(origin,tag,realm,binding,NULL,customer,foreign_session,false);
    ASSERT relay_hosted.end_profile_session(origin,tag,realm,binding,NULL,customer,remote_session,true);
    ASSERT relay_hosted.read_owner_profile(origin,third,realm,binding,NULL) IS NULL;
    ASSERT relay_hosted.unlink_owner_profile_method(origin,tag,'email')='unlinked';
    ASSERT relay_hosted.read_owner_profile(origin,alt_session,realm,binding,NULL) IS NULL;
    ASSERT NOT EXISTS (SELECT FROM relay_hosted.owner_profile_sign_in(origin,realm,binding,'email',email));
    ASSERT EXISTS (SELECT FROM relay_hosted.customer_login_methods WHERE proof_digest=email AND subject_digest=private_subject);
END $$;
