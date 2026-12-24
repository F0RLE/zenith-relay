-- Turning off optional checks must not leave an item quarantined forever.
-- Keep leases and failure history intact; other route constraints still apply.
CREATE OR REPLACE FUNCTION relay_hosted.source_probe_failed(binding relay_hosted.text_supply_binding) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.source_probe_jobs j
        JOIN relay_hosted.source_probe_settings p ON (p.installation_id,p.source_id)=(j.installation_id,(binding).source_id)
        WHERE j.item=(binding).id AND j.failures>0 AND p.interval_s IS NOT NULL)
$$;

-- Seed a schedule from recent successful traffic on this exact inventory
-- item and purchase revision, including traffic before checks were enabled.
CREATE FUNCTION relay_hosted.seed_source_probe() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
BEGIN
    WITH recent AS MATERIALIZED (
        SELECT r.attempt_id,r.closed_at,r.execution,r.basis FROM relay_hosted.text_requests r
        WHERE r.started_at>=statement_timestamp()-make_interval(secs=>NEW.interval_s)
        ORDER BY r.started_at DESC,r.id DESC LIMIT 4096
    )
    INSERT INTO relay_hosted.source_probe_jobs AS j(item,installation_id,settings_revision,rate_revision,due_at)
    SELECT a.item,NEW.installation_id,NEW.revision,a.rate_revision,max(r.closed_at)+make_interval(secs=>NEW.interval_s)
    FROM recent r JOIN relay_hosted.text_purchase_attempts a ON a.attempt_id=r.attempt_id
    JOIN relay_hosted.text_inventory i ON i.id=a.item
    JOIN relay_hosted.text_model_rules m ON (m.id,m.purchase_revision)=(a.item,a.rate_revision)
    WHERE i.source_id=NEW.source_id AND r.execution='completed' AND r.basis='provider_final' AND r.closed_at IS NOT NULL
    GROUP BY a.item,a.rate_revision
    ON CONFLICT(item) DO UPDATE SET settings_revision=excluded.settings_revision,
        rate_revision=excluded.rate_revision,due_at=excluded.due_at
    WHERE j.lease IS NULL AND j.failures=0;
    RETURN NULL;
END $$;
CREATE TRIGGER seed_source_probe AFTER INSERT OR UPDATE OF interval_s ON relay_hosted.source_probe_settings
    FOR EACH ROW WHEN (NEW.interval_s IS NOT NULL) EXECUTE FUNCTION relay_hosted.seed_source_probe();
REVOKE ALL ON FUNCTION relay_hosted.seed_source_probe() FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.defer_successful_probe() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
BEGIN
    -- Coalesce updates on busy models without probing earlier than one
    -- interval after the last observed success. Never steal a live lease.
    INSERT INTO relay_hosted.source_probe_jobs AS j(item,installation_id,settings_revision,rate_revision,due_at)
    SELECT a.item,p.installation_id,p.revision,a.rate_revision,
        NEW.closed_at+make_interval(secs=>p.interval_s+least(30,p.interval_s/10))
    FROM relay_hosted.text_purchase_attempts a JOIN relay_hosted.text_inventory i ON i.id=a.item
    JOIN relay_hosted.source_probe_settings p ON p.source_id=i.source_id AND p.interval_s IS NOT NULL
    JOIN relay_hosted.text_model_rules m ON (m.id,m.purchase_revision)=(a.item,a.rate_revision)
    LEFT JOIN relay_hosted.source_probe_jobs prior ON prior.item=a.item
    WHERE a.attempt_id=NEW.attempt_id AND prior.lease IS NULL AND coalesce(prior.failures,0)=0
        AND (prior.item IS NULL OR prior.due_at<=NEW.closed_at+make_interval(secs=>p.interval_s)
            OR (prior.settings_revision,prior.rate_revision)<>(p.revision,a.rate_revision))
    ON CONFLICT(item) DO UPDATE SET due_at=excluded.due_at,settings_revision=excluded.settings_revision,
        rate_revision=excluded.rate_revision
    WHERE j.lease IS NULL AND j.failures=0 AND j.settings_revision<=excluded.settings_revision
        AND j.rate_revision<=excluded.rate_revision AND (j.due_at<excluded.due_at
            OR (j.settings_revision,j.rate_revision)<>(excluded.settings_revision,excluded.rate_revision));
    RETURN NULL;
END $$;
