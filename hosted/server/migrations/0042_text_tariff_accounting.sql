-- The request pins the selling offer and the send pins the purchase revision.
-- Compute the largest possible charge under the input bound, not the price
-- for the estimate: the actual token count can land on either side of a band.
CREATE FUNCTION relay_hosted.text_terms_bound(terms jsonb,sized integer,outputs integer,policy smallint) RETURNS bigint
    LANGUAGE sql IMMUTABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT max(relay_hosted.text_cost_bound(least(sized,coalesce(upper_bound,sized)),outputs,
        greatest((rates->>'input')::numeric,CASE WHEN policy&1<>0 THEN (rates->>'short')::numeric END,
            CASE WHEN policy&2<>0 THEN (rates->>'long')::numeric END),
        (rates->>'cached')::numeric,(rates->>'output')::numeric))
    FROM (SELECT n,lead(n) OVER (ORDER BY n) AS upper_bound FROM relay_hosted.text_price_edges(terms,'{}') n) b
    CROSS JOIN LATERAL (SELECT relay_hosted.text_price_at(terms,b.n::bigint+1) AS rates) p
    WHERE b.n=0 OR b.n<sized
$$;

CREATE OR REPLACE FUNCTION relay_hosted.text_transport_purchase_bound(p relay_hosted.text_supply_binding, space uuid,
    streaming boolean, sized integer, output_cap integer, policy smallint, features smallint, stamp timestamptz)
    RETURNS bigint LANGUAGE sql STABLE SET search_path TO 'pg_catalog'
    AS $$
    SELECT relay_hosted.text_terms_bound(relay_hosted.text_purchase_terms(r),sized,output_cap,policy)
    FROM relay_hosted.text_purchase_rates r
    WHERE (r.item,r.revision)=((p).id,(p).rate_revision) AND (
        CASE WHEN features IS NULL THEN relay_hosted.text_cache_purchase_bound(p,space,streaming,sized,output_cap,policy,stamp)
            IS NOT NULL
        ELSE EXISTS(SELECT FROM relay_hosted.fresh_text_websocket_check((p).id,(p).rate_revision,space,stamp) e
            LEFT JOIN relay_hosted.text_cache_purchase_rates c ON (c.item,c.revision)=((p).id,(p).rate_revision)
            WHERE (e.features&features)=features
                AND CASE WHEN policy=4 THEN e.explicit_without_breakpoints ELSE (e.lifetimes&policy)=policy END
                AND relay_hosted.text_cache_rates_cover(policy,c.short_rate,c.long_rate))
        END)
$$;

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
            AND (features IS NOT NULL OR NOT wants_stream OR EXISTS(SELECT FROM relay_hosted.text_stream_checks c WHERE c.inventory_id=p.id))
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

CREATE FUNCTION relay_hosted.text_metered_value(terms jsonb, inputs bigint,cached bigint,outputs bigint,snapshot jsonb,
    policy smallint, wire text, partial boolean) RETURNS numeric
    LANGUAGE sql IMMUTABLE SET search_path TO 'pg_catalog'
    AS $$
    SELECT CASE WHEN $5 IS NOT NULL AND NOT $8 THEN
        ceil(v.written+outputs*(rates->>'output')::numeric)
    WHEN NOT $8 THEN
        relay_hosted.text_final_value(inputs,cached,outputs,(rates->>'input')::numeric,
            (rates->>'cached')::numeric,(rates->>'output')::numeric)
    ELSE CASE WHEN (v.written IS NOT NULL OR inputs=0 OR cached IS NOT NULL
            OR (inputs IS NOT NULL AND rates->>'input'=rates->>'cached')
            OR (outputs IS NOT NULL AND (inputs IS NOT NULL OR NOT terms?'bands'))) THEN
        ceil(coalesce(v.written,CASE WHEN inputs IS NULL OR cached IS NULL AND rates->>'input'<>rates->>'cached'
                 THEN 0 ELSE (inputs-coalesce(cached,0))*(rates->>'input')::numeric
                    +coalesce(cached,0)*(rates->>'cached')::numeric END)
            +coalesce(outputs,0)*(rates->>'output')::numeric) END END
    FROM (SELECT relay_hosted.text_price_at(terms,coalesce(($5->>'input_tokens')::bigint,inputs,0)) AS rates) r
    CROSS JOIN LATERAL (SELECT relay_hosted.text_cache_value(snapshot,policy,wire,(rates->>'input')::numeric,
        (rates->>'cached')::numeric,(rates->>'short')::numeric,(rates->>'long')::numeric) AS written) v
$$;

CREATE OR REPLACE FUNCTION relay_hosted.text_cache_sale_value(r relay_hosted.text_requests,o relay_hosted.text_offers,snapshot jsonb)
    RETURNS numeric LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
    AS $$
    SELECT relay_hosted.text_cache_value(snapshot,(r).cache_policy,i.wire_api,(p.rates->>'input')::numeric,
        (p.rates->>'cached')::numeric,(p.rates->>'short')::numeric,(p.rates->>'long')::numeric)
    FROM relay_hosted.text_inventory i
    CROSS JOIN LATERAL (SELECT relay_hosted.text_price_at(relay_hosted.text_offer_terms(o),
        (snapshot->>'input_tokens')::bigint) AS rates) p
    WHERE i.id=(o).inventory_id
$$;

CREATE OR REPLACE FUNCTION relay_hosted.close_text(r relay_hosted.text_requests,next_execution text,evidence text) RETURNS void
    LANGUAGE plpgsql SET search_path TO 'pg_catalog'
    AS $$
DECLARE o relay_hosted.text_offers; value numeric; debit bigint; held_amount bigint:=r.held;
    snapshot jsonb; metered boolean:=false; wire text;
BEGIN
    SELECT * INTO STRICT o FROM relay_hosted.text_offers WHERE id=r.offer_id;
    IF evidence IN ('provider_final','provider_partial') THEN
        IF r.cache_policy<>0 THEN
            snapshot:=relay_hosted.text_cache_for_close(r,evidence='provider_final');
            metered:=relay_hosted.text_cache_sale_value(r,o,snapshot) IS NOT NULL;
        END IF;
        SELECT i.wire_api INTO wire FROM relay_hosted.text_inventory i WHERE i.id=o.inventory_id;
        value:=relay_hosted.text_metered_value(relay_hosted.text_offer_terms(o),r.input_tokens,r.cached_tokens,r.output_tokens,
            snapshot,r.cache_policy,wire,evidence='provider_partial');
        IF value IS NULL THEN evidence:='policy_waiver'; END IF;
    END IF;
    debit:=least(held_amount,coalesce(value,0))::bigint;
    IF metered THEN
        r.input_tokens:=(snapshot->>'input_tokens')::bigint;
        r.cached_tokens:=(snapshot->>'cached_tokens')::bigint;
    END IF;
    IF value>held_amount OR r.input_tokens>r.input_bound OR r.output_tokens>r.output_bound
        OR (snapshot->>'input_tokens')::bigint>r.input_bound THEN
        PERFORM relay_hosted.fence_text_route(r.offer_id,r.attempt_id);
    END IF;
    UPDATE relay_hosted.text_requests SET execution=next_execution,accounting=CASE WHEN value IS NULL THEN 'released' ELSE 'settled' END,
        basis=evidence,valued=value,charged=debit,input_tokens=r.input_tokens,cached_tokens=r.cached_tokens,
        cache_priced=metered,closed_at=clock_timestamp() WHERE id=r.id AND closed_at IS NULL RETURNING * INTO STRICT r;
    UPDATE relay_hosted.wallets w SET available_micro_usd=w.available_micro_usd+(held_amount-debit),reserved_micro_usd=w.reserved_micro_usd-held_amount,
        revision=w.revision+1 WHERE w.workspace_id=r.workspace_id AND reserved_micro_usd>=held_amount;
    IF NOT FOUND THEN RAISE EXCEPTION 'reservation projection mismatch'; END IF;
    PERFORM relay_hosted.record_request_journal(r,'request_close');
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.value_text_purchase(oid uuid, aid uuid, inputs bigint, cached bigint, outputs bigint)
    RETURNS void LANGUAGE plpgsql SET search_path TO 'pg_catalog'
    AS $$
DECLARE owed numeric; ceiling bigint;
BEGIN
    SELECT relay_hosted.text_metered_value(relay_hosted.text_purchase_terms(p),inputs,cached,outputs,NULL,0::smallint,NULL,false),
        a.bound_micro_usd INTO owed,ceiling FROM relay_hosted.text_purchase_attempts a JOIN relay_hosted.text_purchase_rates p
        ON (p.item,p.revision)=(a.item,a.rate_revision) WHERE a.attempt_id=aid;
    IF owed IS NULL THEN RETURN; END IF;
    INSERT INTO relay_hosted.text_purchase_results(attempt_id,input_tokens,cached_tokens,output_tokens,valued_micro_usd)
        VALUES(aid,inputs,cached,outputs,owed) ON CONFLICT (attempt_id) DO NOTHING;
    IF FOUND AND owed>ceiling THEN PERFORM relay_hosted.fence_text_route(oid,aid); END IF;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.value_text_cache_purchase(r relay_hosted.text_requests,snapshot jsonb,outputs bigint)
    RETURNS void LANGUAGE plpgsql SET search_path TO 'pg_catalog'
    AS $$
DECLARE owed numeric; ceiling bigint;
BEGIN
    IF outputs IS NULL OR r.cache_policy=0 THEN RETURN; END IF;
    SELECT relay_hosted.text_metered_value(relay_hosted.text_purchase_terms(p),NULL,NULL,outputs,snapshot,r.cache_policy,i.wire_api,false),
        a.bound_micro_usd INTO owed,ceiling
    FROM relay_hosted.text_purchase_attempts a JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(a.item,a.rate_revision)
    JOIN relay_hosted.text_inventory i ON i.id=a.item WHERE a.attempt_id=r.attempt_id;
    IF owed IS NULL THEN RETURN; END IF;
    INSERT INTO relay_hosted.text_purchase_results(attempt_id,input_tokens,cached_tokens,output_tokens,valued_micro_usd)
        VALUES(r.attempt_id,(snapshot->>'input_tokens')::bigint,(snapshot->>'cached_tokens')::bigint,outputs,owed)
        ON CONFLICT (attempt_id) DO NOTHING;
    IF FOUND AND owed>ceiling THEN PERFORM relay_hosted.fence_text_route(r.offer_id,r.attempt_id); END IF;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.finish_text(oid uuid,rid uuid,aid uuid,outcome text,inputs bigint,cached bigint,outputs bigint)
    RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
DECLARE r relay_hosted.text_requests; o relay_hosted.text_offers; terminal relay_hosted.text_terminal_evidence;
    incoming_value numeric; stamp timestamptz; before_cutoff boolean; expired boolean; priceable boolean; use_input boolean;
    snapshot jsonb; recovery_input bigint; recovery_cached bigint; terms jsonb; rates jsonb; wire text;
BEGIN
    IF outcome IS NULL OR outcome NOT IN ('completed','incomplete','unknown','not_sent','deadline') THEN RETURN 'invalid'; END IF;
    PERFORM FROM relay_hosted.wallets w JOIN relay_hosted.text_requests x ON x.workspace_id=w.workspace_id
        WHERE x.id=rid AND x.attempt_id=aid AND x.offer_id=oid FOR NO KEY UPDATE OF w;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    SELECT * INTO STRICT o FROM relay_hosted.text_offers WHERE id=oid;
    SELECT * INTO STRICT r FROM relay_hosted.text_requests WHERE id=rid FOR UPDATE;
    SELECT i.wire_api INTO wire FROM relay_hosted.text_inventory i WHERE i.id=o.inventory_id;
    terms:=relay_hosted.text_offer_terms(o);
    SELECT * INTO terminal FROM relay_hosted.text_terminal_evidence e WHERE e.request_id=rid AND e.applied_at IS NULL;
    stamp:=clock_timestamp();
    IF FOUND THEN
        IF outcome IN ('completed','incomplete') THEN RETURN 'terminal_pending'; END IF;
        outcome:=terminal.outcome;
        inputs:=terminal.input_tokens;
        cached:=terminal.cached_tokens;
        outputs:=terminal.output_tokens;
        IF r.cache_policy<>0 THEN
            SELECT c.snapshot INTO snapshot FROM relay_hosted.text_terminal_cache_evidence c WHERE c.request_id=rid;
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
        incoming_value:=relay_hosted.text_metered_value(terms,inputs,cached,outputs,snapshot,r.cache_policy,wire,false);
        IF snapshot IS NULL THEN
            recovery_input:=inputs;
            recovery_cached:=cached;
            PERFORM relay_hosted.value_text_purchase(oid,aid,inputs,cached,outputs);
        ELSE
            recovery_input:=(snapshot->>'input_tokens')::bigint;
            recovery_cached:=(snapshot->>'cached_tokens')::bigint;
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

REVOKE ALL ON FUNCTION relay_hosted.text_terms_bound(jsonb,integer,integer,smallint),
    relay_hosted.text_metered_value(jsonb,bigint,bigint,bigint,jsonb,smallint,text,boolean) FROM PUBLIC;
