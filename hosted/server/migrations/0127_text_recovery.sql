-- The receipt, terminal evidence and wallet remain authoritative. Keep only
-- outstanding credits, leased/deferred work and one fairness cursor per customer.
CREATE TABLE relay_hosted.text_credit_backlog (
    request_id uuid PRIMARY KEY REFERENCES relay_hosted.text_late_usage(request_id)
);

CREATE FUNCTION relay_hosted.track_text_credit() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
BEGIN
    IF TG_TABLE_NAME='text_late_usage' THEN
        INSERT INTO relay_hosted.text_credit_backlog(request_id)
            SELECT c.request_id FROM relay_hosted.text_customer_credits c WHERE c.request_id=NEW.request_id;
    ELSE
        DELETE FROM relay_hosted.text_credit_backlog WHERE request_id=NEW.request_id;
    END IF;
    RETURN NULL;
END $$;

CREATE TRIGGER track_late_credit AFTER INSERT ON relay_hosted.text_late_usage
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.track_text_credit();
CREATE TRIGGER clear_posted_credit AFTER INSERT ON relay_hosted.journal_transactions
    FOR EACH ROW WHEN (NEW.operation_kind='request_credit') EXECUTE FUNCTION relay_hosted.track_text_credit();
INSERT INTO relay_hosted.text_credit_backlog
    SELECT c.request_id FROM relay_hosted.text_customer_credits c
    WHERE NOT EXISTS (SELECT FROM relay_hosted.journal_transactions j
        WHERE j.request_id=c.request_id AND j.operation_kind='request_credit');

CREATE TABLE relay_hosted.text_recovery_leases (
    request_id uuid PRIMARY KEY REFERENCES relay_hosted.text_requests(id),
    token uuid,
    next_at timestamptz NOT NULL,
    failures smallint NOT NULL DEFAULT 0 CHECK (failures BETWEEN 0 AND 5),
    CHECK (token IS NOT NULL OR failures>0)
);
CREATE INDEX text_recovery_expiry ON relay_hosted.text_recovery_leases(next_at);
CREATE TABLE relay_hosted.text_recovery_turns (
    workspace_id uuid PRIMARY KEY REFERENCES relay_hosted.workspaces(id),
    served_at timestamptz NOT NULL
);

-- The first two branches use the existing partial indexes. Never sort the
-- history of closed requests or rescan all late usage on a worker heartbeat.
CREATE VIEW relay_hosted.text_recovery_due AS
    SELECT d.request_id, min(d.due_at) AS due_at, bool_or(d.ready) AS ready FROM (
        SELECT e.request_id,e.observed_at AS due_at,true AS ready
        FROM relay_hosted.text_terminal_evidence e WHERE e.applied_at IS NULL
        UNION ALL
        SELECT r.id,CASE WHEN r.execution='reserved' THEN r.claim_by ELSE r.close_by END,true
        FROM relay_hosted.text_requests r WHERE r.closed_at IS NULL AND
            ((r.execution='reserved' AND r.claim_by<=statement_timestamp()) OR r.close_by<=statement_timestamp())
        UNION ALL
        SELECT c.request_id,c.observed_at,
            w.available_micro_usd<=9223372036854775807-w.reserved_micro_usd-c.amount_micro_usd
        FROM relay_hosted.text_credit_backlog b JOIN relay_hosted.text_customer_credits c USING(request_id)
        JOIN relay_hosted.wallets w ON w.workspace_id=c.workspace_id
    ) d GROUP BY d.request_id;

CREATE FUNCTION relay_hosted.claim_text_recovery() RETURNS TABLE(rid uuid, version uuid)
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE picked uuid[];
BEGIN
    -- A live finisher can settle an attempt while the background owner is
    -- absent. Reap orphaned claims without waiting for an active finisher.
    DELETE FROM relay_hosted.text_recovery_leases l WHERE l.request_id IN (
        SELECT x.request_id FROM relay_hosted.text_recovery_leases x
        WHERE x.next_at<=statement_timestamp() AND NOT EXISTS
            (SELECT FROM relay_hosted.text_recovery_due d WHERE d.request_id=x.request_id)
        ORDER BY x.next_at LIMIT 32 FOR UPDATE OF x SKIP LOCKED);

    WITH ranked AS (
        SELECT r.id,d.due_at,greatest(d.due_at,t.served_at) AS turn_at,
            row_number() OVER (PARTITION BY r.workspace_id ORDER BY d.due_at,r.id) AS position
        FROM relay_hosted.text_recovery_due d JOIN relay_hosted.text_requests r ON r.id=d.request_id
        LEFT JOIN relay_hosted.text_recovery_turns t ON t.workspace_id=r.workspace_id
        LEFT JOIN relay_hosted.text_recovery_leases l ON l.request_id=r.id
        WHERE d.ready AND (l.next_at IS NULL OR l.next_at<=statement_timestamp())
    ), chosen AS (
        SELECT r.id FROM ranked q JOIN relay_hosted.text_requests r ON r.id=q.id
        ORDER BY q.position,q.turn_at,q.due_at,q.id LIMIT 32 FOR NO KEY UPDATE OF r SKIP LOCKED
    ) SELECT array_agg(id) INTO picked FROM chosen;
    IF picked IS NULL THEN RETURN; END IF;

    -- Recheck after locking the requests: another pass might already have
    -- committed since the ranked snapshot. Never overwrite a live generation.
    RETURN QUERY WITH claimed AS (
        INSERT INTO relay_hosted.text_recovery_leases AS l(request_id,token,next_at)
            SELECT d.request_id,gen_random_uuid(),clock_timestamp()+interval '15 seconds'
            FROM relay_hosted.text_recovery_due d WHERE d.request_id=ANY(picked) AND d.ready
        ON CONFLICT (request_id) DO UPDATE SET token=excluded.token,next_at=excluded.next_at
            WHERE l.next_at<=statement_timestamp()
        RETURNING l.request_id,l.token
    ), turns AS (
        INSERT INTO relay_hosted.text_recovery_turns AS t(workspace_id,served_at)
            SELECT DISTINCT r.workspace_id,statement_timestamp()
            FROM claimed c JOIN relay_hosted.text_requests r ON r.id=c.request_id ORDER BY r.workspace_id
        ON CONFLICT (workspace_id) DO UPDATE SET served_at=greatest(t.served_at,excluded.served_at)
    ) SELECT c.request_id,c.token FROM claimed c;
END $$;

CREATE FUNCTION relay_hosted.finish_text_recovery(rid uuid, version uuid) RETURNS text
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' SET lock_timeout TO '200ms' AS $$
DECLARE request relay_hosted.text_requests; expires timestamptz; outcome text;
BEGIN
    -- Match finish_text's wallet -> request order. A lease checked only before
    -- waiting for the wallet would permit a lost owner to commit after takeover.
    PERFORM FROM relay_hosted.wallets w JOIN relay_hosted.text_requests r ON r.workspace_id=w.workspace_id
        JOIN relay_hosted.text_recovery_leases l ON l.request_id=r.id
        WHERE r.id=rid AND l.token=version AND l.next_at>clock_timestamp() FOR NO KEY UPDATE OF w;
    IF NOT FOUND THEN RETURN 'stale'; END IF;
    SELECT * INTO STRICT request FROM relay_hosted.text_requests WHERE id=rid FOR UPDATE;
    SELECT l.next_at INTO expires FROM relay_hosted.text_recovery_leases l
        WHERE l.request_id=rid AND l.token=version FOR UPDATE;
    IF NOT FOUND OR expires<=clock_timestamp() THEN RETURN 'stale'; END IF;
    IF EXISTS (SELECT FROM relay_hosted.text_recovery_due d WHERE d.request_id=rid AND d.ready) THEN
        outcome:=relay_hosted.reconcile_text_attempt(request.offer_id,rid,request.attempt_id,'deadline');
        IF outcome IS NULL OR outcome NOT IN ('held','pending','settled','released') THEN
            RAISE EXCEPTION 'unexpected settlement outcome';
        END IF;
    END IF;
    IF expires<=clock_timestamp() THEN RAISE EXCEPTION 'settlement lease expired'; END IF;
    DELETE FROM relay_hosted.text_recovery_leases WHERE request_id=rid AND token=version;
    RETURN coalesce(outcome,'stale');
END $$;

CREATE FUNCTION relay_hosted.defer_text_recovery(rid uuid, version uuid) RETURNS boolean
    LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
BEGIN
    UPDATE relay_hosted.text_recovery_leases SET token=NULL,failures=least(failures+1,5),
        next_at=clock_timestamp()+CASE WHEN failures>=4 THEN interval '5 minutes'
            ELSE interval '2 seconds'*(1<<failures) END
        WHERE request_id=rid AND token=version AND next_at>clock_timestamp();
    RETURN FOUND;
END $$;

CREATE FUNCTION relay_hosted.monitor_text_recovery()
    RETURNS TABLE(outstanding bigint,blocked bigint,quarantined bigint,oldest_seconds bigint)
    LANGUAGE sql STABLE SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
    SELECT count(*),count(*) FILTER (WHERE NOT d.ready OR l.next_at>statement_timestamp()),
        count(*) FILTER (WHERE l.failures=5),
        greatest(0,floor(extract(epoch FROM statement_timestamp()-min(d.due_at)))::bigint)
    FROM relay_hosted.text_recovery_due d LEFT JOIN relay_hosted.text_recovery_leases l USING(request_id)
$$;

REVOKE ALL ON relay_hosted.text_credit_backlog,relay_hosted.text_recovery_leases,
    relay_hosted.text_recovery_turns,relay_hosted.text_recovery_due FROM PUBLIC;
REVOKE ALL ON FUNCTION relay_hosted.track_text_credit(),relay_hosted.claim_text_recovery(),
    relay_hosted.finish_text_recovery(uuid,uuid),relay_hosted.defer_text_recovery(uuid,uuid),
    relay_hosted.monitor_text_recovery() FROM PUBLIC;
