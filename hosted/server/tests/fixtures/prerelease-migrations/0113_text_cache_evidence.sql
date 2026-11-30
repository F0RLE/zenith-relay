CREATE TABLE relay_hosted.text_cache_evidence (
    request_id uuid PRIMARY KEY REFERENCES relay_hosted.text_requests,
    -- Normalized counters only. Never store the provider's usage object.
    snapshot jsonb NOT NULL CHECK ((snapshot='{"state":"invalid"}'::jsonb OR
        (jsonb_typeof(snapshot)='object' AND snapshot->>'state'='unpriced'
         AND octet_length(snapshot::text)<=512)) IS TRUE)
);

-- The caller holds the request row lock. A later incomplete snapshot cannot
-- make the legacy input tariff applicable again.
CREATE FUNCTION relay_hosted.note_text_cache(r relay_hosted.text_requests,cache jsonb)
RETURNS boolean LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF cache IS NOT NULL THEN
        INSERT INTO relay_hosted.text_cache_evidence(request_id,snapshot) VALUES(r.id,cache)
        ON CONFLICT (request_id) DO UPDATE SET snapshot=excluded.snapshot
            WHERE text_cache_evidence.snapshot IS DISTINCT FROM excluded.snapshot;
    ELSIF NOT EXISTS(SELECT FROM relay_hosted.text_cache_evidence e WHERE e.request_id=r.id) THEN
        RETURN false;
    END IF;
    IF r.closed_at IS NULL AND r.input_tokens IS NOT NULL THEN
        UPDATE relay_hosted.text_requests SET input_tokens=NULL,cached_tokens=NULL WHERE id=r.id;
    END IF;
    RETURN true;
END $$;

CREATE FUNCTION relay_hosted.capture_text_stream_usage(oid uuid,rid uuid,aid uuid,inputs bigint,cached bigint,outputs bigint,
    cache jsonb)
RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE r relay_hosted.text_requests;
BEGIN
    SELECT * INTO r FROM relay_hosted.text_requests x
        WHERE (x.id,x.attempt_id,x.offer_id)=(rid,aid,oid) AND x.streaming
            AND x.execution IN ('dispatched','uncertain') AND x.closed_at IS NULL FOR NO KEY UPDATE;
    IF NOT FOUND OR r.close_by<=clock_timestamp()
        OR EXISTS(SELECT FROM relay_hosted.text_terminal_evidence e WHERE e.request_id=rid) THEN RETURN; END IF;
    IF relay_hosted.note_text_cache(r,cache) THEN inputs:=NULL; cached:=NULL; END IF;
    PERFORM relay_hosted.capture_text_stream_usage(oid,rid,aid,inputs,cached,outputs);
END $$;

CREATE FUNCTION relay_hosted.capture_text_terminal(oid uuid,rid uuid,aid uuid,kind text,inputs bigint,cached bigint,outputs bigint,
    elapsed integer,generated_ms integer,generated_tokens bigint,cache jsonb)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE r relay_hosted.text_requests; old_cache jsonb; observed boolean;
BEGIN
    SELECT * INTO r FROM relay_hosted.text_requests x
        WHERE (x.id,x.attempt_id,x.offer_id)=(rid,aid,oid) AND x.claimed_at IS NOT NULL FOR NO KEY UPDATE;
    IF NOT FOUND THEN RETURN false; END IF;
    SELECT snapshot INTO old_cache FROM relay_hosted.text_cache_evidence WHERE request_id=rid;
    observed:=EXISTS(SELECT FROM relay_hosted.text_terminal_evidence e WHERE e.request_id=rid);
    IF observed AND cache IS NOT NULL AND cache IS DISTINCT FROM old_cache THEN RETURN false; END IF;
    IF cache IS NOT NULL OR old_cache IS NOT NULL THEN inputs:=NULL; cached:=NULL; END IF;
    IF NOT relay_hosted.capture_text_terminal(oid,rid,aid,kind,inputs,cached,outputs,
        elapsed,generated_ms,generated_tokens) THEN RETURN false; END IF;
    IF NOT observed AND (cache IS NOT NULL OR old_cache IS NOT NULL) THEN
        PERFORM relay_hosted.note_text_cache(r,cache);
    END IF;
    RETURN true;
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
        || coalesce((SELECT jsonb_build_object('cache_write_usage',e.snapshot)
            FROM relay_hosted.text_cache_evidence e WHERE e.request_id=r.id),'{}'::jsonb)
    FROM relay_hosted.text_offers o WHERE o.id=r.offer_id
$$;

REVOKE ALL ON FUNCTION relay_hosted.note_text_cache(relay_hosted.text_requests,jsonb),
    relay_hosted.capture_text_stream_usage(uuid,uuid,uuid,bigint,bigint,bigint,jsonb),
    relay_hosted.capture_text_terminal(uuid,uuid,uuid,text,bigint,bigint,bigint,integer,integer,bigint,jsonb) FROM PUBLIC;
