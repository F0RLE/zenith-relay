-- Only call after authenticating the parent and checking the native route.
-- A cache-write meter can be separate from the ordinary input counters:
-- keep the prepared input bound in that case. Never subtract a cache hit.
CREATE FUNCTION relay_hosted.retained_text_bound(r relay_hosted.text_requests)
    RETURNS integer LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT CASE WHEN r.execution='completed' AND r.accounting='settled' AND r.basis='provider_final'
            AND r.output_tokens BETWEEN 0 AND r.output_bound
        THEN (CASE WHEN r.cache_policy=0 AND NOT r.cache_priced AND r.input_tokens BETWEEN 1 AND r.input_bound
            THEN r.input_tokens ELSE r.input_bound END + r.output_tokens)::integer
        ELSE r.input_bound+r.output_bound END
$$;
REVOKE ALL ON FUNCTION relay_hosted.retained_text_bound(relay_hosted.text_requests) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.reserve_text(origin text, oid uuid, kid uuid, proof bytea, op bytea, body_tag bytea,
    claim_tag bytea, requested_model text, input_bytes integer, output_cap integer, wants_stream boolean,
    parent_request uuid, policy smallint, features smallint)
    RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint)
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE o relay_hosted.text_offers; r relay_hosted.text_requests; balance bigint; in_flight bigint; stamp timestamptz; sized integer;
    supply relay_hosted.text_supply_cache; installation uuid; parent_item uuid; wire text; terms jsonb;
    parent_bound integer:=0; parent_policy smallint:=0; passive smallint:=0; wait_s integer;
BEGIN
    SELECT * INTO o FROM relay_hosted.text_offers WHERE id=oid;
    space:=relay_hosted.lock_text_customer(origin,kid,proof);
    IF space IS NULL THEN result:='denied'; RETURN NEXT; RETURN; END IF;
    SELECT w.available_micro_usd,w.reserved_micro_usd-w.refund_reserved_micro_usd INTO STRICT balance,in_flight
        FROM relay_hosted.wallets w WHERE w.workspace_id=space FOR NO KEY UPDATE;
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
        -- The HTTP bridge already expanded history into the sealed request.
        SELECT p.item,CASE WHEN features IS NULL THEN 0 ELSE relay_hosted.retained_text_bound(x) END,x.cache_policy
        INTO parent_item,parent_bound,parent_policy
        FROM relay_hosted.text_requests x JOIN relay_hosted.text_purchase_attempts p ON p.attempt_id=x.attempt_id
        JOIN relay_hosted.text_offers prior ON prior.id=x.offer_id AND (prior.scope_id,prior.model)=(o.scope_id,o.model)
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
    IF balance<held THEN
        result:=CASE WHEN in_flight>=held-balance THEN 'funds_held' ELSE 'funds' END;
        RETURN NEXT; RETURN;
    END IF;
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

CREATE OR REPLACE FUNCTION relay_hosted.reserve_message_thread(origin text, kid uuid, proof bytea, op bytea,
    body_tag bytea, claim_tag bytea, model_id text, input_len integer, output_cap integer, wants_stream boolean,
    policy smallint, previous_tag bytea)
    RETURNS TABLE(result text, rid uuid, attempt uuid, space uuid, epoch bigint, held bigint, offer uuid, tariff bigint)
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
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
        PERFORM FROM relay_hosted.text_message_threads t JOIN relay_hosted.text_requests r ON r.id=t.request_id
            WHERE t.parent_id=parent FOR NO KEY UPDATE OF r;
        stamp:=clock_timestamp();
        SELECT r.* INTO child FROM relay_hosted.text_message_threads t JOIN relay_hosted.text_requests r ON r.id=t.request_id
        WHERE t.parent_id=parent AND NOT t.reusable_parent AND
            (r.claimed_at IS NOT NULL OR (r.execution='reserved' AND r.claim_by>stamp))
        ORDER BY r.started_at DESC LIMIT 1;
        IF FOUND THEN result:=CASE WHEN child.closed_at IS NULL THEN 'thread_continue_in_flight'
            ELSE 'thread_already_continued' END; RETURN NEXT; RETURN; END IF;
        n:=input_len+(relay_hosted.retained_text_bound(before_turn)+o.tokens_per_byte-1)/o.tokens_per_byte;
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
