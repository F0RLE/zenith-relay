-- A local binding is a configured route, not a successful provider observation.
-- Its lifetime is the workspace's; actual availability still requires the
-- short control-process lease and an exact-grant check at dispatch. External
-- observations retain the original 24 hour limit.
ALTER TABLE relay_hosted.text_inventory
    ADD COLUMN local_source uuid REFERENCES relay_hosted.local_account_sources(source_id),
    DROP CONSTRAINT text_inventory_check,
    ADD CONSTRAINT text_inventory_check CHECK (valid_until>checked_at AND
        CASE WHEN local_source IS NULL THEN valid_until<=checked_at+interval '24 hours'
        ELSE local_source=source_id AND wire_api='responses' AND NOT uses_proxy
            AND base_url ~ '^http://127\.0\.0\.1:[0-9]+/v1$' END);

CREATE OR REPLACE FUNCTION relay_hosted.activate_local_account_supply(origin text, tag bytea, item_id uuid,
    supplier uuid, requested text, endpoint text, terms jsonb, expected_access bigint) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE sess relay_hosted.admin_sessions; ctl relay_hosted.service_control;
    existing relay_hosted.local_account_supply; outcome text; active boolean;
    expiry timestamptz; stamp timestamptz; epoch bigint;
    included constant jsonb := '{"input":"0.000000000000","cached":"0.000000000000","output":"0.000000000000"}';
    input_limit constant integer := 1048576;
    overhead constant integer := 4096;
BEGIN
    IF origin !~ '^https://localhost(:[0-9]+)?$' OR endpoint !~ '^http://127\.0\.0\.1:[0-9]+/v1$'
        OR requested COLLATE "C" !~ '^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$'
        OR expected_access<0 OR item_id='00000000-0000-0000-0000-000000000000' THEN RETURN 'invalid'; END IF;
    sess:=relay_hosted.lock_owner_payment_session(origin,tag);
    IF sess.verifier IS NULL THEN RETURN 'denied'; END IF;
    SELECT s.* INTO STRICT ctl FROM relay_hosted.service_control s JOIN relay_hosted.installations h
        ON h.id=s.installation_id WHERE h.public_origin=origin;
    IF ctl.mode<>'qualification' THEN RETURN 'inactive'; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    -- The session's service_control share lock excludes record_text_check.
    -- Serialize local writers across models for the same inventory budget.
    PERFORM pg_advisory_xact_lock(hashtextextended('local-inventory:'||ctl.qualification_scope_ref::text,0));
    PERFORM relay_hosted.lock_model_publication_plan(ctl,requested);
    SELECT q.expires_at,coalesce(v.inventory_epoch,0) INTO expiry,epoch
        FROM relay_hosted.local_account_sources a
        JOIN relay_hosted.static_source_provisions p ON (p.installation_id,p.source_id)=(a.installation_id,a.source_id)
        JOIN relay_hosted.configuration_revisions q ON q.id=ctl.qualification_scope_ref
        LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(a.installation_id,a.source_id)
        WHERE (a.installation_id,a.source_id,a.model,a.endpoint)=(ctl.installation_id,supplier,requested,$6)
            AND NOT p.proxied AND NOT coalesce(v.paused,false)
            AND relay_hosted.text_source_matches(a.installation_id,a.source_id,1,0,false)
            AND NOT EXISTS(SELECT FROM relay_hosted.web_source_intakes w WHERE w.source_id=supplier)
            AND NOT EXISTS(SELECT FROM relay_hosted.desktop_source_copies d WHERE d.source_id=supplier);
    IF NOT FOUND OR expiry<=clock_timestamp() THEN RETURN 'inactive'; END IF;

    -- Replaying a receipt must not reopen the model, renew a lease or reprice it.
    SELECT a.* INTO existing FROM relay_hosted.local_account_supply a
        JOIN relay_hosted.text_inventory i ON i.id=a.item
        WHERE a.item=item_id AND a.source_id=supplier AND i.scope_id=ctl.qualification_scope_ref;
    IF FOUND THEN
        RETURN CASE WHEN existing.initial_terms=terms THEN 'applied' ELSE 'conflict' END;
    END IF;
    IF relay_hosted.valid_text_price_overrides(terms,input_limit+overhead,ARRAY['input','cached','output'])
        IS NOT TRUE OR NOT terms ?& ARRAY['input','cached','output'] THEN RETURN 'invalid_price'; END IF;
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
    IF (SELECT count(*) FROM relay_hosted.text_inventory i WHERE i.scope_id=ctl.qualification_scope_ref
        AND (isfinite(expiry) OR i.valid_until>stamp))>=128 THEN RETURN 'capacity'; END IF;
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

-- There are no account probes. Only a worker's live, purchased attempt
-- authorizes a single request to the local listener.
CREATE OR REPLACE FUNCTION relay_hosted.consume_local_account_send(origin text, supplier uuid, aid uuid) RETURNS boolean
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE expiry timestamptz;
BEGIN
    SELECT r.close_by INTO expiry FROM relay_hosted.text_requests r
        JOIN relay_hosted.text_purchase_attempts p ON p.attempt_id=r.attempt_id
        JOIN relay_hosted.local_account_supply a ON a.item=p.item
        JOIN relay_hosted.current_text_inventory i ON (i.id,i.source_id)=(a.item,a.source_id)
        WHERE i.public_origin=origin AND origin ~ '^https://localhost(:[0-9]+)?$'
            AND r.attempt_id=aid AND r.execution='dispatched' AND a.source_id=supplier
            AND NOT relay_hosted.text_inventory_fenced(i.id)
            AND relay_hosted.text_pool_model_enabled(i.scope_id,i.model);
    IF expiry IS NULL OR expiry<=clock_timestamp() THEN RETURN false; END IF;
    DELETE FROM relay_hosted.local_account_sends WHERE expires_at<=statement_timestamp();
    INSERT INTO relay_hosted.local_account_sends VALUES(aid,expiry) ON CONFLICT DO NOTHING;
    RETURN FOUND;
END $$;

-- The embedded Responses adapter implements both JSON and SSE. Keep its
-- configured capability separate from external suppliers' probe receipts.
CREATE FUNCTION relay_hosted.text_stream_available(item_id uuid) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.text_stream_checks c WHERE c.inventory_id=$1)
        OR EXISTS(SELECT FROM relay_hosted.local_account_supply a
            JOIN relay_hosted.text_inventory i ON (i.id,i.local_source)=(a.item,a.source_id)
            WHERE a.item=$1 AND a.ready_until>statement_timestamp())
$$;
REVOKE ALL ON FUNCTION relay_hosted.text_stream_available(uuid) FROM PUBLIC;

-- Use the same transport decision when reserving and when claiming a supplier.
CREATE OR REPLACE FUNCTION relay_hosted.reserve_text(origin text, oid uuid, kid uuid, proof bytea, op bytea, body_tag bytea,
    claim_tag bytea, requested_model text, input_bytes integer, output_cap integer, wants_stream boolean,
    parent_request uuid, policy smallint, features smallint)
    RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint)
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE o relay_hosted.text_offers; r relay_hosted.text_requests; balance bigint; stamp timestamptz; sized integer;
    supply uuid[]; installation uuid; parent_item uuid; wire text; terms jsonb;
    parent_bound integer:=0; parent_policy smallint:=0;
BEGIN
    SELECT * INTO o FROM relay_hosted.text_offers WHERE id=oid;
    space:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF space IS NULL THEN result:='denied'; RETURN NEXT; RETURN; END IF;
    SELECT w.available_micro_usd INTO STRICT balance FROM relay_hosted.wallets w WHERE w.workspace_id=space FOR NO KEY UPDATE;
    IF relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM space THEN result:='denied'; RETURN NEXT; RETURN; END IF;
    IF op IS NOT NULL THEN
        SELECT * INTO r FROM relay_hosted.text_requests x WHERE (x.workspace_id,x.key_id,x.operation_tag)=(space,kid,op);
        IF FOUND THEN
            IF r.input_tag IS DISTINCT FROM body_tag OR r.streaming IS DISTINCT FROM wants_stream
                OR r.websocket_features IS DISTINCT FROM features THEN result:='conflict';
            ELSE rid:=r.id; result:=CASE WHEN r.closed_at IS NULL THEN 'in_progress' ELSE 'finished' END; END IF;
            space:=NULL; RETURN NEXT; RETURN;
        END IF;
    END IF;
    IF o.id IS NULL OR requested_model IS DISTINCT FROM o.model OR input_bytes IS NULL OR output_cap IS NULL
        OR wants_stream IS NULL OR input_bytes NOT BETWEEN 1 AND o.max_input_bytes OR output_cap NOT BETWEEN 0 AND o.max_output_tokens THEN
        result:=CASE WHEN parent_request IS NULL THEN 'unoffered' ELSE 'continuation' END; RETURN NEXT; RETURN;
    END IF;
    IF relay_hosted.lock_text_authority(origin,oid,kid,proof) IS DISTINCT FROM space
        OR NOT EXISTS(SELECT FROM relay_hosted.text_model_rules t WHERE t.id=o.inventory_id AND t.last_offer=oid) THEN
        result:=CASE WHEN parent_request IS NULL THEN 'unoffered' ELSE 'continuation' END; RETURN NEXT; RETURN;
    END IF;
    SELECT s.admission_epoch,s.installation_id INTO epoch,installation FROM relay_hosted.service_control s
        WHERE s.qualification_scope_ref=o.scope_id;
    SELECT i.wire_api INTO wire FROM relay_hosted.text_inventory i WHERE i.id=o.inventory_id;
    IF features IS NOT NULL AND (features NOT BETWEEN 0 AND 31 OR NOT wants_stream OR wire<>'responses'
        OR (features&1<>0)<>(parent_request IS NOT NULL) OR (features&24<>0)<>(output_cap=0)
        OR (features&16<>0 AND coalesce(policy,0) NOT BETWEEN 1 AND 3)) THEN
        result:='websocket_unavailable'; RETURN NEXT; RETURN;
    END IF;
    IF policy IS NULL OR policy NOT BETWEEN 0 AND 4 OR (policy=4 AND wire<>'responses')
        OR (policy<>0 AND wire NOT IN ('responses','messages'))
        OR (features IS NULL AND output_cap=0 AND (wants_stream OR parent_request IS NOT NULL OR policy NOT BETWEEN 1 AND 3)) THEN
        result:='cache_unavailable'; RETURN NEXT; RETURN;
    END IF;
    IF parent_request IS NOT NULL THEN
        SELECT p.item,CASE WHEN features IS NULL THEN 0 ELSE x.input_bound+x.output_bound END,x.cache_policy
        INTO parent_item,parent_bound,parent_policy
        FROM relay_hosted.text_requests x JOIN relay_hosted.text_purchase_attempts p ON p.attempt_id=x.attempt_id
        WHERE (x.id,x.workspace_id,x.key_id,x.authority_epoch)=(parent_request,space,kid,epoch)
            AND x.execution='completed' AND x.streaming AND (x.websocket_features IS NULL)=(features IS NULL);
        IF parent_item IS NULL OR NOT wants_stream THEN result:='continuation'; RETURN NEXT; RETURN; END IF;
    END IF;
    IF policy=0 AND wire='responses' AND EXISTS(SELECT FROM relay_hosted.text_cache_sale_rates c
        WHERE c.offer_id=oid AND c.default_responses_write) THEN policy:=1; END IF;
    IF features IS NOT NULL AND (parent_policy&3)<>0 THEN policy:=((policy|parent_policy)&3)::smallint; END IF;
    IF (policy<>0 OR features IS NOT NULL)
        AND (relay_hosted.current_text_supply_policy(o.scope_id,o.model)).primary_kind='subscription' THEN
        result:=CASE WHEN features IS NULL THEN 'cache_unavailable' ELSE 'websocket_unavailable' END; RETURN NEXT; RETURN;
    END IF;
    terms:=relay_hosted.text_offer_terms(o);
    IF policy<>0 AND (NOT relay_hosted.text_cache_rates_cover(policy,(terms->>'short')::numeric,(terms->>'long')::numeric)
        OR NOT terms ?| ARRAY['short','long']) THEN
        result:='cache_unavailable'; RETURN NEXT; RETURN;
    END IF;
    stamp:=clock_timestamp();
    sized:=parent_bound+input_bytes*o.tokens_per_byte+o.overhead_tokens;
    IF sized>o.max_input_bytes*o.tokens_per_byte+o.overhead_tokens THEN
        result:='continuation'; RETURN NEXT; RETURN;
    END IF;
    SELECT array_agg(p.id ORDER BY p.id) INTO supply FROM relay_hosted.text_offer_supply(o) p
        WHERE (parent_item IS NULL OR p.id=parent_item)
            AND (features IS NOT NULL OR NOT wants_stream OR relay_hosted.text_stream_available(p.id))
            AND (features IS NULL AND policy=0 OR relay_hosted.text_transport_purchase_bound(
                p,space,wants_stream,sized,output_cap,policy,features,stamp) IS NOT NULL);
    IF supply IS NULL THEN result:=CASE WHEN parent_request IS NOT NULL THEN 'continuation'
        WHEN features IS NOT NULL THEN 'websocket_unavailable'
        WHEN policy<>0 THEN 'cache_unavailable' ELSE 'unoffered' END; RETURN NEXT; RETURN; END IF;
    IF (SELECT count(*) FROM relay_hosted.text_requests x WHERE x.workspace_id=space AND x.closed_at IS NULL)>=20 THEN
        result:='capacity'; RETURN NEXT; RETURN; END IF;
    stamp:=clock_timestamp();
    IF relay_hosted.model_publication_due(installation,o.model,false,stamp) THEN
        result:='unoffered'; RETURN NEXT; RETURN;
    END IF;
    held:=relay_hosted.text_terms_bound(terms,sized,output_cap,policy);
    IF balance<held THEN result:='funds'; RETURN NEXT; RETURN; END IF;
    INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,operation_tag,input_tag,send_tag,
        input_bound,output_bound,held,started_at,claim_by,close_by,supply_items,streaming,cache_policy,websocket_features)
    VALUES(space,kid,oid,epoch,op,body_tag,claim_tag,sized,output_cap,held,stamp,
        stamp+interval '30 seconds',stamp+o.close_after_s*interval '1 second',supply,wants_stream,policy,features) RETURNING * INTO r;
    UPDATE relay_hosted.wallets w SET available_micro_usd=w.available_micro_usd-r.held,reserved_micro_usd=w.reserved_micro_usd+r.held,
        revision=w.revision+1 WHERE w.workspace_id=space;
    PERFORM relay_hosted.record_request_journal(r,'request_hold');
    result:='new'; rid:=r.id; attempt:=r.attempt_id; RETURN NEXT;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_request_api_supply(r relay_hosted.text_requests, o relay_hosted.text_offers, stamp timestamptz)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    WITH policy AS MATERIALIZED (
        SELECT p.primary_kind,p.backup_sources FROM (SELECT 1) singleton
        LEFT JOIN LATERAL relay_hosted.current_text_supply_policy((o).scope_id,(o).model) p ON true
        WHERE coalesce(p.revision,0)=(r).supply_policy_revision
            AND relay_hosted.text_pool_model_enabled((o).scope_id,(o).model)
            AND relay_hosted.key_allows_model((r).key_id,(o).model)
            AND CASE WHEN p.primary_kind='subscription' THEN (r).websocket_features IS NULL
                AND cardinality(p.backup_sources)>0
                AND relay_hosted.text_subscription_exhaustion((o).id,(r).streaming,$3) IS NOT NULL ELSE true END
    )
    SELECT s.* FROM policy p CROSS JOIN LATERAL relay_hosted.text_offer_supply(o) s
    WHERE s.id=ANY(coalesce((r).supply_items,ARRAY[(o).inventory_id]))
        AND NOT EXISTS(SELECT FROM relay_hosted.gemini_continuation_inputs c
            WHERE c.request_id=(r).id AND (c.item<>s.id OR NOT EXISTS(
                SELECT FROM relay_hosted.gemini_continuation_bindings b
                WHERE (b.parent_id,b.key_id)=(c.parent_id,(r).key_id) AND NOT b.ambiguous AND b.expires_at>$3)))
        AND ((r).websocket_features IS NOT NULL OR NOT (r).streaming OR relay_hosted.text_stream_available(s.id))
        AND (coalesce(p.primary_kind,'api')='api' OR (s.source_id=ANY(p.backup_sources)
            AND (s.input_rate<=(o).input_rate AND s.cached_rate<=(o).cached_rate AND s.output_rate<=(o).output_rate)
            AND relay_hosted.text_backup_budgeted(s.source_id)))
$$;
