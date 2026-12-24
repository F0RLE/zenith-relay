-- Extended capture is optional. Keep the standard receipt and the diagnostic
-- codes used by 30-day request filters on their existing retention schedule.
CREATE OR REPLACE FUNCTION relay_hosted.append_capture_milestone(
    sid uuid, rid uuid, aid uuid, milestone relay_hosted.capture_milestone, observed_ms bigint
) RETURNS boolean LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
    SET lock_timeout TO '60ms' AS $$
DECLARE d relay_hosted.diagnostic_sessions; proof relay_hosted.admin_sessions; stamp timestamptz;
    expiry timestamptz; seq integer; size integer; cause relay_hosted.capture_stop;
BEGIN
    SELECT * INTO d FROM relay_hosted.diagnostic_sessions WHERE id=sid AND request_id=rid AND ended_at IS NULL FOR UPDATE;
    IF NOT FOUND THEN RETURN true; END IF;
    stamp:=clock_timestamp();
    cause:=relay_hosted.capture_stop_condition(d,stamp);
    IF cause IS NULL THEN
        proof:=relay_hosted.lock_capture_owner(d.origin,d.proof_tag);
        stamp:=clock_timestamp();
        IF stamp>=d.expires_at THEN cause:='expired';
        ELSIF proof.verifier IS NULL OR proof.expires_at<=stamp OR proof.last_seen_at<=stamp-interval '20 minutes'
            OR stamp<d.started_at THEN cause:='revoked';
        END IF;
    END IF;
    IF cause IS NOT NULL THEN
        PERFORM relay_hosted.close_diagnostic_capture(sid,cause,stamp);
        RETURN true;
    END IF;
    IF observed_ms<relay_hosted.capture_millis(d.started_at) OR observed_ms>=relay_hosted.capture_millis(d.expires_at)
        OR observed_ms>relay_hosted.capture_millis(stamp)
    THEN RETURN false; END IF;
    SELECT r.started_at+interval '168 hours' INTO expiry FROM relay_hosted.text_requests r
    WHERE (r.id,r.attempt_id)=(rid,aid) AND (milestone<>'dispatch_committed' OR r.claimed_at IS NOT NULL);
    IF NOT FOUND OR expiry<=stamp THEN RETURN false; END IF;
    IF EXISTS(SELECT FROM relay_hosted.diagnostic_capture_events WHERE session_id=sid AND code=milestone)
    THEN RETURN true; END IF;
    seq:=d.consumed_events+1;
    size:=octet_length(jsonb_build_object('sequence',seq,'code',milestone,'occurred_at_ms',observed_ms)::text)+1;
    IF seq>d.max_events OR d.consumed_bytes+size>d.max_bytes OR (
        SELECT count(*) FROM relay_hosted.diagnostic_capture_events WHERE session_id=sid
            AND recorded_at>stamp-interval '1 second'
    )>=d.max_rate THEN
        PERFORM relay_hosted.close_diagnostic_capture(sid,'exhausted',stamp);
        RETURN true;
    END IF;
    INSERT INTO relay_hosted.diagnostic_capture_events(session_id,request_id,sequence,code,occurred_ms,recorded_at,expires_at)
        VALUES(sid,rid,seq,milestone,observed_ms,stamp,expiry);
    UPDATE relay_hosted.diagnostic_sessions SET consumed_events=seq,consumed_bytes=d.consumed_bytes+size WHERE id=sid;
    IF seq=d.max_events OR d.consumed_bytes+size=d.max_bytes THEN
        PERFORM relay_hosted.close_diagnostic_capture(sid,'exhausted',stamp);
    END IF;
    RETURN true;
END $$;

-- Do not expose an old event while cleanup is behind, or refresh its
-- deadline when a session is reopened, detached or its audit is retried.
CREATE OR REPLACE FUNCTION relay_hosted.owner_diagnostic_captures(p_origin text, p_tag bytea, p_id uuid)
    RETURNS jsonb LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE stamp timestamptz:=statement_timestamp(); d relay_hosted.diagnostic_sessions;
BEGIN
    IF relay_hosted.owner_usage_session(p_origin,p_tag) IS NOT TRUE THEN RETURN NULL; END IF;
    IF p_id IS NULL THEN
        RETURN jsonb_build_object('version',1,'as_of_ms',relay_hosted.capture_millis(stamp),'items',coalesce((
            SELECT jsonb_agg(relay_hosted.capture_summary(s,stamp) ORDER BY (s.ended_at IS NULL) DESC,s.started_at DESC,s.id DESC)
            FROM (SELECT * FROM relay_hosted.diagnostic_sessions
                WHERE origin=p_origin AND coalesce(ended_at,least(stamp,expires_at))>stamp-interval '336 hours'
                ORDER BY (ended_at IS NULL) DESC,started_at DESC,id DESC LIMIT 12) s
        ),'[]'));
    END IF;
    SELECT * INTO d FROM relay_hosted.diagnostic_sessions WHERE id=p_id AND origin=p_origin
        AND coalesce(ended_at,least(stamp,expires_at))>stamp-interval '336 hours';
    IF NOT FOUND THEN RETURN '{"error":"not_found"}'; END IF;
    RETURN jsonb_build_object('version',1,'as_of_ms',relay_hosted.capture_millis(stamp),
        'session',relay_hosted.capture_summary(d,stamp),'coverage','partial',
        'events',coalesce((SELECT jsonb_agg(jsonb_build_object(
            'sequence',e.sequence,'code',e.code,'occurred_at_ms',e.occurred_ms) ORDER BY e.sequence)
            FROM relay_hosted.diagnostic_capture_events e JOIN relay_hosted.text_requests r ON r.id=e.request_id
            WHERE e.session_id=d.id AND e.request_id=d.request_id AND e.expires_at>stamp
              AND r.started_at>stamp-interval '168 hours'),'[]'));
END $$;

-- Existing deadlines were request start + 720 hours. Captures could only
-- start on a live request (lifetime <= 1 hour). Index just the old tail so
-- each pass can migrate a page without rewriting the table on upgrade.
CREATE INDEX capture_long_deadlines ON relay_hosted.diagnostic_capture_events(id)
    WHERE expires_at-recorded_at>interval '168 hours';

CREATE OR REPLACE FUNCTION relay_hosted.prune_capture_events() RETURNS void
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' SET lock_timeout TO '100ms' AS $$
BEGIN
    WITH legacy AS MATERIALIZED (
        SELECT e.id,least(e.expires_at,e.recorded_at+interval '168 hours',
            r.started_at+interval '168 hours') AS deadline
        FROM relay_hosted.diagnostic_capture_events e
        LEFT JOIN relay_hosted.text_requests r ON r.id=e.request_id
        WHERE e.expires_at-e.recorded_at>interval '168 hours'
        ORDER BY e.id LIMIT 1024 FOR UPDATE OF e SKIP LOCKED
    ), expired AS (
        DELETE FROM relay_hosted.diagnostic_capture_events e USING legacy b
        WHERE e.id=b.id AND b.deadline<=statement_timestamp()
    )
    UPDATE relay_hosted.diagnostic_capture_events e SET expires_at=b.deadline
    FROM legacy b WHERE e.id=b.id AND b.deadline>statement_timestamp();

    DELETE FROM relay_hosted.diagnostic_capture_events WHERE id IN (
        SELECT id FROM relay_hosted.diagnostic_capture_events WHERE expires_at<=statement_timestamp()
        ORDER BY expires_at,id LIMIT 1024 FOR UPDATE SKIP LOCKED
    );
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.prune_diagnostic_captures() RETURNS void
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' SET lock_timeout TO '100ms' AS $$
DECLARE stamp timestamptz:=clock_timestamp();
BEGIN
    WITH closed AS (
        SELECT id,stopped_by,ended_at,stop_reason FROM relay_hosted.diagnostic_sessions
        WHERE ended_at IS NOT NULL AND NOT closure_audited
        ORDER BY ended_at,id LIMIT 64 FOR UPDATE SKIP LOCKED
    ), audited AS (
        INSERT INTO relay_hosted.diagnostic_capture_audit(session_id,action,actor_id,at,stop_reason)
        SELECT id,'close',stopped_by,ended_at,stop_reason FROM closed RETURNING session_id
    )
    UPDATE relay_hosted.diagnostic_sessions d SET closure_audited=true FROM audited a WHERE d.id=a.session_id;
    DELETE FROM relay_hosted.diagnostic_sessions WHERE id IN (
        SELECT id FROM relay_hosted.diagnostic_sessions
        WHERE ended_at<=stamp-interval '336 hours' AND closure_audited
        ORDER BY ended_at,id LIMIT 64 FOR UPDATE SKIP LOCKED
    );
    DELETE FROM relay_hosted.diagnostic_capture_audit WHERE (session_id,action) IN (
        SELECT a.session_id,a.action FROM relay_hosted.diagnostic_capture_audit a
        WHERE a.at<=stamp-interval '4320 hours'
            AND NOT EXISTS(SELECT FROM relay_hosted.diagnostic_sessions d WHERE d.id=a.session_id)
        ORDER BY a.at,a.session_id,a.action LIMIT 128 FOR UPDATE OF a SKIP LOCKED
    );
END $$;
