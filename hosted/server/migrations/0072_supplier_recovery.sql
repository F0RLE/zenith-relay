-- Only claimed API attempts can report a transient. One row per inventory
-- binding, not per request. A replaced supplier does not inherit an incident.
CREATE TABLE relay_hosted.text_supplier_incidents (
    item uuid PRIMARY KEY REFERENCES relay_hosted.text_inventory(id) ON DELETE CASCADE,
    attempt uuid NOT NULL,
    failures smallint NOT NULL CHECK (failures BETWEEN 1 AND 7),
    retry_at timestamptz NOT NULL
);
REVOKE ALL ON relay_hosted.text_supplier_incidents FROM PUBLIC;

CREATE FUNCTION relay_hosted.record_supplier_failure(oid uuid, rid uuid, aid uuid, status integer)
    RETURNS void LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE target uuid; stamp timestamptz; previous relay_hosted.text_supplier_incidents;
    streak integer; delays constant integer[] := ARRAY[0,0,30,60,300,900,3600];
BEGIN
    IF status NOT IN (500,502,503,504,529) THEN RETURN; END IF;
    SELECT a.item INTO target
    FROM relay_hosted.text_requests r JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
    JOIN relay_hosted.text_inventory i ON i.id=a.item
    WHERE (r.offer_id,r.id,r.attempt_id)=(oid,rid,aid)
        AND r.execution IN ('dispatched','uncertain') AND r.closed_at IS NULL
        AND i.local_source IS NULL
        AND NOT EXISTS(SELECT FROM relay_hosted.local_account_supply l WHERE l.item=a.item)
    FOR UPDATE OF r;
    IF NOT FOUND OR EXISTS(SELECT FROM relay_hosted.text_terminal_evidence t WHERE t.request_id=rid)
        THEN RETURN; END IF;
    -- A physical API source already admits at most one outstanding claim.
    SELECT * INTO previous FROM relay_hosted.text_supplier_incidents WHERE item=target FOR UPDATE;
    IF previous.attempt=aid THEN RETURN; END IF;
    stamp:=clock_timestamp();
    streak:=CASE WHEN previous.retry_at >= stamp-interval '10 minutes'
        THEN least(7,previous.failures+1) ELSE 1 END;
    INSERT INTO relay_hosted.text_supplier_incidents(item,attempt,failures,retry_at)
        VALUES(target,aid,streak,stamp+delays[streak]*interval '1 second')
    ON CONFLICT(item) DO UPDATE SET attempt=excluded.attempt,failures=excluded.failures,retry_at=excluded.retry_at;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.record_supplier_failure(uuid,uuid,uuid,integer) FROM PUBLIC;

-- Use the same terminal evidence for HTTP, streaming and recovered attempts.
-- A late receipt for the failing send is not a successful new trial.
CREATE FUNCTION relay_hosted.clear_supplier_incident() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog'
AS $$
BEGIN
    DELETE FROM relay_hosted.text_supplier_incidents f
    USING relay_hosted.text_requests r, relay_hosted.text_purchase_attempts a
    WHERE r.id=NEW.request_id AND a.attempt_id=r.attempt_id AND f.item=a.item
        AND f.attempt<>r.attempt_id;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.clear_supplier_incident() FROM PUBLIC;
CREATE TRIGGER clear_supplier_incident AFTER INSERT ON relay_hosted.text_terminal_evidence
    FOR EACH ROW WHEN (NEW.outcome='completed') EXECUTE FUNCTION relay_hosted.clear_supplier_incident();

-- Narrow the existing authorized set at BOTH quotation and physical claim.
-- A transient alone must never authorize buying a more expensive substitute
-- in automatic mode. Explicit ordered policies keep their configured fallback.
ALTER FUNCTION relay_hosted.text_request_api_supply(relay_hosted.text_requests,relay_hosted.text_offers,timestamptz)
    RENAME TO authorized_text_request_supply;
CREATE FUNCTION relay_hosted.text_request_api_supply(
    r relay_hosted.text_requests, o relay_hosted.text_offers, stamp timestamptz)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    WITH routes AS MATERIALIZED (
        SELECT s AS binding, f.item IS NOT NULL AS cooling
        FROM relay_hosted.authorized_text_request_supply(r,o,stamp) s
        LEFT JOIN relay_hosted.text_supplier_incidents f ON f.item=s.id AND f.retry_at>stamp
    ), ceiling AS (
        SELECT min(relay_hosted.text_request_purchase_bound(binding,r,stamp)) AS cost
        FROM routes WHERE cooling AND NOT EXISTS (
            SELECT FROM relay_hosted.text_pool_rotation_changes p
            WHERE (p.operation_id,p.scope_id)=((r).rotation_operation_id,(o).scope_id) AND p.mode<>'automatic')
    )
    SELECT (binding).* FROM routes CROSS JOIN ceiling
    WHERE NOT cooling AND CASE WHEN ceiling.cost IS NULL THEN true
        ELSE relay_hosted.text_request_purchase_bound(binding,r,stamp)<=ceiling.cost END
$$;
REVOKE ALL ON FUNCTION relay_hosted.text_request_api_supply(
    relay_hosted.text_requests,relay_hosted.text_offers,timestamptz) FROM PUBLIC;
