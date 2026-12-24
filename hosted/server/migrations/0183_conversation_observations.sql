-- Operator diagnostics, never a continuation index, routing hint or meter.
-- One immutable sample per claimed request. Reuse the request retention job.
CREATE SEQUENCE relay_hosted.conversation_sample_sequence;
CREATE TABLE relay_hosted.conversation_samples (
    slot integer PRIMARY KEY CHECK (slot BETWEEN 0 AND 262143),
    sequence bigint NOT NULL,
    request_id uuid NOT NULL UNIQUE,
    dialog_tag bytea NOT NULL CHECK (octet_length(dialog_tag)=32),
    worker_epoch uuid NOT NULL,
    upstream_wire text NOT NULL CHECK (upstream_wire IN
        ('responses','chat_completions','messages','gemini','gemini_interactions')),
    delivery text NOT NULL CHECK (delivery IN ('full','delta','replay')),
    encoding text NOT NULL CHECK (encoding IN ('identity','gzip','websocket_json')),
    uncompressed_bytes integer NOT NULL CHECK (uncompressed_bytes BETWEEN 1 AND 16777216),
    body_bytes integer NOT NULL CHECK (body_bytes BETWEEN 1 AND 16777216),
    plain_retry_bytes integer,
    cached_input_tokens bigint CHECK (cached_input_tokens>=0),
    cache_write_tokens bigint CHECK (cache_write_tokens>=0),
    first_token_ms integer CHECK (first_token_ms>=0),
    expires_at timestamptz NOT NULL,
    CHECK (encoding='gzip' OR body_bytes=uncompressed_bytes),
    CHECK (plain_retry_bytes IS NULL OR (encoding='gzip' AND plain_retry_bytes=uncompressed_bytes))
);
CREATE INDEX conversation_sample_expiry ON relay_hosted.conversation_samples(expires_at,slot);
CREATE INDEX conversation_sample_tag ON relay_hosted.conversation_samples(dialog_tag);

CREATE FUNCTION relay_hosted.record_conversation_sample(rid uuid, aid uuid, tag bytea, worker uuid,
    wire text, delivery text, encoding text, raw_bytes integer, body_bytes integer, retry_bytes integer,
    reads bigint, writes bigint, ttft integer) RETURNS boolean
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' SET lock_timeout TO '60ms'
    AS $$
DECLARE seq bigint; expiry timestamptz; target integer;
BEGIN
    SELECT r.started_at+interval '720 hours' INTO expiry
    FROM relay_hosted.text_requests r
    WHERE (r.id,r.attempt_id)=(rid,aid) AND r.claimed_at IS NOT NULL AND NOT r.image_generation
        AND NOT r.gemini_storage;
    IF expiry IS NULL OR expiry<=statement_timestamp() THEN RETURN false; END IF;
    IF EXISTS (SELECT FROM relay_hosted.conversation_samples s WHERE s.request_id=rid) THEN RETURN true; END IF;
    seq:=nextval('relay_hosted.conversation_sample_sequence');
    target:=(seq%262144)::integer;
    DELETE FROM relay_hosted.conversation_samples s WHERE s.slot=target AND s.sequence<seq;
    INSERT INTO relay_hosted.conversation_samples VALUES
        (target,seq,rid,tag,worker,wire,delivery,encoding,raw_bytes,body_bytes,retry_bytes,reads,writes,ttft,expiry)
        ON CONFLICT DO NOTHING;
    RETURN FOUND OR EXISTS (SELECT FROM relay_hosted.conversation_samples s WHERE s.request_id=rid);
END $$;
REVOKE ALL ON FUNCTION relay_hosted.record_conversation_sample(uuid,uuid,bytea,uuid,text,text,text,
    integer,integer,integer,bigint,bigint,integer) FROM PUBLIC;

-- Derive owner, model and physical source from the actual purchase, not from
-- the public offer or the submitting worker. No access for service roles.
CREATE VIEW relay_hosted.conversation_turns AS
    WITH observed AS (
        SELECT s.*,r.workspace_id,r.key_id,r.started_at,r.execution,i.model,i.wire_api AS client_wire,
            coalesce(i.local_source,i.source_id) AS source_id,i.provider_revision
        FROM relay_hosted.conversation_samples s
        JOIN relay_hosted.text_requests r ON r.id=s.request_id
        JOIN relay_hosted.text_purchase_attempts a ON a.attempt_id=r.attempt_id
        JOIN relay_hosted.text_inventory i ON i.id=a.item
        WHERE s.expires_at>statement_timestamp()
    )
    SELECT observed.*,row_number() OVER turns AS observed_turn,
        source_id<>lag(source_id) OVER turns AS source_changed,
        worker_epoch<>lag(worker_epoch) OVER turns AS worker_changed,
        1+(plain_retry_bytes IS NOT NULL)::integer AS physical_sends,
        body_bytes+coalesce(plain_retry_bytes,0) AS total_body_bytes
    FROM observed WINDOW turns AS
        (PARTITION BY workspace_id,key_id,dialog_tag ORDER BY started_at,request_id);

CREATE OR REPLACE FUNCTION relay_hosted.prune_request_diagnostics() RETURNS void
    LANGUAGE sql SECURITY DEFINER SET search_path TO 'pg_catalog'
    AS $$
    WITH expired AS MATERIALIZED (
        SELECT e.slot FROM relay_hosted.request_diagnostics e
        WHERE e.expires_at<=statement_timestamp() ORDER BY e.expires_at,e.slot LIMIT 1024 FOR UPDATE SKIP LOCKED
    )
    DELETE FROM relay_hosted.request_diagnostics d USING expired e WHERE d.slot=e.slot;
    WITH expired AS MATERIALIZED (
        SELECT e.slot FROM relay_hosted.conversation_samples e
        WHERE e.expires_at<=statement_timestamp() ORDER BY e.expires_at,e.slot LIMIT 1024 FOR UPDATE SKIP LOCKED
    )
    DELETE FROM relay_hosted.conversation_samples d USING expired e WHERE d.slot=e.slot
$$;
