-- A price edit can commit while an eligibility query is running. Keep the
-- complete evidence from that query. Only the lookup/insert race below may
-- take a newer snapshot; it must not re-read mutable business data.
CREATE FUNCTION relay_hosted.save_text_supply(scope uuid, members uuid[], prices bigint[], revisions bigint[])
    RETURNS bigint LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
DECLARE digest bytea; found_id bigint; slot integer;
BEGIN
    IF cardinality(members) NOT BETWEEN 1 AND 10000 OR array_ndims(members)<>1
        OR EXISTS(SELECT FROM generate_subscripts(members,1) n WHERE members[n]<=members[n-1]) THEN
        RAISE EXCEPTION 'invalid canonical supply set' USING ERRCODE='22023';
    END IF;
    digest:=relay_hosted.text_supply_fingerprint(members,prices,revisions);
    LOOP
        SELECT min(s.id) FILTER (WHERE (s.items,s.rates,s.rules)=(members,prices,revisions)),
            coalesce(max(s.collision)+1,0) INTO found_id,slot
        FROM (SELECT * FROM relay_hosted.text_supply_sets b
              WHERE b.scope_id=scope AND b.fingerprint=digest FOR KEY SHARE) s;
        IF found_id IS NOT NULL THEN RETURN found_id; END IF;
        INSERT INTO relay_hosted.text_supply_sets(scope_id,fingerprint,collision,items,rates,rules)
            VALUES(scope,digest,slot,members,prices,revisions)
            ON CONFLICT(scope_id,fingerprint,collision) DO NOTHING RETURNING id INTO found_id;
        IF FOUND THEN RETURN found_id; END IF;
    END LOOP;
END $$;

-- The Gemini storage writer already holds FOR SHARE on the exact purchase
-- revision. Reject partial joins and duplicates even for this legacy caller.
CREATE OR REPLACE FUNCTION relay_hosted.intern_text_supply(scope uuid, candidates uuid[]) RETURNS bigint
    LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
DECLARE members uuid[]; prices bigint[]; revisions bigint[];
BEGIN
    IF cardinality(candidates) NOT BETWEEN 1 AND 10000 OR array_ndims(candidates)<>1 THEN
        RAISE EXCEPTION 'invalid supply set' USING ERRCODE='22023';
    END IF;
    SELECT array_agg(m.id ORDER BY m.id),array_agg(m.purchase_revision ORDER BY m.id),
        array_agg(m.revision ORDER BY m.id) INTO members,prices,revisions
    FROM relay_hosted.text_model_rules m
    WHERE m.id=ANY(candidates) AND m.scope_id=scope AND m.admitted AND m.purchase_revision IS NOT NULL;
    IF cardinality(members) IS DISTINCT FROM cardinality(candidates) THEN
        RAISE EXCEPTION 'incomplete supply set' USING ERRCODE='22023';
    END IF;
    RETURN relay_hosted.save_text_supply(scope,members,prices,revisions);
END $$;

-- JSON, SSE, explicit cache writes, WebSocket turns and parents use one
-- selection. Only the first two without a parent can reuse the result.
CREATE FUNCTION relay_hosted.capture_text_supply(o relay_hosted.text_offers, stream boolean,
    workspace uuid, input_bound integer, output_cap integer, policy smallint, features smallint,
    parent_item uuid, stamp timestamptz)
    RETURNS relay_hosted.text_supply_cache LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
DECLARE entry relay_hosted.text_supply_cache; members uuid[]; prices bigint[]; revisions bigint[];
BEGIN
    SELECT array_agg(s.id ORDER BY s.id), array_agg(s.rate_revision ORDER BY s.id),
        array_agg(m.revision ORDER BY s.id),bool_or(a.item IS NOT NULL),
        least(statement_timestamp()+interval '15 seconds',min(least(s.valid_until,s.scope_expires_at,a.ready_until))),
        relay_hosted.text_supply_generations()
    INTO members,prices,revisions,entry.has_account,entry.valid_until,entry.generations
    FROM relay_hosted.text_offer_supply(o) s
    JOIN relay_hosted.text_model_rules m ON (m.id,m.scope_id,m.purchase_revision)=(s.id,o.scope_id,s.rate_revision)
        AND m.admitted
    LEFT JOIN relay_hosted.local_account_supply a ON a.item=s.id
    WHERE (parent_item IS NULL OR s.id=parent_item)
        AND (features IS NOT NULL OR NOT stream OR relay_hosted.text_stream_available(s.id))
        AND (features IS NULL AND policy=0 OR relay_hosted.text_transport_purchase_bound(
            s,workspace,stream,input_bound,output_cap,policy,features,stamp) IS NOT NULL);
    IF members IS NULL THEN RETURN NULL; END IF;
    entry.snapshot:=relay_hosted.save_text_supply(o.scope_id,members,prices,revisions);
    entry.offer_id:=o.id;
    entry.streaming:=stream;
    entry.slot:=hashtext(o.id::text||stream::text)&4095;
    entry.valid_from:=statement_timestamp();
    RETURN entry;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.prepare_text_supply(o relay_hosted.text_offers, stream boolean)
    RETURNS relay_hosted.text_supply_cache
    LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
DECLARE entry relay_hosted.text_supply_cache;
BEGIN
    entry:=relay_hosted.current_text_supply_ref(o.id,stream);
    IF entry.snapshot IS NOT NULL THEN
        -- The cache slot can be evicted before the new request takes its FK.
        -- Only a set old enough for collection needs a lock on this path.
        IF EXISTS(SELECT FROM relay_hosted.text_supply_sets s WHERE s.id=entry.snapshot
            AND s.created_at>clock_timestamp()-interval '29 days') THEN RETURN entry; END IF;
        PERFORM FROM relay_hosted.text_supply_sets s WHERE s.id=entry.snapshot FOR KEY SHARE;
        IF FOUND THEN RETURN entry; END IF;
    END IF;
    entry:=relay_hosted.capture_text_supply(o,stream,NULL,NULL,NULL,0::smallint,NULL,NULL,statement_timestamp());
    IF entry.snapshot IS NULL THEN RETURN NULL; END IF;
    IF pg_try_advisory_xact_lock(98653250,entry.slot) THEN
        INSERT INTO relay_hosted.text_supply_cache SELECT entry.*
        ON CONFLICT(slot) DO UPDATE SET offer_id=entry.offer_id,streaming=entry.streaming,snapshot=entry.snapshot,
            has_account=entry.has_account,valid_from=entry.valid_from,valid_until=entry.valid_until,generations=entry.generations;
    END IF;
    RETURN entry;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.save_text_supply(uuid,uuid[],bigint[],bigint[]),
    relay_hosted.capture_text_supply(relay_hosted.text_offers,boolean,uuid,integer,integer,smallint,smallint,uuid,timestamptz)
    FROM PUBLIC;

-- Do not reuse a set created by a worker that read prices after selection.
TRUNCATE relay_hosted.text_supply_cache;

-- Preserve the wallet-first replay decision and the per-operation parent
-- checks. Neither a feature-specific hold nor a continuation can populate
-- the shared cache, even if all its members happen to be the same.
CREATE OR REPLACE FUNCTION relay_hosted.reserve_text(origin text, oid uuid, kid uuid, proof bytea, op bytea, body_tag bytea,
    claim_tag bytea, requested_model text, input_bytes integer, output_cap integer, wants_stream boolean,
    parent_request uuid, policy smallint, features smallint)
    RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint)
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE o relay_hosted.text_offers; r relay_hosted.text_requests; balance bigint; stamp timestamptz; sized integer;
    supply relay_hosted.text_supply_cache; installation uuid; parent_item uuid; wire text; terms jsonb;
    parent_bound integer:=0; parent_policy smallint:=0; passive smallint:=0;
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
    IF (SELECT count(*) FROM relay_hosted.text_requests x WHERE x.workspace_id=space AND x.closed_at IS NULL)>=20 THEN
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
        stamp+interval '30 seconds',stamp+o.close_after_s*interval '1 second',supply.snapshot,wants_stream,policy,features,passive)
    RETURNING * INTO r;
    UPDATE relay_hosted.wallets w SET available_micro_usd=w.available_micro_usd-r.held,reserved_micro_usd=w.reserved_micro_usd+r.held,
        revision=w.revision+1 WHERE w.workspace_id=space;
    PERFORM relay_hosted.record_request_journal(r,'request_hold');
    result:='new'; rid:=r.id; attempt:=r.attempt_id; RETURN NEXT;
END $$;
