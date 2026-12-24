-- The request snapshot still has a 128-entry ceiling. Keep that operating
-- ceiling until its replacement has been qualified. Neither an additional
-- observation nor a different set of bounds consumes a second route.
CREATE VIEW relay_hosted.text_route_slots AS
    SELECT DISTINCT h.scope_id,h.account,h.resource_id,h.model,h.wire_api
    FROM relay_hosted.bound_text_routes h
    WHERE h.valid_until>statement_timestamp()
        AND NOT EXISTS(SELECT FROM relay_hosted.text_revoked_items f WHERE f.item=h.item);

CREATE FUNCTION relay_hosted.check_text_route_capacity(scope uuid) RETURNS void
    LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
BEGIN
    -- Called after writing the proposed heads, in the same transaction.
    -- The shared lock domain covers account returns as well as new checks.
    IF current_setting('transaction_isolation')<>'read committed' THEN
        RAISE EXCEPTION 'route admission requires read committed';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('local-inventory:'||scope::text,0));
    IF EXISTS(SELECT FROM relay_hosted.text_route_slots WHERE scope_id=scope OFFSET 128) THEN
        RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE='capacity';
    END IF;
END $$;
REVOKE ALL ON relay_hosted.text_route_slots FROM PUBLIC;
REVOKE ALL ON FUNCTION relay_hosted.check_text_route_capacity(uuid) FROM PUBLIC;

-- A heartbeat changes readiness in place. Only an actual change of membership
-- can consume capacity; never scan the whole inventory to renew a lease.
CREATE OR REPLACE FUNCTION relay_hosted.refresh_local_account_supply(origin text, configured_ids uuid[], ready uuid[])
    RETURNS void LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE scope uuid; iid uuid; changed boolean;
BEGIN
    SELECT c.qualification_scope_ref,h.id INTO scope,iid
    FROM relay_hosted.installations h JOIN relay_hosted.service_control c ON c.installation_id=h.id
    WHERE h.public_origin=origin AND relay_hosted.account_endpoint_allowed(origin,NULL) AND c.mode='qualification';
    IF scope IS NULL THEN RETURN; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('local-rotation:'||scope::text,0));
    WITH members AS MATERIALIZED (
        SELECT id,bool_or(available) AS available FROM (
            SELECT id,false AS available FROM unnest(configured_ids) id
            UNION ALL SELECT id,true FROM unnest(ready) id
        ) t GROUP BY id HAVING bool_or(NOT available)
    ), desired AS MATERIALIZED (
        SELECT a.item,a.configured AS previous,m.id IS NOT NULL AS present,
            CASE WHEN m.available THEN statement_timestamp()+interval '15 seconds'
                 ELSE '-infinity'::timestamptz END AS deadline
        FROM relay_hosted.local_account_supply a
        JOIN relay_hosted.text_inventory i ON i.id=a.item AND i.scope_id=scope
        LEFT JOIN members m ON m.id=a.source_id
        WHERE a.installation_id=iid AND (a.configured OR m.id IS NOT NULL) AND i.valid_until>statement_timestamp()
    ), updated AS (
        UPDATE relay_hosted.local_account_supply a SET configured=d.present,ready_until=d.deadline
        FROM desired d WHERE a.item=d.item AND (a.configured,a.ready_until) IS DISTINCT FROM (d.present,d.deadline)
        RETURNING d.previous,d.present
    ) SELECT bool_or(present AND NOT previous) INTO changed FROM updated;
    IF changed THEN PERFORM relay_hosted.check_text_route_capacity(scope); END IF;
END $$;

-- The 17-argument direct and legacy loopback entry point delegates here.
-- A proxied public check binds both IP addresses in the claimed digest.
CREATE OR REPLACE FUNCTION relay_hosted.record_text_check(origin text, scope uuid, item uuid, source uuid,
    provider_rev bigint, proxy_rev bigint, proxied boolean, endpoint text, model_id text, label text, input_limit integer,
    output_limit integer, multiplier integer, overhead integer, closure integer, lifetime integer, pin inet, proxy_pin inet)
    RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE iid uuid; expiry timestamptz; stamp timestamptz; prev relay_hosted.text_inventory; expected bytea;
    profile jsonb; epoch bigint; wire text;
BEGIN
    wire:=relay_hosted.text_endpoint_wire(endpoint);
    IF wire IS NULL OR (wire NOT IN ('responses','chat_completions')
        AND endpoint NOT IN ('https://router.huggingface.co/v1/messages','https://openrouter.ai/api/v1/messages')
        AND model_id COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$') THEN RETURN false; END IF;
    IF pin IS NULL THEN
        IF endpoint NOT LIKE 'http://%' OR proxy_pin IS NOT NULL THEN RETURN false; END IF;
    ELSIF family(pin)<>4 OR masklen(pin)<>32 OR endpoint NOT LIKE 'https://%'
        OR proxied IS DISTINCT FROM (proxy_pin IS NOT NULL)
        OR (proxy_pin IS NOT NULL AND (proxy_rev<=0 OR family(proxy_pin)<>4 OR masklen(proxy_pin)<>32))
        THEN RETURN false;
    END IF;
    profile:=jsonb_build_object('id',item,'scope',scope,'source',source,'source_label',label,'endpoint',endpoint,
        'model',model_id,'provider_revision',provider_rev,'proxy_revision',proxy_rev,'uses_proxy',proxied,
        'max_input_bytes',input_limit,'max_output_tokens',output_limit,'tokens_per_byte',multiplier,'overhead_tokens',overhead,
        'close_after_s',closure,'valid_for_s',lifetime);
    IF pin IS NOT NULL THEN profile:=profile||jsonb_build_object('direct_ipv4',host(pin)); END IF;
    IF proxy_pin IS NOT NULL THEN profile:=profile||jsonb_build_object('proxy_ipv4',host(proxy_pin)); END IF;
    expected:=sha256(convert_to(profile::text,'UTF8'));
    SELECT h.id,q.expires_at INTO iid,expiry FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.configuration_revisions q ON q.id=s.qualification_scope_ref
        WHERE h.public_origin=origin AND s.mode='qualification' AND q.id=scope FOR UPDATE OF s;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    SELECT v.inventory_epoch INTO epoch FROM relay_hosted.source_serving v WHERE (v.installation_id,v.source_id)=(iid,source);
    epoch:=coalesce(epoch,0);
    stamp:=clock_timestamp();
    IF iid IS NULL OR expiry<=stamp OR lifetime NOT BETWEEN 60 AND 86400 OR NOT EXISTS(
        SELECT FROM relay_hosted.text_check_attempts j WHERE j.id=item AND j.scope_id=scope AND j.source_id=source
            AND j.digest=expected AND j.claimed AND j.expires_at>stamp AND j.inventory_epoch=epoch)
        OR relay_hosted.text_source_matches(iid,source,provider_rev,proxy_rev,proxied) IS NOT TRUE THEN RETURN false; END IF;
    SELECT * INTO prev FROM relay_hosted.text_inventory WHERE id=item;
    IF FOUND THEN RETURN (prev.scope_id,prev.source_id,prev.provider_revision,prev.proxy_revision,prev.uses_proxy,prev.base_url,
        prev.model,prev.source_label,prev.max_input_bytes,prev.max_output_tokens,prev.tokens_per_byte,prev.overhead_tokens,
        prev.close_after_s,prev.inventory_epoch,prev.wire_api)
        =(scope,source,provider_rev,proxy_rev,proxied,endpoint,model_id,label,input_limit,output_limit,multiplier,overhead,closure,epoch,wire)
        AND prev.direct_ipv4 IS NOT DISTINCT FROM pin AND prev.proxy_ipv4 IS NOT DISTINCT FROM proxy_pin
        AND prev.valid_until>stamp; END IF;
    INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,uses_proxy,base_url,
        model,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,close_after_s,checked_at,valid_until,
        direct_ipv4,inventory_epoch,wire_api,proxy_ipv4)
        VALUES(item,scope,source,provider_rev,proxy_rev,proxied,endpoint,model_id,label,input_limit,output_limit,multiplier,
            overhead,closure,stamp,least(expiry,stamp+lifetime*interval '1 second'),pin,epoch,wire,proxy_pin);
    INSERT INTO relay_hosted.text_model_rules(id,scope_id,model) VALUES(item,scope,model_id);
    PERFORM relay_hosted.check_text_route_capacity(scope);
    RETURN true;
EXCEPTION WHEN SQLSTATE 'RH007' THEN
    RETURN false;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.record_text_check(origin text, scope uuid, item uuid, source uuid,
    provider_rev bigint, proxy_rev bigint, proxied boolean, endpoint text, model_id text, label text, input_limit integer,
    output_limit integer, multiplier integer, overhead integer, closure integer, lifetime integer, pin inet)
    RETURNS boolean LANGUAGE sql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
    SELECT relay_hosted.record_text_check($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,NULL)
$$;

CREATE OR REPLACE FUNCTION relay_hosted.activate_local_account_supply(origin text, tag bytea, item_id uuid,
    supplier uuid, requested text, endpoint text, terms jsonb, expected_access bigint) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE sess relay_hosted.admin_sessions; ctl relay_hosted.service_control;
    existing relay_hosted.local_account_supply; outcome text; active boolean;
    expiry timestamptz; stamp timestamptz; epoch bigint;
    included constant jsonb := '{"input":"0.000000000000","cached":"0.000000000000","output":"0.000000000000"}';
    input_limit constant integer := 1048576;
    overhead constant integer := 4096;
BEGIN
    IF NOT relay_hosted.account_endpoint_allowed(origin,endpoint)
        OR requested COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$'
        OR expected_access<0 OR item_id='00000000-0000-0000-0000-000000000000' THEN RETURN 'invalid'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT s.* INTO STRICT ctl FROM relay_hosted.service_control s JOIN relay_hosted.installations h
        ON h.id=s.installation_id WHERE h.public_origin=origin;
    IF ctl.mode<>'qualification' THEN RETURN 'inactive'; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    PERFORM pg_advisory_xact_lock(hashtextextended('local-inventory:'||ctl.qualification_scope_ref::text,0));
    PERFORM relay_hosted.lock_model_publication_plan(ctl,requested);
    SELECT q.expires_at,coalesce(v.inventory_epoch,0) INTO expiry,epoch
        FROM relay_hosted.local_account_sources a
        LEFT JOIN relay_hosted.static_source_provisions p ON (p.installation_id,p.source_id)=(a.installation_id,a.source_id)
        JOIN relay_hosted.configuration_revisions q ON q.id=ctl.qualification_scope_ref
        LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(a.installation_id,a.source_id)
        WHERE (a.installation_id,a.source_id,a.model,a.endpoint)=(ctl.installation_id,supplier,requested,$6)
            AND (NOT p.proxied OR p.source_id IS NULL) AND NOT coalesce(v.paused,false)
            AND CASE WHEN a.endpoint LIKE 'https://%' THEN
                    relay_hosted.server_account_source(a.installation_id,a.source_id,a.endpoint)
                 ELSE p.source_id IS NOT NULL AND relay_hosted.text_source_matches(a.installation_id,a.source_id,1,0,false) END
            AND NOT EXISTS(SELECT FROM relay_hosted.web_source_intakes w WHERE w.source_id=supplier)
            AND NOT EXISTS(SELECT FROM relay_hosted.desktop_source_copies d WHERE d.source_id=supplier);
    IF NOT FOUND OR expiry<=clock_timestamp() THEN RETURN 'inactive'; END IF;
    SELECT a.* INTO existing FROM relay_hosted.local_account_supply a
        JOIN relay_hosted.text_inventory i ON i.id=a.item
        WHERE a.item=item_id AND a.source_id=supplier AND i.scope_id=ctl.qualification_scope_ref;
    IF FOUND THEN
        RETURN CASE WHEN existing.initial_terms=terms THEN 'applied' ELSE 'conflict' END;
    END IF;
    IF relay_hosted.valid_text_price_overrides(terms,input_limit+overhead,ARRAY['input','cached','output','short','long'])
        IS NOT TRUE OR NOT terms ?& ARRAY['input','cached','output'] THEN RETURN 'invalid_price'; END IF;
    IF EXISTS(SELECT FROM jsonb_array_elements(terms->'bands') b
        WHERE (b->'rates'?'short' AND NOT terms?'short') OR (b->'rates'?'long' AND NOT terms?'long'))
        THEN RETURN 'invalid_price'; END IF;
    IF coalesce((SELECT a.revision FROM relay_hosted.text_pool_model_access a
        WHERE (a.installation_id,a.model)=(ctl.installation_id,requested)),0)<>expected_access
        OR EXISTS(SELECT FROM relay_hosted.text_check_attempts j WHERE j.id=item_id)
        OR EXISTS(SELECT FROM relay_hosted.local_account_supply a
            JOIN relay_hosted.current_text_inventory i ON i.id=a.item AND i.scope_id=ctl.qualification_scope_ref
            WHERE a.source_id=supplier AND NOT relay_hosted.text_generation_fenced(i.id))
        THEN RETURN 'conflict'; END IF;
    SELECT EXISTS(SELECT FROM relay_hosted.text_model_rules r
        WHERE r.scope_id=ctl.qualification_scope_ref AND r.model=requested AND r.enabled) INTO active;
    IF expected_access<>0 AND NOT active THEN RETURN 'conflict'; END IF;
    stamp:=clock_timestamp();
    IF expiry<=stamp THEN RETURN 'inactive'; END IF;
    INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,uses_proxy,
        base_url,model,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,
        close_after_s,checked_at,valid_until,inventory_epoch,wire_api,local_source)
        VALUES(item_id,ctl.qualification_scope_ref,supplier,1,0,false,endpoint,requested,
            'Account '||left(supplier::text,8),input_limit,16384,1,overhead,65,stamp,expiry,epoch,'responses',supplier)
        ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN 'conflict'; END IF;
    INSERT INTO relay_hosted.text_model_rules(id,scope_id,model) VALUES(item_id,ctl.qualification_scope_ref,requested);
    INSERT INTO relay_hosted.local_account_supply VALUES
        (item_id,ctl.installation_id,supplier,stamp+interval '15 seconds',terms);
    PERFORM relay_hosted.check_text_route_capacity(ctl.qualification_scope_ref);
    IF NOT EXISTS(SELECT FROM relay_hosted.text_route_heads h WHERE h.item=item_id AND h.account)
        THEN RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE='inactive'; END IF;
    outcome:=relay_hosted.change_text_rule(origin,tag,item_id,gen_random_uuid(),0,'admit','{}',NULL,NULL,NULL,NULL,NULL,NULL);
    IF outcome<>'applied' THEN RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE=outcome; END IF;
    outcome:=relay_hosted.change_catalog_price(origin,tag,item_id,gen_random_uuid(),1,'purchase_save',included);
    IF outcome<>'applied' THEN RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE=outcome; END IF;
    outcome:=relay_hosted.change_catalog_price(origin,tag,item_id,gen_random_uuid(),2,'supplier_save',
        jsonb_build_object('percent',NULL,'overrides',terms));
    IF outcome<>'applied' THEN RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE=outcome; END IF;
    IF NOT active THEN
        outcome:=relay_hosted.publish_initial_supplier(origin,tag,item_id,gen_random_uuid(),3,terms);
        IF outcome<>'applied' THEN RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE=outcome; END IF;
    END IF;
    IF NOT EXISTS(SELECT FROM relay_hosted.text_model_rules r JOIN relay_hosted.text_offers o ON o.id=r.last_offer
        CROSS JOIN LATERAL relay_hosted.affordable_text_offer_supply(o) b
        WHERE r.scope_id=ctl.qualification_scope_ref AND r.model=requested AND r.enabled AND b.id=item_id)
        THEN RAISE EXCEPTION USING ERRCODE='RH007', MESSAGE='inactive'; END IF;
    RETURN 'applied';
EXCEPTION WHEN SQLSTATE 'RH007' THEN
    RETURN SQLERRM;
END $$;
