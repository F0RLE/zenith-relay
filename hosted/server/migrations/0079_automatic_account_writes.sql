-- A passive write is not permission to request a TTL. Keep routing, explicit
-- cache checks and prewarm separate from the windows covered by the hold.
ALTER TABLE relay_hosted.text_requests ADD COLUMN account_write_mask smallint NOT NULL DEFAULT 0
    CHECK (account_write_mask=0 OR (account_write_mask BETWEEN 1 AND 3
        AND cache_policy=0 AND websocket_features IS NULL AND output_bound>0));
CREATE TRIGGER sealed_account_write_mask BEFORE UPDATE OF account_write_mask ON relay_hosted.text_requests
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();

CREATE OR REPLACE FUNCTION relay_hosted.reserve_text(origin text, oid uuid, kid uuid, proof bytea, op bytea, body_tag bytea,
    claim_tag bytea, requested_model text, input_bytes integer, output_cap integer, wants_stream boolean,
    parent_request uuid, policy smallint, features smallint)
    RETURNS TABLE(result text,rid uuid,attempt uuid,space uuid,epoch bigint,held bigint)
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE o relay_hosted.text_offers; r relay_hosted.text_requests; balance bigint; stamp timestamptz; sized integer;
    supply uuid[]; installation uuid; parent_item uuid; wire text; terms jsonb;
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
    IF policy=0 AND features IS NULL AND wire='responses' AND terms ?| ARRAY['short','long']
        AND EXISTS(SELECT FROM relay_hosted.local_account_supply a WHERE a.item=ANY(supply)) THEN
        passive:=(terms?'short')::integer+2*(terms?'long')::integer;
    END IF;
    stamp:=clock_timestamp();
    IF relay_hosted.model_publication_due(installation,o.model,false,stamp) THEN
        result:='unoffered'; RETURN NEXT; RETURN;
    END IF;
    held:=relay_hosted.text_terms_bound(terms,sized,output_cap,policy|passive);
    IF balance<held THEN result:='funds'; RETURN NEXT; RETURN; END IF;
    INSERT INTO relay_hosted.text_requests(workspace_id,key_id,offer_id,authority_epoch,operation_tag,input_tag,send_tag,
        input_bound,output_bound,held,started_at,claim_by,close_by,supply_items,streaming,cache_policy,websocket_features,account_write_mask)
    VALUES(space,kid,oid,epoch,op,body_tag,claim_tag,sized,output_cap,held,stamp,
        stamp+interval '30 seconds',stamp+o.close_after_s*interval '1 second',supply,wants_stream,policy,features,passive) RETURNING * INTO r;
    UPDATE relay_hosted.wallets w SET available_micro_usd=w.available_micro_usd-r.held,reserved_micro_usd=w.reserved_micro_usd+r.held,
        revision=w.revision+1 WHERE w.workspace_id=space;
    PERFORM relay_hosted.record_request_journal(r,'request_hold');
    result:='new'; rid:=r.id; attempt:=r.attempt_id; RETURN NEXT;
END $$;

-- Seal the exact final snapshot, not a partial stream sample. A mixed pool
-- may have dispatched a paid API instead: check the actual consumed send.
CREATE OR REPLACE FUNCTION relay_hosted.capture_text_terminal(oid uuid, rid uuid, aid uuid, kind text,
    inputs bigint, cached bigint, outputs bigint, elapsed integer, generated_ms integer,
    generated_tokens bigint, cache jsonb, first_token integer) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE seen boolean:=true; prior jsonb; r relay_hosted.text_requests;
    timing boolean:=kind='completed' AND first_token>=0 AND generated_ms BETWEEN 1 AND 30000
        AND elapsed BETWEEN generated_ms AND 90000 AND first_token<=elapsed-generated_ms;
    writes boolean:=kind IN ('completed','incomplete') AND outputs IS NOT NULL
        AND cache->>'state'='unpriced' AND cache->>'ordinary_tokens' IS NOT NULL;
BEGIN
    IF timing OR writes THEN
        SELECT * INTO r FROM relay_hosted.text_requests x WHERE (x.id,x.attempt_id,x.offer_id)=(rid,aid,oid)
            AND x.claimed_at IS NOT NULL FOR NO KEY UPDATE;
        IF NOT FOUND THEN RETURN false; END IF;
        SELECT EXISTS(SELECT FROM relay_hosted.text_terminal_evidence e WHERE e.request_id=rid) INTO seen;
        IF writes AND r.account_write_mask<>0 AND NOT seen THEN
            SELECT snapshot INTO prior FROM relay_hosted.text_cache_evidence WHERE request_id=rid;
        END IF;
    END IF;
    IF NOT relay_hosted.capture_text_terminal(oid,rid,aid,kind,inputs,cached,outputs,elapsed,generated_ms,generated_tokens,cache)
    THEN RETURN false; END IF;
    IF NOT seen AND timing THEN
        UPDATE relay_hosted.text_completion_timings SET first_token_ms=first_token
        WHERE request_id=rid AND generation_ms IS NOT NULL;
    END IF;
    IF NOT seen AND writes AND r.account_write_mask<>0 AND r.closed_at IS NULL
        AND r.execution IN ('dispatched','uncertain') AND (prior IS NULL OR (
            prior->>'state'='unpriced' AND relay_hosted.prefer_text_cache_snapshot(prior,cache)
            AND NOT EXISTS(SELECT FROM jsonb_each_text(coalesce(nullif(prior->'by_ttl','null'::jsonb),'{}')) p
                WHERE (cache->'by_ttl'->>p.key)::numeric<p.value::numeric))) THEN
        INSERT INTO relay_hosted.text_terminal_cache_evidence(request_id,snapshot)
        SELECT rid,cache FROM relay_hosted.text_terminal_evidence e
        JOIN relay_hosted.text_cache_evidence c USING(request_id)
        JOIN relay_hosted.text_purchase_attempts a ON a.attempt_id=aid
        JOIN relay_hosted.local_account_sends s ON s.attempt=aid
        JOIN relay_hosted.local_account_supply l ON l.item=a.item
        JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(a.item,a.rate_revision)
        JOIN relay_hosted.text_offers o ON o.id=oid
        WHERE e.request_id=rid AND e.observed_at<r.close_by AND c.snapshot=cache
            AND a.bound_micro_usd=0 AND p.input_rate=0 AND p.cached_rate=0 AND p.output_rate=0
            AND relay_hosted.text_metered_value(relay_hosted.text_offer_terms(o),NULL,NULL,outputs,
                cache,r.account_write_mask,'responses',false) IS NOT NULL;
    END IF;
    RETURN true;
END $$;

-- Only a sealed, covered terminal may switch the in-memory metering policy.
-- Never promote a partial observation or rewrite a request's routing policy.
CREATE OR REPLACE FUNCTION relay_hosted.finish_text(oid uuid,rid uuid,aid uuid,outcome text,inputs bigint,cached bigint,outputs bigint)
    RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE r relay_hosted.text_requests; o relay_hosted.text_offers; terminal relay_hosted.text_terminal_evidence;
    incoming_value numeric; stamp timestamptz; before_cutoff boolean; expired boolean; priceable boolean; use_input boolean;
    snapshot jsonb; recovery_input bigint; recovery_cached bigint; terms jsonb; rates jsonb; wire text;
    meter_policy smallint;
BEGIN
    IF outcome IS NULL OR outcome NOT IN ('completed','incomplete','unknown','not_sent','deadline') THEN RETURN 'invalid'; END IF;
    PERFORM FROM relay_hosted.wallets w JOIN relay_hosted.text_requests x ON x.workspace_id=w.workspace_id
        WHERE x.id=rid AND x.attempt_id=aid AND x.offer_id=oid FOR NO KEY UPDATE OF w;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    SELECT * INTO STRICT o FROM relay_hosted.text_offers WHERE id=oid;
    SELECT * INTO STRICT r FROM relay_hosted.text_requests WHERE id=rid FOR UPDATE;
    SELECT i.wire_api INTO wire FROM relay_hosted.text_inventory i WHERE i.id=o.inventory_id;
    terms:=relay_hosted.text_offer_terms(o);
    meter_policy:=r.cache_policy;
    SELECT * INTO terminal FROM relay_hosted.text_terminal_evidence e WHERE e.request_id=rid AND e.applied_at IS NULL;
    stamp:=clock_timestamp();
    IF FOUND THEN
        IF outcome IN ('completed','incomplete') THEN RETURN 'terminal_pending'; END IF;
        outcome:=terminal.outcome;
        inputs:=terminal.input_tokens;
        cached:=terminal.cached_tokens;
        outputs:=terminal.output_tokens;
        IF r.cache_policy<>0 OR r.account_write_mask<>0 THEN
            SELECT c.snapshot INTO snapshot FROM relay_hosted.text_terminal_cache_evidence c WHERE c.request_id=rid;
            IF FOUND THEN meter_policy:=r.cache_policy|r.account_write_mask; END IF;
        END IF;
        UPDATE relay_hosted.text_terminal_evidence SET applied_at=stamp WHERE request_id=rid;
    ELSIF r.cache_policy<>0 AND outcome IN ('completed','incomplete') THEN
        RETURN 'invalid';
    END IF;
    before_cutoff:=coalesce(terminal.observed_at,stamp)<r.close_by;
    expired:=stamp>=r.close_by;
    IF r.claimed_at IS NOT NULL AND outcome IN ('completed','incomplete','failed') THEN
        IF inputs<0 OR outputs<0 OR (cached IS NOT NULL AND (inputs IS NULL OR cached NOT BETWEEN 0 AND inputs))
            THEN RETURN 'invalid'; END IF;
        incoming_value:=relay_hosted.text_metered_value(terms,inputs,cached,outputs,snapshot,meter_policy,wire,false);
        recovery_input:=coalesce((snapshot->>'input_tokens')::bigint,inputs);
        recovery_cached:=coalesce((snapshot->>'cached_tokens')::bigint,cached);
        IF snapshot IS NULL OR r.account_write_mask<>0 THEN
            -- Subscription capacity has a pinned all-zero purchase revision.
            PERFORM relay_hosted.value_text_purchase(oid,aid,recovery_input,recovery_cached,outputs);
        ELSE
            PERFORM relay_hosted.value_text_cache_purchase(r,snapshot,outputs);
        END IF;
    END IF;
    IF r.closed_at IS NOT NULL THEN
        IF incoming_value IS NOT NULL THEN
            PERFORM relay_hosted.record_late_text_usage(r,recovery_input,recovery_cached,outputs,incoming_value);
        END IF;
        PERFORM relay_hosted.post_text_credit(r);
        RETURN r.accounting;
    END IF;
    IF r.execution='reserved' THEN
        IF outcome='not_sent' OR (outcome='deadline' AND r.claim_by<=stamp) THEN
            PERFORM relay_hosted.close_text(r,'failed','not_sent'); RETURN 'released'; END IF;
        RETURN 'held';
    END IF;
    IF outcome='deadline' AND NOT expired THEN RETURN r.accounting; END IF;
    IF before_cutoff AND outcome IN ('completed','incomplete','failed')
        AND (r.execution IN ('dispatched','uncertain') OR incoming_value IS NOT NULL) THEN
        rates:=relay_hosted.text_price_at(terms,inputs);
        use_input:=inputs IS NOT NULL AND (incoming_value IS NOT NULL OR cached IS NOT NULL OR inputs=0
            OR rates->>'input'=rates->>'cached' OR r.input_tokens IS NULL OR (r.input_tokens>0 AND r.cached_tokens IS NULL));
        UPDATE relay_hosted.text_requests SET execution=CASE WHEN r.execution IN ('completed','incomplete','failed')
            THEN r.execution ELSE outcome END,input_tokens=CASE WHEN use_input THEN inputs ELSE r.input_tokens END,
            cached_tokens=CASE WHEN use_input THEN cached ELSE r.cached_tokens END,
            output_tokens=coalesce(outputs,r.output_tokens),accounting='pending'
            WHERE id=rid RETURNING * INTO r;
        IF incoming_value IS NOT NULL THEN
            r.cache_policy:=meter_policy;
            PERFORM relay_hosted.close_text(r,r.execution,'provider_final');
            RETURN 'settled';
        END IF;
    ELSIF r.execution='dispatched' THEN
        UPDATE relay_hosted.text_requests SET execution='uncertain',accounting='pending' WHERE id=rid RETURNING * INTO r;
    END IF;
    IF expired THEN
        priceable:=relay_hosted.text_metered_value(terms,r.input_tokens,r.cached_tokens,r.output_tokens,
            relay_hosted.text_cache_for_close(r,false),r.cache_policy,wire,true) IS NOT NULL;
        PERFORM relay_hosted.close_text(r,r.execution,CASE WHEN priceable THEN 'provider_partial' ELSE 'policy_waiver' END);
        IF incoming_value IS NOT NULL THEN
            SELECT * INTO STRICT r FROM relay_hosted.text_requests WHERE id=rid;
            PERFORM relay_hosted.record_late_text_usage(r,recovery_input,recovery_cached,outputs,incoming_value);
            PERFORM relay_hosted.post_text_credit(r);
        END IF;
        RETURN CASE WHEN priceable THEN 'settled' ELSE 'released' END;
    END IF;
    RETURN 'pending';
END $$;

-- Simulate a price change with the same disjoint input components as the
-- receipt. A hold alone is not evidence that a write actually happened.
CREATE OR REPLACE FUNCTION relay_hosted.owner_tariff_impact(origin text,tag bytea,item uuid)
    RETURNS jsonb LANGUAGE plpgsql STABLE STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE basis relay_hosted.text_inventory; proposed jsonb; rev bigint; current_offer relay_hosted.text_offers;
BEGIN
    IF relay_hosted.read_admin_overview(origin,tag) IS NULL THEN RETURN NULL; END IF;
    SELECT i.* INTO basis FROM relay_hosted.installations h JOIN relay_hosted.service_control s ON s.installation_id=h.id
        JOIN relay_hosted.text_inventory i ON i.scope_id=s.qualification_scope_ref
        WHERE h.public_origin=origin AND i.id=$3;
    IF NOT FOUND THEN RETURN '{}'; END IF;
    SELECT r.revision,relay_hosted.text_supplier_price_view(h.id,basis,p)->'terms' INTO rev,proposed
    FROM relay_hosted.text_model_rules r JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(r.id,r.purchase_revision)
    JOIN relay_hosted.installations h ON h.public_origin=origin WHERE r.id=basis.id AND r.admitted;
    IF proposed IS NULL OR proposed='null' THEN RETURN '{}'; END IF;
    SELECT o.* INTO current_offer FROM relay_hosted.text_model_rules r JOIN relay_hosted.text_offers o ON o.id=r.last_offer
        WHERE (r.scope_id,r.model)=(basis.scope_id,basis.model) AND r.enabled;
    RETURN (WITH recent AS MATERIALIZED (
        SELECT r.id,r.offer_id,r.attempt_id,r.input_tokens,r.cached_tokens,r.output_tokens,r.charged,r.started_at,
            CASE WHEN r.cache_priced THEN r.cache_policy|r.account_write_mask ELSE r.cache_policy END AS cache_policy,
            r.basis='provider_final' AND r.charged=r.valued AND NOT r.image_generation AND NOT r.gemini_storage AS metered
        FROM relay_hosted.text_requests r WHERE r.started_at>=statement_timestamp()-interval '7 days'
        ORDER BY r.started_at DESC,r.id DESC LIMIT 4096
    ), sample AS MATERIALIZED (
        SELECT r.*,v.valued_micro_usd cost FROM recent r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        JOIN relay_hosted.text_inventory i ON i.id=o.inventory_id
        JOIN relay_hosted.text_purchase_results v ON v.attempt_id=r.attempt_id
        WHERE r.metered AND i.model=basis.model AND i.wire_api=basis.wire_api
        ORDER BY r.started_at DESC,r.id DESC LIMIT 1000
    ), prices AS MATERIALIZED (
        SELECT r.charged,r.cost,relay_hosted.text_metered_value(proposed,r.input_tokens,r.cached_tokens,r.output_tokens,
            e.snapshot,r.cache_policy,basis.wire_api,false) next_price
        FROM sample r LEFT JOIN relay_hosted.text_terminal_cache_evidence e ON e.request_id=r.id AND r.cache_policy<>0
        WHERE r.cache_policy=0 OR e.snapshot IS NOT NULL
    ), eligible AS (
        SELECT b.id,relay_hosted.text_terms_fit(proposed,relay_hosted.text_purchase_terms(p)) fits
        FROM relay_hosted.text_basis_supply(basis,true) b
        JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(b.id,b.rate_revision)
        WHERE relay_hosted.text_supplier_binding_ready(b)
    )
    SELECT jsonb_build_object('item',basis.id,'revision',rev::text,'terms',proposed,'count',count(*),
        'previous',coalesce(sum(charged),0)::text,'proposed',coalesce(sum(next_price),0)::text,
        'purchase',coalesce(sum(cost),0)::text,
        'available',(SELECT count(*) FROM eligible WHERE fits),
        'excluded',(SELECT count(*) FROM relay_hosted.text_offer_supply(current_offer) s
            WHERE relay_hosted.text_supplier_binding_ready(s)
                AND NOT EXISTS(SELECT FROM eligible e WHERE e.id=s.id AND e.fits)))
    FROM prices WHERE next_price IS NOT NULL);
END $$;
