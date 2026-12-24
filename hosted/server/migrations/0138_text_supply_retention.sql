-- Sets may be created without a hold (e.g. an unfunded quote). Do not
-- repeatedly scan the first page of old, referenced financial evidence.
-- Losing the scan position on a crash only restarts the sweep.
CREATE UNLOGGED TABLE relay_hosted.text_supply_sweep (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    last_created timestamptz NOT NULL,
    last_id bigint NOT NULL
);
REVOKE ALL ON relay_hosted.text_supply_sweep FROM PUBLIC;

CREATE FUNCTION relay_hosted.purge_text_supply() RETURNS void
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
DECLARE cursor_row relay_hosted.text_supply_sweep; batch bigint[]; unlocked bigint[];
BEGIN
    IF NOT pg_try_advisory_xact_lock(98653250,-1) THEN RETURN; END IF;
    LOCK TABLE relay_hosted.text_supply_cache,relay_hosted.text_supply_sets IN ROW EXCLUSIVE MODE NOWAIT;
    DELETE FROM relay_hosted.text_supply_cache WHERE slot IN (
        SELECT slot FROM relay_hosted.text_supply_cache
        WHERE valid_until<=statement_timestamp() ORDER BY slot LIMIT 128 FOR UPDATE SKIP LOCKED
    );
    SELECT * INTO cursor_row FROM relay_hosted.text_supply_sweep;
    WITH page AS MATERIALIZED (
        SELECT id,created_at FROM relay_hosted.text_supply_sets
        WHERE (created_at,id)>(coalesce(cursor_row.last_created,'-infinity'),coalesce(cursor_row.last_id,0))
            AND created_at<=statement_timestamp()-interval '30 days'
        ORDER BY created_at,id LIMIT 128
    )
    SELECT array_agg(id),max(created_at),(array_agg(id ORDER BY created_at DESC,id DESC))[1]
        INTO batch,cursor_row.last_created,cursor_row.last_id FROM page;
    IF batch IS NULL THEN
        DELETE FROM relay_hosted.text_supply_sweep;
        RETURN;
    END IF;
    INSERT INTO relay_hosted.text_supply_sweep(last_created,last_id)
        VALUES(cursor_row.last_created,cursor_row.last_id)
    ON CONFLICT(singleton) DO UPDATE SET last_created=excluded.last_created,last_id=excluded.last_id;

    -- Readers reusing old evidence take KEY SHARE. Skip busy rows. Repeat
    -- the reference check after locking: a reader may have just committed.
    SELECT array_agg(id) INTO unlocked FROM (
        SELECT s.id FROM relay_hosted.text_supply_sets s
        WHERE s.id=ANY(batch)
            AND NOT EXISTS(SELECT FROM relay_hosted.text_requests r WHERE r.supply_set_id=s.id)
            AND NOT EXISTS(SELECT FROM relay_hosted.text_supply_cache c WHERE c.snapshot=s.id)
        FOR UPDATE OF s SKIP LOCKED
    ) available;
    IF unlocked IS NOT NULL THEN
        DELETE FROM relay_hosted.text_supply_sets s WHERE s.id=ANY(unlocked)
            AND NOT EXISTS(SELECT FROM relay_hosted.text_requests r WHERE r.supply_set_id=s.id)
            AND NOT EXISTS(SELECT FROM relay_hosted.text_supply_cache c WHERE c.snapshot=s.id);
    END IF;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.purge_text_supply() FROM PUBLIC;

-- Use the existing worker maintenance capability, not a new data grant.
CREATE OR REPLACE FUNCTION relay_hosted.purge_text_route_hints() RETURNS void
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
BEGIN
    BEGIN
        LOCK TABLE relay_hosted.text_route_hints IN ROW EXCLUSIVE MODE NOWAIT;
        DELETE FROM relay_hosted.text_route_hints WHERE slot IN (
            SELECT slot FROM relay_hosted.text_route_hints
            WHERE latest<=statement_timestamp()-interval '5 minutes' FOR UPDATE SKIP LOCKED
        );
    EXCEPTION WHEN lock_not_available THEN NULL;
    END;
    BEGIN
        PERFORM relay_hosted.purge_text_supply();
    EXCEPTION WHEN lock_not_available THEN NULL;
    END;
END $$;
