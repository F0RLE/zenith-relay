-- Keep terminal and progress evidence separate: post-deadline evidence may
-- establish provider expense or a credit, never a new debit.
CREATE TABLE relay_hosted.text_terminal_cache_evidence (
    request_id uuid PRIMARY KEY REFERENCES relay_hosted.text_terminal_evidence,
    snapshot jsonb NOT NULL CHECK (relay_hosted.valid_text_cache_snapshot(snapshot))
);
CREATE TRIGGER sealed_terminal_cache BEFORE UPDATE OR DELETE ON relay_hosted.text_terminal_cache_evidence
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.reject_financial_rewrite();
ALTER TABLE relay_hosted.text_requests ADD COLUMN cache_priced boolean NOT NULL DEFAULT false;

CREATE FUNCTION relay_hosted.text_cache_for_close(r relay_hosted.text_requests,final boolean)
RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT CASE WHEN $2 THEN t.snapshot ELSE coalesce(
        CASE WHEN e.observed_at<(r).close_by THEN t.snapshot END,c.snapshot) END
    FROM (SELECT (r).id AS request_id) x
    LEFT JOIN relay_hosted.text_terminal_evidence e USING(request_id)
    LEFT JOIN relay_hosted.text_terminal_cache_evidence t USING(request_id)
    LEFT JOIN relay_hosted.text_cache_evidence c USING(request_id)
$$;

CREATE FUNCTION relay_hosted.text_cache_value(snapshot jsonb,policy smallint,wire text,ordinary_rate numeric,
    read_rate numeric,short_rate numeric,long_rate numeric)
RETURNS numeric LANGUAGE sql IMMUTABLE SET search_path=pg_catalog AS $$
    SELECT CASE WHEN $2 BETWEEN 1 AND 3 AND $1->>'state'='unpriced'
        AND s IS NOT NULL AND l IS NOT NULL
        AND (s=0 OR ($2&1<>0 AND $6 IS NOT NULL))
        AND (l=0 OR ($2&2<>0 AND $7 IS NOT NULL)) THEN
        ($1->>'ordinary_tokens')::numeric*$4+($1->>'cached_tokens')::numeric*$5
        +s*coalesce($6,0)+l*coalesce($7,0) END
    FROM (SELECT ($1->'by_ttl'->>CASE $3 WHEN 'messages' THEN '5m' WHEN 'responses' THEN '30m' END)::numeric AS s,
        ($1->'by_ttl'->>CASE $3 WHEN 'messages' THEN '1h' WHEN 'responses' THEN '12h' END)::numeric AS l) v
$$;

CREATE FUNCTION relay_hosted.text_cache_sale_value(r relay_hosted.text_requests,o relay_hosted.text_offers,snapshot jsonb)
RETURNS numeric LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT relay_hosted.text_cache_value($3,(r).cache_policy,i.wire_api,(o).input_rate,(o).cached_rate,c.short_rate,c.long_rate)
    FROM relay_hosted.text_cache_sale_rates c JOIN relay_hosted.text_inventory i ON i.id=(o).inventory_id
    WHERE c.offer_id=(o).id
$$;

CREATE FUNCTION relay_hosted.value_text_cache_purchase(r relay_hosted.text_requests,snapshot jsonb,outputs bigint)
RETURNS void LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE owed numeric; ceiling bigint;
BEGIN
    IF outputs IS NULL OR r.cache_policy=0 THEN RETURN; END IF;
    SELECT ceil(relay_hosted.text_cache_value(snapshot,r.cache_policy,i.wire_api,p.input_rate,p.cached_rate,c.short_rate,c.long_rate)
        +outputs*p.output_rate),a.bound_micro_usd INTO owed,ceiling
    FROM relay_hosted.text_purchase_attempts a JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(a.item,a.rate_revision)
    JOIN relay_hosted.text_inventory i ON i.id=a.item
    JOIN relay_hosted.text_cache_purchase_rates c ON (c.item,c.revision)=(a.item,a.rate_revision)
    WHERE a.attempt_id=r.attempt_id;
    IF owed IS NULL THEN RETURN; END IF;
    INSERT INTO relay_hosted.text_purchase_results(attempt_id,input_tokens,cached_tokens,output_tokens,valued_micro_usd)
        VALUES(r.attempt_id,(snapshot->>'input_tokens')::bigint,(snapshot->>'cached_tokens')::bigint,outputs,owed)
        ON CONFLICT (attempt_id) DO NOTHING;
    IF FOUND AND owed>ceiling THEN PERFORM relay_hosted.fence_text_route(r.offer_id,r.attempt_id); END IF;
END $$;

-- The worker distinguishes a confirmed zero from an absent write count.
-- A zero marker is a transport fact, not a retained cache-write snapshot.
CREATE OR REPLACE FUNCTION relay_hosted.capture_text_stream_usage(oid uuid,rid uuid,aid uuid,inputs bigint,cached bigint,outputs bigint,
    cache jsonb)
RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE r relay_hosted.text_requests;
BEGIN
    SELECT * INTO r FROM relay_hosted.text_requests x
        WHERE (x.id,x.attempt_id,x.offer_id)=(rid,aid,oid) AND x.streaming
            AND x.execution IN ('dispatched','uncertain') AND x.closed_at IS NULL FOR NO KEY UPDATE;
    IF NOT FOUND OR r.close_by<=clock_timestamp()
        OR EXISTS(SELECT FROM relay_hosted.text_terminal_evidence e WHERE e.request_id=rid) THEN RETURN; END IF;
    IF cache='{"state":"zero"}'::jsonb THEN
        cache:=NULL;
        IF r.cache_policy=4 AND cached IS DISTINCT FROM 0 AND inputs IS NOT NULL THEN
            cache:='{"state":"invalid"}'::jsonb;
        ELSIF r.cache_policy<>0 AND inputs IS NOT NULL THEN
            DELETE FROM relay_hosted.text_cache_evidence
                WHERE request_id=rid AND snapshot='{"state":"invalid"}'::jsonb;
        END IF;
    ELSIF r.cache_policy<>0 AND cache IS NULL AND inputs IS NOT NULL THEN
        cache:='{"state":"invalid"}'::jsonb;
    END IF;
    IF relay_hosted.note_text_cache(r,cache) THEN inputs:=NULL; cached:=NULL; END IF;
    PERFORM relay_hosted.capture_text_stream_usage(oid,rid,aid,inputs,cached,outputs);
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.capture_text_terminal(oid uuid,rid uuid,aid uuid,kind text,inputs bigint,cached bigint,outputs bigint,
    elapsed integer,generated_ms integer,generated_tokens bigint,cache jsonb)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE r relay_hosted.text_requests; old_cache jsonb; old_terminal jsonb; observed boolean; stamp timestamptz;
    zero_write boolean:=cache IS NOT DISTINCT FROM '{"state":"zero"}'::jsonb;
BEGIN
    IF zero_write THEN cache:=NULL; END IF;
    IF cache IS NOT NULL AND NOT relay_hosted.valid_text_cache_snapshot(cache) THEN RETURN false; END IF;
    SELECT * INTO r FROM relay_hosted.text_requests x
        WHERE (x.id,x.attempt_id,x.offer_id)=(rid,aid,oid) AND x.claimed_at IS NOT NULL FOR NO KEY UPDATE;
    IF NOT FOUND THEN RETURN false; END IF;
    SELECT snapshot INTO old_cache FROM relay_hosted.text_cache_evidence WHERE request_id=rid;
    observed:=EXISTS(SELECT FROM relay_hosted.text_terminal_evidence e WHERE e.request_id=rid);
    IF r.cache_policy=0 THEN
        IF observed AND cache IS NOT NULL AND cache IS DISTINCT FROM old_cache
            AND (old_cache IS NULL OR relay_hosted.prefer_text_cache_snapshot(old_cache,cache)) THEN RETURN false; END IF;
        IF cache IS NOT NULL OR old_cache IS NOT NULL THEN inputs:=NULL; cached:=NULL; END IF;
    ELSE
        IF (cache IS NULL AND inputs IS NOT NULL AND (NOT zero_write OR
                (r.cache_policy=4 AND cached IS DISTINCT FROM 0)))
            OR (old_cache->>'state'='unpriced' AND (zero_write OR (
                cache->>'state'='unpriced' AND (
                     (cache->>'write_tokens')::bigint<(old_cache->>'write_tokens')::bigint
                     OR (cache->>'input_tokens')::bigint<(old_cache->>'input_tokens')::bigint
                     OR (cache->>'cached_tokens')::bigint<(old_cache->>'cached_tokens')::bigint
                     OR EXISTS(SELECT FROM jsonb_each_text(coalesce(
                         nullif(old_cache->'by_ttl','null'::jsonb),'{}'::jsonb)) p
                         WHERE (cache->'by_ttl'->>p.key)::bigint<p.value::bigint)
                )
            ))) THEN cache:='{"state":"invalid"}'::jsonb; END IF;
        IF observed THEN
            SELECT snapshot INTO old_terminal FROM relay_hosted.text_terminal_cache_evidence WHERE request_id=rid;
            IF cache IS DISTINCT FROM old_terminal THEN RETURN false; END IF;
        END IF;
        IF cache IS NOT NULL THEN inputs:=NULL; cached:=NULL; END IF;
    END IF;
    IF NOT relay_hosted.capture_text_terminal(oid,rid,aid,kind,inputs,cached,outputs,
        elapsed,generated_ms,generated_tokens) THEN RETURN false; END IF;
    IF NOT observed THEN
        IF r.cache_policy=0 THEN
            IF cache IS NOT NULL OR old_cache IS NOT NULL THEN PERFORM relay_hosted.note_text_cache(r,cache); END IF;
        ELSE
            IF cache IS NOT NULL THEN
                INSERT INTO relay_hosted.text_terminal_cache_evidence VALUES(rid,cache);
            END IF;
            SELECT observed_at INTO STRICT stamp FROM relay_hosted.text_terminal_evidence WHERE request_id=rid;
            IF r.closed_at IS NULL AND stamp<r.close_by THEN
                IF cache IS NOT NULL AND r.input_tokens IS NOT NULL THEN
                    UPDATE relay_hosted.text_requests SET input_tokens=NULL,cached_tokens=NULL WHERE id=rid;
                ELSIF zero_write AND inputs IS NOT NULL THEN
                    DELETE FROM relay_hosted.text_cache_evidence
                        WHERE request_id=rid AND snapshot='{"state":"invalid"}'::jsonb;
                END IF;
            END IF;
        END IF;
    END IF;
    RETURN true;
END $$;

-- No intermediate per-component rounding. A missing or unqualified TTL
-- breakdown cannot price the input; independently confirmed output still can.
CREATE OR REPLACE FUNCTION relay_hosted.close_text(r relay_hosted.text_requests,next_execution text,evidence text)
RETURNS void LANGUAGE plpgsql SET search_path=pg_catalog AS $$
DECLARE o relay_hosted.text_offers; value numeric; input_value numeric; debit bigint; held_amount bigint:=r.held;
    snapshot jsonb; metered boolean:=false;
BEGIN
    SELECT * INTO STRICT o FROM relay_hosted.text_offers WHERE id=r.offer_id;
    IF evidence IN ('provider_final','provider_partial') THEN
        IF r.cache_policy<>0 THEN
            snapshot:=relay_hosted.text_cache_for_close(r,evidence='provider_final');
            input_value:=relay_hosted.text_cache_sale_value(r,o,snapshot);
            metered:=input_value IS NOT NULL;
        END IF;
        value:=ceil(coalesce(input_value,CASE
            WHEN r.input_tokens IS NULL THEN 0 WHEN r.cached_tokens IS NULL THEN
                CASE WHEN o.input_rate=o.cached_rate THEN r.input_tokens*o.input_rate ELSE 0 END
            ELSE (r.input_tokens-r.cached_tokens)*o.input_rate+r.cached_tokens*o.cached_rate END)
            +coalesce(r.output_tokens,0)*o.output_rate);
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

CREATE OR REPLACE FUNCTION relay_hosted.finish_text(oid uuid,rid uuid,aid uuid,outcome text,inputs bigint,cached bigint,outputs bigint)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE r relay_hosted.text_requests; o relay_hosted.text_offers; terminal relay_hosted.text_terminal_evidence;
    incoming_value numeric; stamp timestamptz; before_cutoff boolean; expired boolean; priceable boolean; use_input boolean;
    snapshot jsonb; recovery_input bigint; recovery_cached bigint;
BEGIN
    IF outcome IS NULL OR outcome NOT IN ('completed','incomplete','unknown','not_sent','deadline') THEN RETURN 'invalid'; END IF;
    PERFORM FROM relay_hosted.wallets w JOIN relay_hosted.text_requests x ON x.workspace_id=w.workspace_id
        WHERE x.id=rid AND x.attempt_id=aid AND x.offer_id=oid FOR NO KEY UPDATE OF w;
    IF NOT FOUND THEN RETURN 'missing'; END IF;
    SELECT * INTO STRICT o FROM relay_hosted.text_offers WHERE id=oid;
    SELECT * INTO STRICT r FROM relay_hosted.text_requests WHERE id=rid FOR UPDATE;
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
        IF snapshot IS NULL THEN
            incoming_value:=relay_hosted.text_final_value(inputs,cached,outputs,o.input_rate,o.cached_rate,o.output_rate);
            recovery_input:=inputs;
            recovery_cached:=cached;
            PERFORM relay_hosted.value_text_purchase(oid,aid,inputs,cached,outputs);
        ELSE
            incoming_value:=ceil(relay_hosted.text_cache_sale_value(r,o,snapshot)+outputs*o.output_rate);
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
        use_input:=inputs IS NOT NULL AND (incoming_value IS NOT NULL OR cached IS NOT NULL OR inputs=0
            OR o.input_rate=o.cached_rate OR r.input_tokens IS NULL OR (r.input_tokens>0 AND r.cached_tokens IS NULL));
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
        priceable:=r.output_tokens IS NOT NULL OR (r.input_tokens IS NOT NULL
            AND (r.input_tokens=0 OR o.input_rate=o.cached_rate OR r.cached_tokens IS NOT NULL))
            OR (r.cache_policy<>0 AND relay_hosted.text_cache_sale_value(
                r,o,relay_hosted.text_cache_for_close(r,false)) IS NOT NULL);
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

CREATE OR REPLACE FUNCTION relay_hosted.text_receipt(r relay_hosted.text_requests)
RETURNS jsonb LANGUAGE sql STABLE STRICT SET search_path=pg_catalog AS $$
    SELECT jsonb_build_object('request_id',r.id,'key_id',r.key_id,'model',o.model,'tariff_revision',o.revision::text,
        'started_at_s',floor(extract(epoch FROM r.started_at))::bigint,'execution',r.execution,'accounting',r.accounting,'basis',r.basis,
        'input_tokens',r.input_tokens::text,'cached_tokens',r.cached_tokens::text,'output_tokens',r.output_tokens::text,
        'total_tokens',(r.input_tokens::numeric+r.output_tokens)::text,
        'currency','USD','precision',6,'hold_micro_usd',r.held::text,'charge_micro_usd',r.charged::text,
        'wallet_receipt_id',(SELECT j.id FROM relay_hosted.journal_transactions j WHERE j.request_id=r.id AND j.operation_kind='request_close'),
        'credit',(SELECT jsonb_build_object('wallet_receipt_id',j.id,'amount_micro_usd',c.amount_micro_usd::text)
            FROM relay_hosted.text_customer_credits c JOIN relay_hosted.journal_transactions j USING(request_id)
            WHERE c.request_id=r.id AND j.operation_kind='request_credit'))
        || CASE WHEN e.snapshot IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('cache_write_usage',
            CASE WHEN r.cache_priced THEN e.snapshot||'{"state":"priced"}'::jsonb ELSE e.snapshot END) END
    FROM relay_hosted.text_offers o
    LEFT JOIN relay_hosted.text_cache_evidence c ON c.request_id=r.id
    LEFT JOIN relay_hosted.text_terminal_cache_evidence t ON t.request_id=r.id
    LEFT JOIN relay_hosted.text_terminal_evidence terminal ON terminal.request_id=r.id
    CROSS JOIN LATERAL (SELECT CASE WHEN r.cache_policy=0 THEN c.snapshot
        WHEN r.basis='provider_final' THEN t.snapshot
        WHEN terminal.observed_at<r.close_by THEN coalesce(t.snapshot,c.snapshot)
        ELSE coalesce(c.snapshot,t.snapshot) END snapshot) e
    WHERE o.id=r.offer_id
$$;

REVOKE ALL ON FUNCTION relay_hosted.text_cache_for_close(relay_hosted.text_requests,boolean),
    relay_hosted.text_cache_value(jsonb,smallint,text,numeric,numeric,numeric,numeric),
    relay_hosted.text_cache_sale_value(relay_hosted.text_requests,relay_hosted.text_offers,jsonb),
    relay_hosted.value_text_cache_purchase(relay_hosted.text_requests,jsonb,bigint) FROM PUBLIC;
