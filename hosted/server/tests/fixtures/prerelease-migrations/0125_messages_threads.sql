-- A thread profile proves create and continue on one physical Messages route.
CREATE TABLE relay_hosted.text_message_thread_checks (
    item uuid NOT NULL,
    revision bigint NOT NULL,
    workspace_id uuid NOT NULL REFERENCES relay_hosted.workspaces,
    streaming boolean NOT NULL,
    cache_policy smallint NOT NULL CHECK (cache_policy BETWEEN 0 AND 2),
    checked_at timestamptz NOT NULL,
    valid_until timestamptz NOT NULL,
    supported boolean NOT NULL DEFAULT true,
    PRIMARY KEY(item,revision,workspace_id,streaming,cache_policy,checked_at),
    FOREIGN KEY(item,revision) REFERENCES relay_hosted.text_purchase_rates,
    CHECK (valid_until>checked_at AND valid_until<=checked_at+interval '24 hours')
);
CREATE TRIGGER sealed_message_thread_checks BEFORE UPDATE OR DELETE ON relay_hosted.text_message_thread_checks
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

-- No provider IDs or messages. The owning key signs the opaque response ID.
CREATE TABLE relay_hosted.text_message_threads (
    request_id uuid PRIMARY KEY REFERENCES relay_hosted.text_requests,
    key_id uuid NOT NULL REFERENCES relay_hosted.customer_keys,
    parent_id uuid REFERENCES relay_hosted.text_requests,
    expires_at timestamptz NOT NULL,
    response_tag bytea CHECK (octet_length(response_tag)=32),
    invalidated boolean NOT NULL DEFAULT false,
    reusable_parent boolean NOT NULL DEFAULT false
);
CREATE INDEX message_thread_lookup ON relay_hosted.text_message_threads(key_id,response_tag) WHERE response_tag IS NOT NULL;
CREATE INDEX message_thread_children ON relay_hosted.text_message_threads(parent_id) WHERE parent_id IS NOT NULL;
CREATE INDEX message_thread_expiry ON relay_hosted.text_message_threads(expires_at,request_id);

CREATE FUNCTION relay_hosted.fresh_message_thread_check(p relay_hosted.text_supply_binding,space uuid,
    streaming boolean,policy smallint,stamp timestamptz)
RETURNS boolean LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT coalesce((SELECT e.supported AND e.valid_until>$5+interval '5 seconds'
        FROM relay_hosted.text_message_thread_checks e
        WHERE (e.item,e.revision,e.workspace_id,e.streaming,e.cache_policy)=((p).id,(p).rate_revision,$2,$3,$4)
            AND e.checked_at<=$5 ORDER BY e.checked_at DESC LIMIT 1),false)
        AND (NOT $3 OR EXISTS(SELECT FROM relay_hosted.text_stream_checks s WHERE s.inventory_id=(p).id))
$$;

CREATE FUNCTION relay_hosted.reserve_message_thread(origin text,kid uuid,proof bytea,op bytea,body_tag bytea,
    claim_tag bytea,model_id text,input_len integer,output_cap integer,wants_stream boolean,policy smallint,previous_tag bytea)
RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint,offer uuid,tariff bigint)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE w uuid; o relay_hosted.text_offers; before_turn relay_hosted.text_requests; prior relay_hosted.text_requests;
    parent uuid; parent_item uuid; parent_revision bigint; stamp timestamptz; n integer; child relay_hosted.text_requests;
BEGIN
    w:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF w IS NULL THEN result:='denied'; RETURN NEXT; RETURN; END IF;
    PERFORM FROM relay_hosted.wallets a WHERE a.workspace_id=w FOR NO KEY UPDATE;
    IF relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM w THEN result:='denied'; RETURN NEXT; RETURN; END IF;
    SELECT * INTO prior FROM relay_hosted.text_requests r WHERE (r.workspace_id,r.key_id,r.operation_tag)=(w,kid,op);
    IF FOUND THEN
        IF prior.input_tag IS DISTINCT FROM body_tag OR prior.streaming IS DISTINCT FROM wants_stream THEN result:='conflict';
        ELSE rid:=prior.id; result:=CASE WHEN prior.closed_at IS NULL THEN 'in_progress' ELSE 'finished' END; END IF;
        RETURN NEXT; RETURN;
    END IF;
    IF output_cap IS NULL OR output_cap<=0 OR policy IS NULL OR policy NOT BETWEEN 0 AND 2
        OR (previous_tag IS NOT NULL AND octet_length(previous_tag)<>32)
        THEN result:='thread_unsupported_request'; RETURN NEXT; RETURN; END IF;
    SELECT f.* INTO o FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_offers f ON f.id=l.id
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id AND q.workspace_id=w
        JOIN relay_hosted.text_inventory i ON i.id=l.inventory_id AND i.wire_api='messages'
        WHERE l.model=model_id AND l.public_origin=origin;
    -- Keep the listing and authority stable through reservation.
    IF o.id IS NULL OR relay_hosted.lock_text_authority(origin,o.id,kid,proof) IS DISTINCT FROM w
        OR (relay_hosted.current_text_supply_policy(o.scope_id,o.model)).primary_kind='subscription'
        THEN result:=CASE WHEN previous_tag IS NULL THEN 'thread_unsupported_request' ELSE 'thread_not_found' END;
        RETURN NEXT; RETURN;
    END IF;
    stamp:=clock_timestamp();
    n:=input_len;
    IF previous_tag IS NOT NULL THEN
        SELECT t.request_id INTO parent FROM relay_hosted.text_message_threads t
        WHERE (t.key_id,t.response_tag)=(kid,previous_tag) AND NOT t.invalidated AND t.expires_at>stamp+interval '5 seconds'
            AND NOT EXISTS(SELECT FROM relay_hosted.text_message_threads x
                WHERE (x.key_id,x.response_tag)=(kid,previous_tag) AND x.request_id<>t.request_id AND x.expires_at>stamp);
        SELECT r.* INTO before_turn FROM relay_hosted.text_requests r
        JOIN relay_hosted.text_offers f ON f.id=r.offer_id
        JOIN relay_hosted.service_control s ON s.qualification_scope_ref=f.scope_id
        WHERE (r.id,r.workspace_id,r.key_id,r.authority_epoch,f.scope_id,f.model)
            =(parent,w,kid,s.admission_epoch,o.scope_id,o.model)
            AND r.execution IN ('completed','incomplete') AND r.claimed_at IS NOT NULL;
        SELECT a.item,a.rate_revision INTO parent_item,parent_revision FROM relay_hosted.text_purchase_attempts a
            WHERE a.attempt_id=before_turn.attempt_id;
        IF parent_item IS NULL THEN result:='thread_not_found'; RETURN NEXT; RETURN; END IF;
        IF before_turn.cache_policy<>policy THEN result:='thread_fingerprint_mismatch'; RETURN NEXT; RETURN; END IF;
        -- A previous admission can only be reused after a proven no-send or
        -- a documented rejection that permits a corrected request.
        PERFORM FROM relay_hosted.text_message_threads t JOIN relay_hosted.text_requests r ON r.id=t.request_id
            WHERE t.parent_id=parent FOR NO KEY UPDATE OF r;
        stamp:=clock_timestamp();
        SELECT r.* INTO child FROM relay_hosted.text_message_threads t JOIN relay_hosted.text_requests r ON r.id=t.request_id
        WHERE t.parent_id=parent AND NOT t.reusable_parent AND
            (r.claimed_at IS NOT NULL OR (r.execution='reserved' AND r.claim_by>stamp))
        ORDER BY r.started_at DESC LIMIT 1;
        IF FOUND THEN result:=CASE WHEN child.closed_at IS NULL THEN 'thread_continue_in_flight'
            ELSE 'thread_already_continued' END; RETURN NEXT; RETURN; END IF;
        n:=input_len+(before_turn.input_bound+before_turn.output_bound+o.tokens_per_byte-1)/o.tokens_per_byte;
    END IF;
    IF n IS NULL OR n NOT BETWEEN 1 AND o.max_input_bytes THEN result:='thread_unsupported_request'; RETURN NEXT; RETURN; END IF;
    IF NOT EXISTS(SELECT FROM relay_hosted.text_offer_supply(o) p
        WHERE (parent IS NULL OR (p.id,p.rate_revision)=(parent_item,parent_revision))
            AND relay_hosted.fresh_message_thread_check(p,w,wants_stream,policy,stamp)
            AND relay_hosted.text_cache_purchase_bound(p,w,wants_stream,n*o.tokens_per_byte+o.overhead_tokens,
                output_cap,policy,stamp) IS NOT NULL)
        THEN result:=CASE WHEN parent IS NULL THEN 'thread_unsupported_request' ELSE 'thread_not_found' END;
        RETURN NEXT; RETURN;
    END IF;
    SELECT x.* INTO result,rid,attempt,space,epoch,held FROM relay_hosted.reserve_text(
        origin,o.id,kid,proof,op,body_tag,claim_tag,model_id,n,output_cap,wants_stream,NULL,policy,NULL) x;
    IF result='new' THEN
        offer:=o.id; tariff:=o.revision;
        INSERT INTO relay_hosted.text_message_threads(request_id,key_id,parent_id,expires_at)
        SELECT r.id,r.key_id,parent,r.claim_by+interval '5 minutes' FROM relay_hosted.text_requests r WHERE r.id=rid;
    END IF;
    RETURN NEXT;
END $$;

CREATE FUNCTION relay_hosted.message_thread_supply_matches(p relay_hosted.text_supply_binding,r relay_hosted.text_requests,stamp timestamptz)
RETURNS boolean LANGUAGE plpgsql STABLE STRICT SET search_path=pg_catalog AS $$
DECLARE t relay_hosted.text_message_threads;
BEGIN
    SELECT * INTO t FROM relay_hosted.text_message_threads x WHERE x.request_id=r.id;
    IF NOT FOUND THEN RETURN true; END IF;
    IF (relay_hosted.current_text_supply_policy(p.scope_id,p.model)).primary_kind='subscription'
        OR NOT relay_hosted.fresh_message_thread_check(p,r.workspace_id,r.streaming,r.cache_policy,stamp) THEN RETURN false; END IF;
    IF t.parent_id IS NULL THEN RETURN true; END IF;
    RETURN EXISTS(SELECT FROM relay_hosted.text_message_threads x
        JOIN relay_hosted.text_requests b ON b.id=x.request_id
        JOIN relay_hosted.text_purchase_attempts a ON a.attempt_id=b.attempt_id
        WHERE x.request_id=t.parent_id AND x.response_tag IS NOT NULL AND NOT x.invalidated AND x.expires_at>stamp+interval '5 seconds'
            AND (b.workspace_id,b.key_id,b.authority_epoch,b.cache_policy)=(r.workspace_id,r.key_id,r.authority_epoch,r.cache_policy)
            AND (a.item,a.rate_revision)=(p.id,p.rate_revision)
            AND NOT EXISTS(SELECT FROM relay_hosted.text_message_threads y
                WHERE (y.key_id,y.response_tag)=(x.key_id,x.response_tag) AND y.request_id<>x.request_id AND y.expires_at>stamp));
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_request_purchase_bound(p relay_hosted.text_supply_binding,r relay_hosted.text_requests,stamp timestamptz)
RETURNS bigint LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT CASE WHEN ((p).base_url NOT LIKE '%/v1/messages' OR relay_hosted.message_thread_supply_matches($1,$2,$3))
        AND (NOT EXISTS(SELECT FROM relay_hosted.gemini_cache_inputs x WHERE x.request_id=(r).id)
        OR EXISTS(SELECT FROM relay_hosted.gemini_cache_inputs x
            JOIN LATERAL relay_hosted.active_gemini_caches((r).workspace_id,(r).key_id,$3+interval '5 seconds') c ON c.id=x.cache_id
            CROSS JOIN LATERAL relay_hosted.fresh_gemini_cache_check((p).id,(p).rate_revision,(r).workspace_id,$3) e
            WHERE x.request_id=(r).id AND c.item=(p).id AND (NOT (r).streaming OR e.sse)))
    THEN relay_hosted.text_transport_purchase_bound($1,(r).workspace_id,(r).streaming,(r).input_bound,
        (r).output_bound,(r).cache_policy,(r).websocket_features,$3) END
$$;

CREATE OR REPLACE FUNCTION relay_hosted.claim_text_candidate(origin text,rid uuid,aid uuid,space uuid,kid uuid,src uuid,
    model text,auth_rev bigint,tariff_rev bigint,bound bigint,tag bytea,input_cap integer,output_cap integer,
    inventory uuid,purchase_rev bigint)
RETURNS text LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE proof bytea; o relay_hosted.text_offers; req relay_hosted.text_requests; p relay_hosted.text_supply_binding;
    stamp timestamptz; key_expires timestamptz; purchase_bound bigint; state text; installation uuid;
    policy relay_hosted.text_supply_policies; exhaustion jsonb; is_thread boolean;
BEGIN
    IF current_setting('transaction_isolation')<>'read committed' THEN RETURN 'denied'; END IF;
    SELECT x.* INTO o FROM relay_hosted.text_offers x JOIN relay_hosted.text_requests r ON r.offer_id=x.id
        WHERE r.id=rid AND r.attempt_id=aid AND r.workspace_id=space AND r.key_id=kid;
    IF NOT FOUND OR (o.model,o.revision,o.max_input_bytes)<>(model,tariff_rev,input_cap) THEN RETURN 'denied'; END IF;
    SELECT k.verifier,k.expires_at INTO proof,key_expires FROM relay_hosted.customer_keys k WHERE k.id=kid AND k.workspace_id=space;
    IF proof IS NULL OR relay_hosted.lock_text_authority(origin,o.id,kid,proof) IS DISTINCT FROM space THEN RETURN 'denied'; END IF;
    SELECT s.installation_id INTO installation FROM relay_hosted.service_control s
        WHERE s.qualification_scope_ref=o.scope_id AND s.admission_epoch=auth_rev;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    PERFORM FROM relay_hosted.text_model_rules r WHERE r.id=inventory AND r.admitted AND r.purchase_revision=purchase_rev FOR SHARE;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    SELECT * INTO req FROM relay_hosted.text_requests r
        WHERE (r.id,r.attempt_id,r.workspace_id,r.key_id,r.offer_id,r.held,r.send_tag,r.output_bound)
            =(rid,aid,space,kid,o.id,bound,tag,output_cap) AND r.authority_epoch=auth_rev AND r.execution='reserved'
            AND inventory=ANY(coalesce(r.supply_items,ARRAY[o.inventory_id])) FOR UPDATE;
    IF NOT FOUND THEN RETURN 'denied'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||src::text,0));
    PERFORM pg_advisory_xact_lock(hashtextextended('text-workspace-dispatch:'||space::text,0));
    stamp:=clock_timestamp();
    SELECT * INTO p FROM relay_hosted.text_request_api_supply(req,o,stamp) x
        WHERE x.id=inventory AND x.source_id=src AND x.rate_revision=purchase_rev;
    IF NOT FOUND OR req.claim_by<=stamp OR least(p.valid_until,p.scope_expires_at,key_expires)<=stamp
        OR relay_hosted.qualified_key_workspace(origin,kid,proof) IS DISTINCT FROM space
        OR relay_hosted.model_publication_due(installation,o.model,true,stamp) THEN RETURN 'denied'; END IF;
    is_thread:=p.base_url LIKE '%/v1/messages'
        AND EXISTS(SELECT FROM relay_hosted.text_message_threads t WHERE t.request_id=rid);
    purchase_bound:=relay_hosted.text_request_purchase_bound(p,req,stamp);
    state:=relay_hosted.text_source_state(src,p.model,purchase_bound,stamp);
    IF state='busy' THEN RETURN 'busy'; END IF;
    IF state IS DISTINCT FROM 'ready' THEN RETURN 'denied'; END IF;
    IF relay_hosted.text_workspace_dispatch_full(space)
        OR relay_hosted.text_dispatch_preceded(origin,req,src,installation,stamp) THEN RETURN 'busy'; END IF;
    stamp:=clock_timestamp();
    IF req.claim_by<=stamp OR least(p.valid_until,p.scope_expires_at,key_expires)<=stamp
        OR relay_hosted.model_publication_due(installation,o.model,true,stamp)
        OR ((req.cache_policy<>0 OR req.websocket_features IS NOT NULL OR is_thread) AND
            relay_hosted.text_request_purchase_bound(p,req,stamp) IS DISTINCT FROM purchase_bound)
        OR relay_hosted.text_source_state(src,p.model,purchase_bound,stamp) IS DISTINCT FROM 'ready' THEN RETURN 'denied'; END IF;
    policy:=relay_hosted.current_text_supply_policy(o.scope_id,o.model);
    IF policy.primary_kind='subscription' THEN
        IF req.cache_policy<>0 OR req.websocket_features IS NOT NULL OR is_thread THEN RETURN 'denied'; END IF;
        exhaustion:=relay_hosted.text_subscription_exhaustion(o.id,req.streaming,stamp);
        IF exhaustion IS NULL THEN RETURN 'denied'; END IF;
    END IF;
    UPDATE relay_hosted.text_requests SET execution='dispatched',claimed_at=stamp,dispatch_wait_until=NULL WHERE id=rid;
    INSERT INTO relay_hosted.text_purchase_attempts(attempt_id,item,rate_revision,month_utc,bound_micro_usd,
        backup_policy_revision,backup_exhaustion)
    VALUES(aid,p.id,p.rate_revision,date_trunc('month',stamp AT TIME ZONE 'UTC')::date,purchase_bound,
        CASE WHEN exhaustion IS NOT NULL THEN policy.revision END,exhaustion);
    RETURN 'claimed';
END $$;

CREATE FUNCTION relay_hosted.capture_message_thread_terminal(oid uuid,rid uuid,aid uuid,kind text,inputs bigint,cached bigint,
    outputs bigint,elapsed integer,cache jsonb,response_tag bytea)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
    IF kind NOT IN ('completed','incomplete') OR octet_length(response_tag) IS DISTINCT FROM 32 THEN RETURN false; END IF;
    IF NOT relay_hosted.capture_text_terminal(oid,rid,aid,kind,inputs,cached,outputs,elapsed,NULL,NULL,cache) THEN RETURN false; END IF;
    UPDATE relay_hosted.text_message_threads t SET response_tag=capture_message_thread_terminal.response_tag,
        expires_at=r.claimed_at+interval '5 minutes'
    FROM relay_hosted.text_requests r
    WHERE (t.request_id,r.id)=(rid,rid) AND r.claimed_at IS NOT NULL AND t.response_tag IS NULL
        AND r.claimed_at+interval '5 minutes'>clock_timestamp();
    RETURN true;
END $$;

CREATE FUNCTION relay_hosted.reject_message_thread(oid uuid,rid uuid,aid uuid,tag bytea,code text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE parent uuid; has_usage boolean;
BEGIN
    -- Only recognized 400/404 rejections reach this path. A status alone
    -- or an SSE error after any progress does not prove zero execution.
    IF code IS NULL OR code NOT IN ('thread_not_found','thread_already_continued','thread_continue_in_flight',
        'thread_fingerprint_mismatch','thread_unsupported_request') THEN RETURN false; END IF;
    SELECT t.parent_id,num_nonnulls(r.input_tokens,r.cached_tokens,r.output_tokens)<>0
        OR EXISTS(SELECT FROM relay_hosted.text_cache_evidence c WHERE c.request_id=r.id)
    INTO parent,has_usage FROM relay_hosted.text_message_threads t JOIN relay_hosted.text_requests r ON r.id=t.request_id
        WHERE (r.id,r.attempt_id,r.offer_id,r.send_tag)=(rid,aid,oid,tag) AND r.claimed_at IS NOT NULL
        FOR NO KEY UPDATE OF r;
    IF NOT FOUND THEN RETURN false; END IF;
    -- Unlike an in-stream failure, this rejection can occur on a JSON request.
    INSERT INTO relay_hosted.text_terminal_evidence(request_id,outcome,input_tokens,cached_tokens,output_tokens,observed_at)
        SELECT rid,'failed',0,0,0,clock_timestamp() WHERE NOT has_usage ON CONFLICT (request_id) DO NOTHING;
    IF NOT FOUND AND NOT EXISTS(SELECT FROM relay_hosted.text_terminal_evidence e
        WHERE (e.request_id,e.outcome,e.input_tokens,e.cached_tokens,e.output_tokens)=(rid,'failed',0,0,0))
        THEN RETURN false; END IF;
    IF code='thread_not_found' THEN
        UPDATE relay_hosted.text_message_threads SET invalidated=true WHERE request_id=parent;
    ELSIF code IN ('thread_continue_in_flight','thread_fingerprint_mismatch','thread_unsupported_request') THEN
        UPDATE relay_hosted.text_message_threads SET reusable_parent=true WHERE request_id=rid;
    END IF;
    RETURN true;
END $$;

CREATE FUNCTION relay_hosted.purge_message_threads()
RETURNS void LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path=pg_catalog AS $$
    DELETE FROM relay_hosted.text_message_threads WHERE request_id IN (
        SELECT request_id FROM relay_hosted.text_message_threads WHERE expires_at<=statement_timestamp()
        ORDER BY expires_at,request_id LIMIT 128 FOR UPDATE SKIP LOCKED
    )
$$;

CREATE FUNCTION relay_hosted.message_thread_catalog(o relay_hosted.text_offers,space uuid)
RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    WITH modes AS (
        SELECT mode,streaming,ttl FROM (VALUES (false,'json'),(true,'sse')) t(streaming,mode)
        CROSS JOIN (VALUES (0::smallint,'plain'),(1::smallint,'5m'),(2::smallint,'1h')) c(policy,ttl)
        WHERE (relay_hosted.current_text_supply_policy((o).scope_id,(o).model)).primary_kind IS DISTINCT FROM 'subscription'
            AND (policy=0 OR EXISTS(SELECT FROM relay_hosted.text_cache_sale_rates c WHERE c.offer_id=(o).id
                AND relay_hosted.text_cache_rates_cover(policy,c.short_rate,c.long_rate)))
            AND EXISTS(SELECT FROM relay_hosted.text_offer_supply(o) p
                WHERE relay_hosted.fresh_message_thread_check(p,space,streaming,policy,statement_timestamp())
                    AND relay_hosted.text_cache_purchase_bound(p,space,streaming,1,1,policy,statement_timestamp()) IS NOT NULL)
    )
    SELECT CASE WHEN count(*)>0 THEN jsonb_build_object(
        'json',coalesce(jsonb_agg(ttl ORDER BY ttl DESC) FILTER (WHERE mode='json'),'[]'),
        'sse',coalesce(jsonb_agg(ttl ORDER BY ttl DESC) FILTER (WHERE mode='sse'),'[]')) END FROM modes
$$;

CREATE OR REPLACE FUNCTION relay_hosted.key_text_catalog(origin text,kid uuid,proof bytea,websocket_enabled boolean)
RETURNS jsonb LANGUAGE sql STABLE STRICT SECURITY DEFINER SET search_path=pg_catalog AS $$
    WITH authorized AS (SELECT relay_hosted.qualified_key_workspace(origin,kid,proof) AS space)
    SELECT CASE WHEN space IS NOT NULL THEN (SELECT coalesce(jsonb_agg(
        jsonb_build_object('id',l.model,'object','model',
            'max_input_bytes',o.max_input_bytes,'max_output_tokens',o.max_output_tokens)
            || CASE WHEN i.wire_api='responses' THEN '{}'::jsonb ELSE jsonb_build_object('wire_api',i.wire_api) END
            || CASE WHEN c.terms IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('cache_write',c.terms) END
            || CASE WHEN w.profiles IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('websocket',w.profiles) END
            || CASE WHEN g.terms IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('cached_contents',g.terms) END
            || CASE WHEN m.terms IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('message_threads',m.terms) END
        ORDER BY l.model),'[]')
        FROM relay_hosted.active_text_listings l
        JOIN relay_hosted.text_inventory i ON i.id=l.item
        JOIN relay_hosted.text_offers o ON o.id=l.id
        JOIN relay_hosted.qualification_subjects q ON q.scope_id=l.scope_id
        CROSS JOIN LATERAL (SELECT relay_hosted.text_cache_catalog(o,space,i.wire_api) AS terms) c
        CROSS JOIN LATERAL (SELECT CASE WHEN $4 AND i.wire_api='responses'
            THEN relay_hosted.text_websocket_catalog(o,space) END AS profiles) w
        CROSS JOIN LATERAL (SELECT CASE WHEN i.wire_api='gemini' THEN relay_hosted.gemini_cache_catalog(o,space) END AS terms) g
        CROSS JOIN LATERAL (SELECT CASE WHEN i.wire_api='messages' THEN relay_hosted.message_thread_catalog(o,space) END AS terms) m
        WHERE q.workspace_id=space AND l.public_origin=origin) END FROM authorized
$$;

REVOKE ALL ON FUNCTION
    relay_hosted.fresh_message_thread_check(relay_hosted.text_supply_binding,uuid,boolean,smallint,timestamptz),
    relay_hosted.reserve_message_thread(text,uuid,bytea,bytea,bytea,bytea,text,integer,integer,boolean,smallint,bytea),
    relay_hosted.message_thread_supply_matches(relay_hosted.text_supply_binding,relay_hosted.text_requests,timestamptz),
    relay_hosted.capture_message_thread_terminal(uuid,uuid,uuid,text,bigint,bigint,bigint,integer,jsonb,bytea),
    relay_hosted.reject_message_thread(uuid,uuid,uuid,bytea,text),
    relay_hosted.purge_message_threads(),
    relay_hosted.message_thread_catalog(relay_hosted.text_offers,uuid) FROM PUBLIC;
