DO $$
DECLARE origin text; iid uuid; owner_id uuid:=gen_random_uuid(); trusted uuid:=gen_random_uuid();
    tag bytea:=decode(repeat('01',32),'hex'); other bytea:=decode(repeat('02',32),'hex');
    pub bytea:=decode(repeat('03',32),'hex'); op uuid; proof uuid; action text;
    ticket uuid; payload jsonb; deadline bigint; mac bytea:=decode(repeat('04',32),'hex');
BEGIN
    SELECT i.public_origin,i.id INTO STRICT origin,iid FROM relay_hosted.installations i;
    deadline:=floor(extract(epoch FROM clock_timestamp())*1000)::bigint+59000;
    ASSERT relay_hosted.bind_first_owner(iid,1,origin,owner_id,'\x01','{}',deadline);
    INSERT INTO relay_hosted.admin_sessions
        (verifier,user_id,credential_id,installation_epoch,user_epoch,created_at,last_seen_at,expires_at)
        SELECT v,a.user_id,a.credential_id,a.installation_epoch,a.user_epoch,now(),now(),now()+interval '1 hour'
        FROM relay_hosted.active_owner_credentials a CROSS JOIN unnest(ARRAY[tag,other]) v;
    ASSERT relay_hosted.desktop_access(origin,tag)->'strict'='true'::jsonb;
    ASSERT NOT relay_hosted.desktop_authorized(origin,tag,NULL);
    ASSERT NOT relay_hosted.desktop_legacy_allowed(origin);
    ASSERT NOT relay_hosted.desktop_authorized(origin,tag,trusted);
    ASSERT NOT has_table_privilege('fixture_runtime','relay_hosted.trusted_desktops','SELECT,INSERT,UPDATE');
    ASSERT has_function_privilege('fixture_runtime','relay_hosted.issue_desktop_challenge(text,bytea,jsonb)','EXECUTE');
    ASSERT NOT has_function_privilege('fixture_vault','relay_hosted.issue_desktop_challenge(text,bytea,jsonb)','EXECUTE');
    ASSERT has_function_privilege('fixture_vault','relay_hosted.desktop_upload_allowed(text,uuid,boolean)','EXECUTE');
    ASSERT NOT has_function_privilege('fixture_runtime','relay_hosted.desktop_upload_allowed(text,uuid,boolean)','EXECUTE');
    ASSERT NOT has_function_privilege('fixture_vault','relay_hosted.change_desktop_trust(text,bytea,uuid,text,uuid,bytea,bytea,bigint,bigint,boolean,boolean,bigint)','EXECUTE');

    -- An already claimed installation keeps compatibility up to the explicit change.
    UPDATE relay_hosted.desktop_auth_policy SET strict=false;
    ASSERT relay_hosted.desktop_legacy_allowed(origin);
    ASSERT relay_hosted.desktop_authorized(origin,tag,NULL);
    FOREACH action IN ARRAY ARRAY['register','enable','revoke'] LOOP
        op:=gen_random_uuid(); proof:=gen_random_uuid();
        ASSERT relay_hosted.change_desktop_trust(origin,tag,op,action,trusted,
            CASE WHEN action='register' THEN pub END,NULL,NULL,NULL,NULL,NULL,NULL)='fresh_required';
        ASSERT relay_hosted.issue_owner_action(origin,tag,owner_id,proof,deadline,NULL,NULL,'desktop_trust',op)='issued';
        ASSERT relay_hosted.change_desktop_trust(origin,tag,op,action,trusted,
            CASE WHEN action='register' THEN pub END,uuid_send(proof),NULL,NULL,NULL,NULL,deadline)='applied';
        IF action='revoke' THEN
            ASSERT NOT relay_hosted.mark_desktop_sign_in(origin,tag,trusted);
            ASSERT NOT relay_hosted.desktop_authorized(origin,tag,trusted);
            ASSERT NOT relay_hosted.desktop_authorized(origin,tag,NULL);
            ASSERT NOT relay_hosted.desktop_upload_allowed(origin,op,true);
            ASSERT NOT EXISTS(SELECT FROM relay_hosted.take_desktop_challenge(origin,tag,ticket));
            EXIT;
        END IF;
        ASSERT relay_hosted.desktop_authorized(origin,tag,trusted);
        ASSERT NOT relay_hosted.desktop_authorized(origin||':443',tag,trusted);
        ASSERT NOT relay_hosted.desktop_authorized(origin,pub,trusted);
        IF action='register' THEN
            ASSERT relay_hosted.desktop_access(origin,tag)#>>'{grants,0,verified_sign_in}'='false';
            ASSERT relay_hosted.mark_desktop_sign_in(origin,tag,trusted);
            ASSERT relay_hosted.desktop_access(origin,tag)#>>'{grants,0,verified_sign_in}'='true';
        END IF;
        IF action='enable' THEN
            ASSERT NOT relay_hosted.desktop_authorized(origin,tag,NULL);
            ASSERT NOT EXISTS(SELECT FROM relay_hosted.take_desktop_challenge(origin,tag,ticket));
            INSERT INTO relay_hosted.owner_proxy_imports VALUES(iid,op,tag,pub,mac,now()+interval '1 minute');
            ASSERT NOT relay_hosted.desktop_upload_allowed(origin,op,true);
            ASSERT relay_hosted.bind_desktop_upload(origin,tag,trusted,op,true,pub,mac);
            ASSERT relay_hosted.desktop_upload_allowed(origin,op,true);
            ASSERT NOT relay_hosted.desktop_upload_allowed(origin,op,false);
        END IF;
        ticket:=gen_random_uuid();
        payload:=jsonb_build_object('id',ticket,'installation',iid,'grant',trusted,'origin',origin,'expires_at_ms',deadline);
        ASSERT relay_hosted.issue_desktop_challenge(origin,tag,payload);
        ASSERT NOT EXISTS(SELECT FROM relay_hosted.take_desktop_challenge(origin,other,ticket));
        ASSERT (SELECT challenge FROM relay_hosted.take_desktop_challenge(origin,tag,ticket))=payload;
        ASSERT NOT EXISTS(SELECT FROM relay_hosted.take_desktop_challenge(origin,tag,ticket));
        ticket:=gen_random_uuid();
        ASSERT relay_hosted.issue_desktop_challenge(origin,tag,payload||jsonb_build_object('id',ticket));
    END LOOP;
END $$;
