CREATE FUNCTION relay_hosted.valid_text_cache_snapshot(v jsonb)
RETURNS boolean LANGUAGE plpgsql IMMUTABLE STRICT SET search_path=pg_catalog AS $$
DECLARE fields text[]:=ARRAY['state','input_tokens','cached_tokens','ordinary_tokens','write_tokens','by_ttl'];
    counter jsonb; ttl jsonb; key text; inputs numeric; cached numeric; ordinary numeric; writes numeric;
BEGIN
    IF v='{"state":"invalid"}'::jsonb THEN RETURN true; END IF;
    IF jsonb_typeof(v)<>'object' THEN RETURN false; END IF;
    IF NOT v ?& fields OR (v-fields)<>'{}'::jsonb
        OR v->>'state' IS DISTINCT FROM 'unpriced' THEN RETURN false; END IF;
    ttl:=v->'by_ttl';
    IF ttl<>'null'::jsonb THEN
        IF jsonb_typeof(ttl)<>'object' THEN RETURN false; END IF;
        IF NOT ((ttl ?& ARRAY['30m','12h'] AND ttl-ARRAY['30m','12h']='{}'::jsonb)
            OR (ttl ?& ARRAY['5m','1h'] AND ttl-ARRAY['5m','1h']='{}'::jsonb)) THEN RETURN false; END IF;
    END IF;
    IF v->'write_tokens'='null'::jsonb THEN RETURN false; END IF;
    FOREACH key IN ARRAY ARRAY['input_tokens','cached_tokens','ordinary_tokens','write_tokens'] LOOP
        counter:=v->key;
        IF counter='null'::jsonb THEN CONTINUE; END IF;
        IF jsonb_typeof(counter)<>'string' OR (counter#>>'{}') COLLATE "C" !~ '^(0|[1-9][0-9]{0,18})$'
            OR (length(counter#>>'{}')=19 AND (counter#>>'{}') COLLATE "C">'9223372036854775807') THEN
            RETURN false;
        END IF;
    END LOOP;
    inputs:=(v->>'input_tokens')::numeric;
    cached:=(v->>'cached_tokens')::numeric;
    ordinary:=(v->>'ordinary_tokens')::numeric;
    writes:=(v->>'write_tokens')::numeric;
    IF writes<=0 OR inputs<writes OR (cached IS NOT NULL AND inputs IS NULL)
        OR ordinary IS DISTINCT FROM inputs-cached-writes THEN RETURN false; END IF;
    IF ttl<>'null'::jsonb THEN
        FOR counter IN SELECT value FROM jsonb_each(ttl) LOOP
            -- Each nonnegative TTL count is bounded by the validated sum.
            IF jsonb_typeof(counter)<>'string' OR (counter#>>'{}') COLLATE "C" !~ '^(0|[1-9][0-9]{0,18})$'
                THEN RETURN false; END IF;
        END LOOP;
        IF coalesce((ttl->>'30m')::numeric+(ttl->>'12h')::numeric,
            (ttl->>'5m')::numeric+(ttl->>'1h')::numeric)<>writes THEN RETURN false; END IF;
    END IF;
    RETURN true;
END $$;

ALTER TABLE relay_hosted.text_cache_evidence ADD CONSTRAINT valid_text_cache_snapshot
    CHECK (relay_hosted.valid_text_cache_snapshot(snapshot));

CREATE FUNCTION relay_hosted.prefer_text_cache_snapshot(prior jsonb,candidate jsonb)
RETURNS boolean LANGUAGE sql IMMUTABLE STRICT SET search_path=pg_catalog AS $$
    SELECT prior->>'state'='invalid' OR (
        candidate->>'state'='unpriced'
        AND (candidate->>'write_tokens')::bigint>=(prior->>'write_tokens')::bigint
        AND (prior->>'input_tokens' IS NULL OR (candidate->>'input_tokens')::bigint>=(prior->>'input_tokens')::bigint)
        AND (prior->>'cached_tokens' IS NULL OR (candidate->>'cached_tokens')::bigint>=(prior->>'cached_tokens')::bigint)
        AND (prior->>'by_ttl' IS NULL OR candidate->>'by_ttl' IS NOT NULL)
    )
$$;

CREATE OR REPLACE FUNCTION relay_hosted.note_text_cache(r relay_hosted.text_requests,cache jsonb)
RETURNS boolean LANGUAGE plpgsql SET search_path=pg_catalog AS $$
BEGIN
    IF cache IS NOT NULL THEN
        INSERT INTO relay_hosted.text_cache_evidence(request_id,snapshot) VALUES(r.id,cache)
        ON CONFLICT (request_id) DO UPDATE SET snapshot=excluded.snapshot
            WHERE text_cache_evidence.snapshot IS DISTINCT FROM excluded.snapshot
                AND relay_hosted.prefer_text_cache_snapshot(text_cache_evidence.snapshot,excluded.snapshot);
    ELSIF NOT EXISTS(SELECT FROM relay_hosted.text_cache_evidence e WHERE e.request_id=r.id) THEN
        RETURN false;
    END IF;
    IF r.closed_at IS NULL AND r.input_tokens IS NOT NULL THEN
        UPDATE relay_hosted.text_requests SET input_tokens=NULL,cached_tokens=NULL WHERE id=r.id;
    END IF;
    RETURN true;
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.capture_text_terminal(oid uuid,rid uuid,aid uuid,kind text,inputs bigint,cached bigint,outputs bigint,
    elapsed integer,generated_ms integer,generated_tokens bigint,cache jsonb)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE r relay_hosted.text_requests; old_cache jsonb; observed boolean;
BEGIN
    IF cache IS NOT NULL AND NOT relay_hosted.valid_text_cache_snapshot(cache) THEN RETURN false; END IF;
    SELECT * INTO r FROM relay_hosted.text_requests x
        WHERE (x.id,x.attempt_id,x.offer_id)=(rid,aid,oid) AND x.claimed_at IS NOT NULL FOR NO KEY UPDATE;
    IF NOT FOUND THEN RETURN false; END IF;
    SELECT snapshot INTO old_cache FROM relay_hosted.text_cache_evidence WHERE request_id=rid;
    observed:=EXISTS(SELECT FROM relay_hosted.text_terminal_evidence e WHERE e.request_id=rid);
    IF observed AND cache IS NOT NULL AND cache IS DISTINCT FROM old_cache
        AND (old_cache IS NULL OR relay_hosted.prefer_text_cache_snapshot(old_cache,cache)) THEN RETURN false; END IF;
    IF cache IS NOT NULL OR old_cache IS NOT NULL THEN inputs:=NULL; cached:=NULL; END IF;
    IF NOT relay_hosted.capture_text_terminal(oid,rid,aid,kind,inputs,cached,outputs,
        elapsed,generated_ms,generated_tokens) THEN RETURN false; END IF;
    IF NOT observed AND (cache IS NOT NULL OR old_cache IS NOT NULL) THEN
        PERFORM relay_hosted.note_text_cache(r,cache);
    END IF;
    RETURN true;
END $$;

REVOKE ALL ON FUNCTION relay_hosted.valid_text_cache_snapshot(jsonb),
    relay_hosted.prefer_text_cache_snapshot(jsonb,jsonb) FROM PUBLIC;
