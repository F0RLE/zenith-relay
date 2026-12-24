-- The migration owner sets the shared ceilings. Executors can check for a
-- stale config, but cannot write policy, grant a route or change a price.
CREATE TABLE relay_hosted.text_admission_policy (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    workspace_ceiling integer CHECK (workspace_ceiling BETWEEN 1 AND 1024),
    wait_seconds integer NOT NULL DEFAULT 30 CHECK (wait_seconds BETWEEN 1 AND 30)
);
INSERT INTO relay_hosted.text_admission_policy DEFAULT VALUES;
REVOKE ALL ON relay_hosted.text_admission_policy FROM PUBLIC;

CREATE FUNCTION relay_hosted.text_admission_matches(ceiling integer, seconds integer)
    RETURNS boolean LANGUAGE sql STABLE SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.text_admission_policy
        WHERE singleton AND workspace_ceiling IS NOT DISTINCT FROM ceiling AND wait_seconds=seconds)
$$;
REVOKE ALL ON FUNCTION relay_hosted.text_admission_matches(integer,integer) FROM PUBLIC;

-- Same pulse contract, with a parked count up to the existing total guard.
CREATE OR REPLACE FUNCTION relay_hosted.executor_pulse(origin text, instance_id uuid, turns integer, slots integer,
    queued integer, storage bigint, routes jsonb) RETURNS void
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE iid uuid; auth_epoch bigint;
BEGIN
    SELECT i.id,i.authorization_epoch INTO iid,auth_epoch FROM relay_hosted.installations i
        JOIN relay_hosted.service_control c ON c.installation_id=i.id
        WHERE i.public_origin=origin AND i.setup_state='claimed' AND c.restore_operation IS NULL;
    IF iid IS NULL OR instance_id IS NULL OR coalesce(turns,-1) NOT BETWEEN 0 AND 1024
        OR coalesce(slots,-1) NOT BETWEEN 0 AND 1024 OR coalesce(queued,-1) NOT BETWEEN 0 AND 1024
        OR turns::bigint+queued>1024 OR storage NOT BETWEEN 0 AND 9007199254740991
        OR jsonb_typeof(routes) IS DISTINCT FROM 'object' OR octet_length(routes::text)>65536
        OR EXISTS (SELECT FROM jsonb_each(routes) r WHERE r.key !~ '^[0-9a-f]{64}$'
            OR jsonb_typeof(r.value)<>'object'
            OR r.value - ARRAY['connect_ms','tunnel_ms','tls_ms','up_bps','down_bps','capacity']<>'{}'
            OR EXISTS (SELECT FROM jsonb_each(r.value) n WHERE n.value::text !~ '^[0-9]{1,15}$'))
        THEN RETURN; END IF;
    DELETE FROM relay_hosted.executor_pressure WHERE installation_id=iid
        AND (epoch<>auth_epoch OR observed_at<clock_timestamp()-interval '30 seconds');
    IF (SELECT count(*) FROM relay_hosted.executor_pressure WHERE installation_id=iid AND instance<>instance_id)>=16
        THEN RETURN; END IF;
    INSERT INTO relay_hosted.executor_pressure VALUES
        (iid,auth_epoch,instance_id,clock_timestamp(),turns,slots,queued,storage,routes)
    ON CONFLICT (installation_id,instance) DO UPDATE SET observed_at=excluded.observed_at,
        epoch=excluded.epoch,active=excluded.active,capacity=excluded.capacity,waiting=excluded.waiting,
        storage_mib=excluded.storage_mib,proxies=excluded.proxies;
END $$;

-- Use only the current installation's live windows. NULL is a cold start,
-- not a reported stop. A stop still permits one already funded turn to drain.
CREATE FUNCTION relay_hosted.text_executor_window()
    RETURNS integer LANGUAGE sql STABLE SET search_path TO 'pg_catalog'
AS $$
    SELECT sum(p.capacity)::integer FROM relay_hosted.executor_pressure p
    JOIN relay_hosted.installations i ON i.id=p.installation_id AND i.authorization_epoch=p.epoch
    WHERE i.singleton AND p.observed_at>statement_timestamp()-interval '10 seconds'
$$;
REVOKE ALL ON FUNCTION relay_hosted.text_executor_window() FROM PUBLIC;

CREATE INDEX text_workspace_open ON relay_hosted.text_requests(workspace_id) WHERE closed_at IS NULL;

-- Under the wallet lock, return the wait budget or NULL to refuse the hold.
-- The first turn already cleared local pressure. Only concurrent work needs
-- the shared pressure sample; never read the customer's closed history.
CREATE FUNCTION relay_hosted.text_reservation_wait(space uuid)
    RETURNS integer LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
DECLARE cap integer; seconds integer; outstanding integer;
BEGIN
    SELECT coalesce(p.workspace_ceiling,1024),p.wait_seconds,
        (SELECT count(*) FROM relay_hosted.text_requests r WHERE r.workspace_id=space AND r.closed_at IS NULL)
        INTO STRICT cap,seconds,outstanding FROM relay_hosted.text_admission_policy p WHERE p.singleton;
    IF outstanding>=cap THEN RETURN NULL; END IF;
    IF outstanding>0 AND outstanding>=coalesce(2*relay_hosted.text_executor_window(),20) THEN RETURN NULL; END IF;
    RETURN seconds;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.text_reservation_wait(uuid) FROM PUBLIC;

ALTER TABLE relay_hosted.text_workspace_dispatch_limits
    DROP CONSTRAINT text_workspace_dispatch_limits_max_active_check,
    ADD CONSTRAINT text_workspace_dispatch_limits_max_active_check CHECK (max_active BETWEEN 1 AND 1024);

CREATE OR REPLACE FUNCTION relay_hosted.text_workspace_dispatch_full(space uuid)
    RETURNS boolean LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
DECLARE running integer; cap integer;
BEGIN
    SELECT count(*) INTO running FROM relay_hosted.text_requests r
        WHERE r.workspace_id=space AND r.closed_at IS NULL AND r.execution IN ('dispatched','uncertain');
    IF running=0 THEN RETURN false; END IF;
    SELECT least(p.workspace_ceiling,d.max_active,1024) INTO STRICT cap
        FROM relay_hosted.text_admission_policy p
        LEFT JOIN relay_hosted.text_workspace_dispatch_limits d ON d.workspace_id=space
        WHERE p.singleton;
    IF running>=cap THEN RETURN true; END IF;
    -- Reserve room for another tenant on wider windows. Contention on a
    -- particular route is already ordered by text_dispatch_preceded; don't
    -- scan unrelated queues or penalize independent suppliers here.
    cap:=coalesce(relay_hosted.text_executor_window(),2);
    RETURN running>=cap-(cap>2)::integer;
END $$;

-- Preserve the complete financial and supply checks of 0137, changing
-- only the outstanding-request guard and the immutable claim deadline.
CREATE OR REPLACE FUNCTION relay_hosted.reserve_text(origin text, oid uuid, kid uuid, proof bytea, op bytea, body_tag bytea,
    claim_tag bytea, requested_model text, input_bytes integer, output_cap integer, wants_stream boolean,
    parent_request uuid, policy smallint, features smallint)
    RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint)
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE o relay_hosted.text_offers; r relay_hosted.text_requests; balance bigint; stamp timestamptz; sized integer;
    supply relay_hosted.text_supply_cache; installation uuid; parent_item uuid; wire text; terms jsonb;
    parent_bound integer:=0; parent_policy smallint:=0; passive smallint:=0; wait_s integer;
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
    sized:=parent_bound+input_bytes*o.tokens_per_byte+o.overhead_tokens;
    IF sized>o.max_input_bytes*o.tokens_per_byte+o.overhead_tokens THEN
        result:='continuation'; RETURN NEXT; RETURN;
    END IF;
    IF parent_item IS NULL AND features IS NULL AND policy=0 THEN
        supply:=relay_hosted.prepare_text_supply(o,wants_stream);
    ELSE
        supply:=relay_hosted.capture_text_supply(o,wants_stream,space,sized,output_cap,policy,features,parent_item,clock_timestamp());
    END IF;
    IF supply.snapshot IS NULL THEN result:=CASE WHEN parent_request IS NOT NULL THEN 'continuation'
        WHEN features IS NOT NULL THEN 'websocket_unavailable'
        WHEN policy<>0 THEN 'cache_unavailable' ELSE 'unoffered' END; RETURN NEXT; RETURN; END IF;
    wait_s:=relay_hosted.text_reservation_wait(space);
    IF wait_s IS NULL THEN
        result:='capacity'; RETURN NEXT; RETURN; END IF;
    IF policy=0 AND features IS NULL AND wire='responses' AND terms ?| ARRAY['short','long'] AND supply.has_account THEN
        passive:=(terms?'short')::integer+2*(terms?'long')::integer;
    END IF;
    stamp:=clock_timestamp();
    IF relay_hosted.model_publication_due(installation,o.model,false,stamp) THEN
        result:='unoffered'; RETURN NEXT; RETURN;
    END IF;
    held:=relay_hosted.text_terms_bound(terms,sized,output_cap,policy|passive);
    IF balance<held THEN result:='funds'; RETURN NEXT; RETURN; END IF;
    INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,operation_tag,input_tag,send_tag,
        input_bound,output_bound,held,started_at,claim_by,close_by,supply_set_id,streaming,cache_policy,websocket_features,account_write_mask)
    VALUES(space,kid,oid,epoch,op,body_tag,claim_tag,sized,output_cap,held,stamp,
        stamp+wait_s*interval '1 second',
        stamp+o.close_after_s*interval '1 second',supply.snapshot,wants_stream,policy,features,passive)
    RETURNING * INTO r;
    UPDATE relay_hosted.wallets w SET available_micro_usd=w.available_micro_usd-r.held,reserved_micro_usd=w.reserved_micro_usd+r.held,
        revision=w.revision+1 WHERE w.workspace_id=space;
    PERFORM relay_hosted.record_request_journal(r,'request_hold');
    result:='new'; rid:=r.id; attempt:=r.attempt_id; RETURN NEXT;
END $$;

-- Images and cache mutations claim immediately. They share the financial
-- guard, not the waiting deadline or the model-specific cache inventory cap.
CREATE OR REPLACE FUNCTION relay_hosted.claim_image_request(origin text, kid uuid, proof bytea, op bytea, body_tag bytea, send_tag bytea, selected uuid, bytes integer, image_action text) RETURNS jsonb
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE w uuid; bal bigint; stamp timestamptz; live_until timestamptz; rev bigint; iid uuid;
    o relay_hosted.text_offers; a relay_hosted.image_generation_offers; r relay_hosted.text_requests;
    prior jsonb; source_state text;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed' OR bytes NOT BETWEEN 1 AND 8000
        OR octet_length(op)<>32 OR octet_length(body_tag)<>32 OR octet_length(send_tag)<>32
        OR image_action NOT IN ('generate','edit')
        THEN RETURN '{"result":"invalid"}'; END IF;
    w:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF w IS NULL THEN RETURN '{"result":"denied"}'; END IF;
    SELECT available_micro_usd INTO STRICT bal FROM relay_hosted.wallets WHERE workspace_id=w FOR NO KEY UPDATE;
    SELECT least(k.expires_at,q.expires_at),s.admission_epoch,s.installation_id INTO live_until,rev,iid
        FROM relay_hosted.customer_keys k JOIN relay_hosted.configuration_revisions q ON q.id=k.scope_id
        JOIN relay_hosted.service_control s ON s.qualification_scope_ref=q.id
        WHERE k.id=kid AND k.workspace_id=w AND k.paused_at IS NULL AND k.revoked_at IS NULL FOR SHARE OF k;
    IF NOT FOUND OR live_until<=clock_timestamp() OR relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM w
        THEN RETURN '{"result":"denied"}'; END IF;
    prior:=relay_hosted.image_generation_repeat(w,kid,op,body_tag);
    IF prior IS NOT NULL THEN RETURN prior; END IF;
    SELECT x.* INTO o FROM relay_hosted.text_offers x
        JOIN relay_hosted.image_generation_offers f ON f.offer_id=x.id WHERE x.id=selected AND f.action=image_action;
    IF NOT FOUND OR NOT relay_hosted.key_allows_model(kid,o.model) THEN RETURN '{"result":"unoffered"}'; END IF;
    PERFORM pg_advisory_xact_lock_shared(98653249,1);
    PERFORM pg_advisory_xact_lock_shared(relay_hosted.text_supply_lock_key(o.scope_id,o.model));
    PERFORM pg_advisory_xact_lock_shared(hashtextextended('image-publication:'||o.scope_id::text||':'||o.model,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||o.source_id::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('text-workspace-dispatch:'||w::text,0));
    stamp:=clock_timestamp();
    IF live_until<=stamp THEN RETURN '{"result":"denied"}'; END IF;
    SELECT f.* INTO a FROM relay_hosted.live_image_offers(origin,stamp) f WHERE f.offer_id=selected;
    IF NOT FOUND THEN RETURN '{"result":"unoffered"}'; END IF;
    IF bal<a.price_micro_usd THEN RETURN '{"result":"funds"}'; END IF;
    source_state:=relay_hosted.text_source_state(o.source_id,o.model,a.purchase_bound_micro_usd,stamp);
    IF source_state IS DISTINCT FROM 'ready' OR relay_hosted.text_workspace_dispatch_full(w)
        OR relay_hosted.text_reservation_wait(w) IS NULL
        THEN RETURN '{"result":"capacity"}'; END IF;

    INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,operation_tag,input_tag,send_tag,
        input_bound,output_bound,held,started_at,claim_by,close_by,claimed_at,execution,image_generation)
    VALUES(w,kid,selected,rev,op,body_tag,send_tag,bytes,0,a.price_micro_usd,stamp,stamp+interval '30 seconds',
        stamp+o.close_after_s*interval '1 second',stamp,'dispatched',true) RETURNING * INTO r;
    UPDATE relay_hosted.wallets SET available_micro_usd=available_micro_usd-r.held,reserved_micro_usd=reserved_micro_usd+r.held,
        revision=revision+1 WHERE workspace_id=w;
    PERFORM relay_hosted.record_request_journal(r,'request_hold');
    PERFORM relay_hosted.reserve_image_purchase(r.id,iid,o.source_id,selected,a.purchase_bound_micro_usd,stamp);
    RETURN jsonb_build_object('result','claimed','rid',r.id);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.claim_gemini_cache(origin text, kid uuid, proof bytea, op bytea, body_tag bytea, send_tag bytea, model_id text, target uuid, bytes integer, lifetime_end bigint, expected_item uuid, purchase_rev bigint) RETURNS jsonb
    LANGUAGE plpgsql SECURITY DEFINER
    SET search_path TO 'pg_catalog'
    AS $$
DECLARE w uuid; c relay_hosted.gemini_cached_contents; o relay_hosted.text_offers; r relay_hosted.text_requests;
    p relay_hosted.text_supply_binding; sale relay_hosted.gemini_cache_sale_rates; cost relay_hosted.gemini_cache_purchase_rates;
    control relay_hosted.service_control; prior jsonb; src uuid; balance bigint; state text; action text;
    expires timestamptz:=to_timestamp(lifetime_end/1e6); stamp timestamptz; storage_from timestamptz;
    key_expires timestamptz; sized integer; seconds numeric; held bigint; purchase_bound bigint;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed' OR op IS NULL THEN RETURN '{"result":"invalid"}'; END IF;
    w:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF w IS NULL THEN RETURN '{"result":"denied"}'; END IF;
    SELECT available_micro_usd INTO STRICT balance FROM relay_hosted.wallets WHERE workspace_id=w FOR NO KEY UPDATE;
    SELECT k.expires_at INTO key_expires FROM relay_hosted.customer_keys k WHERE (k.id,k.workspace_id)=(kid,w);
    IF key_expires<=clock_timestamp() OR relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM w
        THEN RETURN '{"result":"denied"}'; END IF;
    prior:=relay_hosted.gemini_cache_repeat(w,kid,op,body_tag);
    IF prior IS NOT NULL THEN RETURN prior; END IF;
    IF target IS NOT NULL THEN
        SELECT x.* INTO c FROM relay_hosted.active_gemini_caches(w,kid,clock_timestamp()) x WHERE x.id=target;
        IF NOT FOUND THEN RETURN '{"result":"missing"}'; END IF;
        SELECT i.model INTO model_id FROM relay_hosted.text_inventory i WHERE i.id=c.item;
    END IF;
    action:=CASE WHEN target IS NULL THEN 'create' WHEN expires IS NULL THEN 'delete' ELSE 'update' END;
    o:=relay_hosted.gemini_cache_offer(origin,w,model_id);
    IF o.id IS NULL OR (c.item IS NOT NULL AND c.item<>expected_item)
        OR relay_hosted.lock_text_authority(origin,o.id,kid,proof) IS DISTINCT FROM w
        OR NOT EXISTS(SELECT FROM relay_hosted.text_model_rules z WHERE z.id=o.inventory_id AND z.last_offer=o.id)
        THEN RETURN '{"result":"unoffered"}'; END IF;
    SELECT * INTO STRICT control FROM relay_hosted.service_control WHERE qualification_scope_ref=o.scope_id;
    SELECT s.source_id INTO src FROM relay_hosted.text_inventory s JOIN relay_hosted.text_model_rules z ON z.id=s.id
        WHERE s.id=expected_item AND z.admitted AND z.purchase_revision=purchase_rev FOR SHARE OF z;
    IF NOT FOUND THEN RETURN '{"result":"unoffered"}'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||src::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('text-workspace-dispatch:'||w::text,0));
    stamp:=clock_timestamp();
    IF key_expires<=stamp OR relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM w
        THEN RETURN '{"result":"denied"}'; END IF;
    IF target IS NOT NULL AND c.expires_at<=stamp THEN RETURN '{"result":"missing"}'; END IF;
    IF (target IS NULL AND (expires IS NULL OR bytes NOT BETWEEN 1 AND o.max_input_bytes))
        OR (expires IS NOT NULL AND (expires<=stamp+interval '5 seconds' OR expires>stamp+interval '1 hour'))
        THEN RETURN '{"result":"invalid"}'; END IF;
    SELECT x.* INTO p FROM relay_hosted.text_offer_supply(o) x
        WHERE x.id=expected_item AND x.rate_revision=purchase_rev AND least(x.valid_until,x.scope_expires_at)>stamp;
    SELECT * INTO sale FROM relay_hosted.gemini_cache_sale_rates WHERE offer_id=o.id;
    SELECT * INTO cost FROM relay_hosted.gemini_cache_purchase_rates b WHERE (b.item,b.revision)=(p.id,p.rate_revision);
    IF cost.item IS NULL OR sale.offer_id IS NULL
        OR NOT EXISTS(SELECT FROM relay_hosted.fresh_gemini_cache_check(p.id,p.rate_revision,w,stamp))
        OR (relay_hosted.current_text_supply_policy(o.scope_id,o.model)).primary_kind='subscription'
        OR relay_hosted.model_publication_due(control.installation_id,o.model,true,stamp)
        THEN RETURN '{"result":"unoffered"}'; END IF;
    IF relay_hosted.text_reservation_wait(w) IS NULL
        OR relay_hosted.text_workspace_dispatch_full(w)
        OR (target IS NULL AND (SELECT count(*) FROM (
            SELECT a.id FROM relay_hosted.gemini_cached_contents a WHERE a.workspace_id=w AND a.purge_after>stamp
            UNION ALL
            SELECT g.cache_id FROM relay_hosted.gemini_cache_commands g JOIN relay_hosted.text_requests a ON a.id=g.request_id
            WHERE g.action='create' AND a.workspace_id=w AND g.expires_at>stamp AND a.execution<>'completed'
        ) active)>=16) THEN RETURN '{"result":"capacity"}'; END IF;
    storage_from:=CASE WHEN expires IS NOT NULL THEN coalesce(c.paid_until,stamp-interval '5 seconds') END;
    seconds:=coalesce(extract(epoch FROM expires-storage_from),0);
    sized:=coalesce(c.tokens,bytes*o.tokens_per_byte+o.overhead_tokens);
    held:=relay_hosted.gemini_storage_value(sized,seconds,CASE WHEN target IS NULL THEN sale.creation_rate ELSE 0 END,sale.storage_rate);
    purchase_bound:=relay_hosted.gemini_storage_value(sized,seconds,CASE WHEN target IS NULL THEN cost.creation_rate ELSE 0 END,cost.storage_rate);
    IF balance<held THEN RETURN '{"result":"funds"}'; END IF;
    r.workspace_id:=w; r.started_at:=stamp; r.id:=gen_random_uuid(); r.authority_epoch:=control.admission_epoch;
    state:=relay_hosted.text_source_state(src,model_id,purchase_bound,stamp);
    IF state='blocked' THEN RETURN '{"result":"unoffered"}'; END IF;
    IF state IS DISTINCT FROM 'ready' OR relay_hosted.text_dispatch_preceded(origin,r,src,control.installation_id,stamp)
        THEN RETURN '{"result":"capacity"}'; END IF;
    INSERT INTO relay_hosted.text_requests(id,workspace_id,key_id,offer_id,authority_epoch,operation_tag,input_tag,send_tag,
        input_bound,output_bound,held,started_at,claim_by,close_by,supply_items,streaming,gemini_storage,execution,claimed_at)
    VALUES(r.id,w,kid,o.id,r.authority_epoch,op,body_tag,send_tag,sized,0,held,stamp,stamp+interval '30 seconds',
        stamp+o.close_after_s*interval '1 second',ARRAY[p.id],false,true,'dispatched',stamp) RETURNING * INTO r;
    INSERT INTO relay_hosted.gemini_cache_commands(request_id,cache_id,action,expires_at,storage_from)
        VALUES(r.id,coalesce(target,r.id),action,expires,storage_from);
    IF target IS NOT NULL THEN
        UPDATE relay_hosted.gemini_cached_contents SET last_command=r.id,purge_after=greatest(purge_after,expires,r.close_by)
            WHERE id=target;
        IF NOT FOUND THEN RAISE EXCEPTION 'cache expired during claim'; END IF;
    END IF;
    UPDATE relay_hosted.wallets SET available_micro_usd=available_micro_usd-held,reserved_micro_usd=reserved_micro_usd+held,
        revision=revision+1 WHERE workspace_id=w;
    PERFORM relay_hosted.record_request_journal(r,'request_hold');
    INSERT INTO relay_hosted.text_purchase_attempts(attempt_id,item,rate_revision,month_utc,bound_micro_usd)
        VALUES(r.attempt_id,p.id,p.rate_revision,date_trunc('month',stamp AT TIME ZONE 'UTC')::date,purchase_bound);
    RETURN jsonb_build_object('result','claimed','rid',r.id,'attempt',r.attempt_id,'offer',o.id);
END $$;
