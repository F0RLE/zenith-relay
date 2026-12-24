-- A disposable, direct-mapped cache, not a new history of requests. A
-- collision may evict a preference; a slot number is never an identity.
CREATE UNLOGGED TABLE relay_hosted.text_route_hints (
    slot smallint PRIMARY KEY CHECK (slot BETWEEN 0 AND 4095),
    fingerprint bytea NOT NULL CHECK (octet_length(fingerprint)=32),
    preferred uuid NOT NULL,
    preferred_at timestamptz NOT NULL,
    alternate uuid,
    latest timestamptz NOT NULL
);
REVOKE ALL ON relay_hosted.text_route_hints FROM PUBLIC;
CREATE INDEX text_route_hints_expiry ON relay_hosted.text_route_hints(latest);

-- The caller supplies only the scoped HMAC and the busy item, never usage,
-- prices, completion time or the identity of the successful supplier.
CREATE FUNCTION relay_hosted.remember_text_route(rid uuid, aid uuid, digest bytea, busy uuid)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
SET lock_timeout TO '10ms' AS $$
DECLARE
    route_hash bytea;
    stamp timestamptz;
    bucket smallint;
    previous relay_hosted.text_route_hints;
    cutoff timestamptz:=statement_timestamp()-interval '5 minutes';
BEGIN
    IF octet_length(digest) IS DISTINCT FROM 32 THEN RETURN false; END IF;
    SELECT sha256(digest || uuid_send(r.key_id) || uuid_send(o.scope_id) ||
            int8send(r.authority_epoch) || convert_to(o.model,'UTF8')), e.observed_at
    INTO route_hash,stamp
    FROM relay_hosted.text_requests r
    JOIN relay_hosted.text_offers o ON o.id=r.offer_id
    JOIN relay_hosted.text_terminal_evidence e ON e.request_id=r.id
    JOIN relay_hosted.text_purchase_attempts a ON a.attempt_id=r.attempt_id
    JOIN relay_hosted.text_inventory i ON i.id=a.item
    WHERE (r.id,r.attempt_id)=(rid,aid) AND r.execution='completed'
        AND r.accounting='settled' AND r.basis='provider_final' AND e.outcome='completed'
        AND r.websocket_features IS NULL AND i.wire_api='responses'
        AND e.observed_at>cutoff;
    IF NOT FOUND THEN RETURN false; END IF;
    bucket:=get_byte(route_hash,0)*16+get_byte(route_hash,1)/16;
    -- Serialize only writers for this bucket, including the empty-slot case.
    -- Never queue a response behind a concurrent optional update.
    IF NOT pg_try_advisory_xact_lock(190031,bucket::integer) THEN RETURN false; END IF;
    SELECT * INTO previous FROM relay_hosted.text_route_hints WHERE slot=bucket;
    IF previous.latest>=stamp THEN RETURN false; END IF;
    IF busy IS NOT NULL AND previous.fingerprint=route_hash AND previous.latest>cutoff THEN
        -- Match the read side: a still-warm alternate becomes the owner at
        -- its own original timestamp when the first route has expired.
        IF previous.preferred_at<=cutoff THEN
            previous.preferred:=previous.alternate;
            previous.preferred_at:=previous.latest;
        END IF;
        IF NOT EXISTS (SELECT FROM relay_hosted.text_requests r
            JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
            WHERE r.id=previous.preferred AND a.item=busy) THEN RETURN false; END IF;
        UPDATE relay_hosted.text_route_hints SET preferred=previous.preferred,
            preferred_at=previous.preferred_at,alternate=rid,latest=stamp WHERE slot=bucket;
    ELSE
        INSERT INTO relay_hosted.text_route_hints VALUES(bucket,route_hash,rid,stamp,NULL,stamp)
        ON CONFLICT (slot) DO UPDATE SET fingerprint=excluded.fingerprint,
            preferred=excluded.preferred,preferred_at=excluded.preferred_at,
            alternate=NULL,latest=excluded.latest;
    END IF;
    RETURN true;
END $$;

-- Look up the hint inside the normal quote round trip. The existing quote
-- rechecks the hold and price revision, and the claim remains independent.
CREATE FUNCTION relay_hosted.warm_text_candidates(
    origin text, rid uuid, aid uuid, kid uuid, tag bytea, digest bytea
) RETURNS jsonb LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE
    route_hash bytea;
    current_bytes integer;
    choices jsonb;
    hint record;
    cutoff timestamptz:=statement_timestamp()-interval '5 minutes';
BEGIN
    -- HTTP has no parent token budget. Undo each offer's own conservative
    -- sizing before comparing lengths; input_bound is in tokens, not bytes.
    SELECT sha256(digest || uuid_send(r.key_id) || uuid_send(o.scope_id) ||
            int8send(r.authority_epoch) || convert_to(o.model,'UTF8')),
        (r.input_bound-o.overhead_tokens)/o.tokens_per_byte
    INTO route_hash,current_bytes
    FROM relay_hosted.text_requests r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
    WHERE (r.id,r.attempt_id,r.key_id,r.send_tag)=(rid,aid,kid,tag)
        AND r.execution='reserved' AND r.websocket_features IS NULL AND octet_length(digest)=32;
    IF NOT FOUND THEN RETURN NULL; END IF;
    -- Cache maintenance can hold an exclusive relation lock. Skip that
    -- optional lookup rather than holding up a dispatch. Never catch a
    -- failure from the authoritative quote or run that quote twice.
    BEGIN
        LOCK TABLE relay_hosted.text_route_hints IN ACCESS SHARE MODE NOWAIT;
    EXCEPTION WHEN lock_not_available THEN
        RETURN relay_hosted.request_text_candidates(origin,rid,aid,kid,tag);
    END;
    -- Use settled counts: for separately priced cache writes the raw
    -- terminal's ordinary input counters are intentionally NULL.
    SELECT a.item,a.rate_revision,(r.input_bound-o.overhead_tokens)/o.tokens_per_byte AS input_bytes,
        coalesce(r.input_tokens,0) AS input_tokens,coalesce(r.cached_tokens,0) AS reads,
        b.item AS spare,b.rate_revision AS spare_revision INTO hint
    FROM relay_hosted.text_route_hints h
    JOIN relay_hosted.text_requests r ON r.id=CASE WHEN h.preferred_at>cutoff
        THEN h.preferred ELSE h.alternate END
    JOIN relay_hosted.text_offers o ON o.id=r.offer_id
    JOIN relay_hosted.text_purchase_attempts a ON a.attempt_id=r.attempt_id
    LEFT JOIN relay_hosted.text_requests s ON s.id=h.alternate AND h.preferred_at>cutoff
    LEFT JOIN relay_hosted.text_purchase_attempts b ON b.attempt_id=s.attempt_id
    WHERE h.slot=get_byte(route_hash,0)*16+get_byte(route_hash,1)/16
        AND h.fingerprint=route_hash AND h.latest>cutoff
        AND r.execution='completed' AND r.accounting='settled' AND r.basis='provider_final';
    IF NOT FOUND THEN RETURN relay_hosted.request_text_candidates(origin,rid,aid,kid,tag); END IF;
    IF hint.reads BETWEEN 1 AND hint.input_tokens AND hint.input_bytes<=current_bytes THEN
        choices:=relay_hosted.request_text_candidates(origin,rid,aid,kid,tag,
            hint.item,hint.rate_revision,hint.reads);
    ELSE
        choices:=relay_hosted.request_text_candidates(origin,rid,aid,kid,tag);
    END IF;
    IF NOT EXISTS (SELECT FROM jsonb_array_elements(choices->'items') c
        WHERE c->>'item'=hint.item::text AND c->>'rate_revision'=hint.rate_revision::text)
    THEN RETURN choices; END IF;
    IF NOT EXISTS (SELECT FROM jsonb_array_elements(choices->'items') c
        WHERE c->>'item'=hint.spare::text AND c->>'rate_revision'=hint.spare_revision::text)
    THEN hint.spare:=NULL; hint.spare_revision:=NULL; END IF;
    RETURN choices || jsonb_build_object('warm',to_jsonb(hint));
END $$;

CREATE FUNCTION relay_hosted.purge_text_route_hints() RETURNS void
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
BEGIN
    LOCK TABLE relay_hosted.text_route_hints IN ROW EXCLUSIVE MODE NOWAIT;
    DELETE FROM relay_hosted.text_route_hints WHERE slot IN (
        SELECT slot FROM relay_hosted.text_route_hints
        WHERE latest<=statement_timestamp()-interval '5 minutes' FOR UPDATE SKIP LOCKED
    );
EXCEPTION WHEN lock_not_available THEN
    -- The read side already ignores expired entries. Retry on the next pass.
    RETURN;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.warm_text_candidates(text,uuid,uuid,uuid,bytea,bytea),
    relay_hosted.remember_text_route(uuid,uuid,bytea,uuid),relay_hosted.purge_text_route_hints() FROM PUBLIC;
