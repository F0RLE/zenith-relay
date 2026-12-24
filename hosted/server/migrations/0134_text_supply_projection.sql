-- Select the latest compatible envelope before applying fences. A withdrawn
-- check must not expose a cheaper, older version. Filter in sets instead of
-- opening a nested SQL function for every account on every catalog read.
CREATE OR REPLACE FUNCTION relay_hosted.text_compatible_supply(scope uuid, model_id text, inputs integer,
    outputs integer, multiplier integer, overhead integer, closure integer, fresh_only boolean, wire text)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    WITH newest AS MATERIALIZED (
        SELECT DISTINCT ON (b.source_id) b AS binding,b.id,b.scope_id,b.source_id,b.model,
            least(b.valid_until,b.scope_expires_at) AS expiry
        FROM relay_hosted.text_supply_binding b
        JOIN relay_hosted.text_inventory i ON i.id=b.id AND i.wire_api=wire
        WHERE (b.scope_id,b.model,b.tokens_per_byte,b.overhead_tokens,b.close_after_s)
            =(scope,model_id,multiplier,overhead,closure)
            AND b.max_input_bytes>=inputs AND b.max_output_tokens>=outputs
        ORDER BY b.source_id,b.checked_at DESC,b.id
    )
    SELECT (n.binding).* FROM newest n
    JOIN relay_hosted.service_control c ON c.qualification_scope_ref=n.scope_id
    LEFT JOIN relay_hosted.local_account_supply a ON a.item=n.id
    LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(c.installation_id,n.source_id)
    WHERE NOT fresh_only OR (n.expiry>statement_timestamp() AND NOT coalesce(v.paused,false)
        AND (a.item IS NULL OR (a.configured AND a.ready_until>statement_timestamp()))
        AND NOT EXISTS(SELECT FROM relay_hosted.text_generation_blocks f WHERE f.item=n.id)
        AND NOT EXISTS(SELECT FROM relay_hosted.source_model_blocks b
            WHERE (b.installation_id,b.source_id,b.model)=(c.installation_id,n.source_id,n.model)))
$$;

-- Only the plain JSON/SSE intersection can be shared. Per-workspace
-- transport proofs, cache writes and opaque parents are never cache keys.
-- A miss, crash or hash collision simply re-runs the authoritative query.
CREATE UNLOGGED TABLE relay_hosted.text_supply_cache (
    slot integer PRIMARY KEY CHECK (slot BETWEEN 0 AND 4095),
    offer_id uuid NOT NULL,
    streaming boolean NOT NULL,
    snapshot bigint NOT NULL REFERENCES relay_hosted.text_supply_sets(id),
    has_account boolean NOT NULL,
    valid_from timestamptz NOT NULL,
    valid_until timestamptz NOT NULL,
    generations bigint[] NOT NULL
);
CREATE INDEX text_supply_cache_snapshot ON relay_hosted.text_supply_cache(snapshot);

-- Use MVCC counters, not a sequence: a change must become visible in the
-- very same snapshot as its invalidation, including on rollback. Writers
-- touch only one counter per transaction; readers never lock the clock.
CREATE TABLE relay_hosted.text_supply_clock (
    shard integer PRIMARY KEY CHECK (shard BETWEEN 0 AND 31),
    generation bigint NOT NULL DEFAULT 0
);
INSERT INTO relay_hosted.text_supply_clock(shard) SELECT generate_series(0,31);
CREATE FUNCTION relay_hosted.text_supply_generations() RETURNS bigint[]
    LANGUAGE sql STABLE SET search_path TO 'pg_catalog' AS $$
    SELECT array_agg(generation ORDER BY shard) FROM relay_hosted.text_supply_clock
$$;
CREATE FUNCTION relay_hosted.touch_text_supply() RETURNS trigger
    LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
BEGIN
    IF TG_NAME='invalidate_text_readiness' THEN
        IF NOT EXISTS(
            SELECT FROM previous p FULL JOIN updated u ON u.item=p.item
            WHERE (p.configured,p.source_id,p.installation_id) IS DISTINCT FROM
                  (u.configured,u.source_id,u.installation_id)
                OR u.ready_until<p.ready_until
                OR (u.ready_until>statement_timestamp() AND p.ready_until<=statement_timestamp())
        ) THEN RETURN NULL; END IF;
    END IF;
    UPDATE relay_hosted.text_supply_clock SET generation=generation+1
        WHERE shard=mod(pg_current_xact_id()::text::bigint,32);
    RETURN NULL;
END $$;

-- Dependencies of bound_text_routes, text_compatible_supply, affordability,
-- source_probe_failed and text_stream_available. Account-only, grant quotas,
-- per-key consent, budgets and dispatch permits are checked separately.
DO $$
DECLARE relation text;
BEGIN
    FOREACH relation IN ARRAY ARRAY[
        'text_model_rules','text_inventory','text_offers','text_purchase_rates',
        'text_cache_sale_rates','text_cache_purchase_rates','gemini_cache_sale_rates','gemini_cache_purchase_rates',
        'configuration_revisions','service_control','installations','connection_secret_slots',
        'static_source_provisions','web_source_intakes','reference_publishers','source_serving_changes',
        'source_model_blocks','text_route_fences','text_fences','text_stream_checks',
        'local_account_sources','source_probe_settings'
    ] LOOP
        EXECUTE format('CREATE TRIGGER invalidate_text_supply AFTER INSERT OR UPDATE OR DELETE OR TRUNCATE
            ON relay_hosted.%I FOR EACH STATEMENT EXECUTE FUNCTION relay_hosted.touch_text_supply()',relation);
    END LOOP;
END $$;
CREATE TRIGGER invalidate_roster_insert AFTER INSERT OR DELETE ON relay_hosted.local_account_rotation
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.touch_text_supply();
CREATE TRIGGER invalidate_roster_routes AFTER UPDATE ON relay_hosted.local_account_rotation
    FOR EACH ROW WHEN ((OLD.routes,OLD.capacity_key,OLD.scope_id) IS DISTINCT FROM (NEW.routes,NEW.capacity_key,NEW.scope_id))
    EXECUTE FUNCTION relay_hosted.touch_text_supply();
CREATE TRIGGER invalidate_roster_reset AFTER TRUNCATE ON relay_hosted.local_account_rotation
    FOR EACH STATEMENT EXECUTE FUNCTION relay_hosted.touch_text_supply();
CREATE TRIGGER invalidate_text_supply AFTER INSERT OR DELETE OR TRUNCATE ON relay_hosted.local_account_supply
    FOR EACH STATEMENT EXECUTE FUNCTION relay_hosted.touch_text_supply();
-- Extending a live readiness lease cannot change the answer before the
-- expiry already stored in the cache. A withdrawal or return can.
CREATE TRIGGER invalidate_text_readiness AFTER UPDATE ON relay_hosted.local_account_supply
    REFERENCING OLD TABLE AS previous NEW TABLE AS updated
    FOR EACH STATEMENT EXECUTE FUNCTION relay_hosted.touch_text_supply();
CREATE TRIGGER invalidate_probe_failure AFTER UPDATE OF failures ON relay_hosted.source_probe_jobs
    FOR EACH ROW WHEN ((OLD.failures>0) IS DISTINCT FROM (NEW.failures>0))
    EXECUTE FUNCTION relay_hosted.touch_text_supply();
CREATE TRIGGER invalidate_failed_probe_insert AFTER INSERT ON relay_hosted.source_probe_jobs
    FOR EACH ROW WHEN (NEW.failures>0) EXECUTE FUNCTION relay_hosted.touch_text_supply();
CREATE TRIGGER invalidate_failed_probe_delete AFTER DELETE ON relay_hosted.source_probe_jobs
    FOR EACH ROW WHEN (OLD.failures>0) EXECUTE FUNCTION relay_hosted.touch_text_supply();
CREATE TRIGGER invalidate_probe_reset AFTER TRUNCATE ON relay_hosted.source_probe_jobs
    FOR EACH STATEMENT EXECUTE FUNCTION relay_hosted.touch_text_supply();

CREATE FUNCTION relay_hosted.current_text_supply_ref(offer uuid, stream boolean)
    RETURNS relay_hosted.text_supply_cache
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT c.* FROM relay_hosted.text_supply_cache c
    WHERE c.slot=(hashtext(offer::text||stream::text)&4095)
        AND (c.offer_id,c.streaming)=(offer,stream)
        AND c.valid_from<=statement_timestamp() AND c.valid_until>statement_timestamp()
        AND c.generations=relay_hosted.text_supply_generations()
$$;

-- Read the generation in the same statement that computes the supply. If
-- another writer commits before publication, the new cache line is already
-- stale. The inner claim always rechecks the live supply, not this cache.
CREATE FUNCTION relay_hosted.prepare_text_supply(o relay_hosted.text_offers, stream boolean)
    RETURNS relay_hosted.text_supply_cache
    LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
DECLARE entry relay_hosted.text_supply_cache; selected uuid[];
BEGIN
    entry:=relay_hosted.current_text_supply_ref(o.id,stream);
    IF entry.snapshot IS NOT NULL THEN RETURN entry; END IF;
    SELECT array_agg(s.id),bool_or(a.item IS NOT NULL),
        least(statement_timestamp()+interval '15 seconds',min(least(s.valid_until,s.scope_expires_at,a.ready_until))),
        relay_hosted.text_supply_generations()
    INTO selected,entry.has_account,entry.valid_until,entry.generations
    FROM relay_hosted.text_offer_supply(o) s
    LEFT JOIN relay_hosted.local_account_supply a ON a.item=s.id
    WHERE NOT stream OR relay_hosted.text_stream_available(s.id);
    IF selected IS NULL THEN RETURN NULL; END IF;
    entry.snapshot:=relay_hosted.intern_text_supply(o.scope_id,selected);
    entry.offer_id:=o.id;
    entry.streaming:=stream;
    entry.slot:=hashtext(o.id::text||stream::text)&4095;
    entry.valid_from:=statement_timestamp();
    IF pg_try_advisory_xact_lock(98653250,entry.slot) THEN
        INSERT INTO relay_hosted.text_supply_cache SELECT entry.*
        ON CONFLICT(slot) DO UPDATE SET offer_id=entry.offer_id,streaming=entry.streaming,snapshot=entry.snapshot,
            has_account=entry.has_account,valid_from=entry.valid_from,valid_until=entry.valid_until,generations=entry.generations;
    END IF;
    RETURN entry;
END $$;

CREATE FUNCTION relay_hosted.listed_text_supply(o relay_hosted.text_offers, check_probe boolean)
    RETURNS boolean LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT CASE WHEN (relay_hosted.current_text_supply_ref((o).id,false)).snapshot IS NOT NULL
                  OR (relay_hosted.current_text_supply_ref((o).id,true)).snapshot IS NOT NULL THEN true
        WHEN check_probe THEN EXISTS(SELECT FROM relay_hosted.text_offer_supply(o))
        ELSE EXISTS(SELECT FROM relay_hosted.affordable_text_offer_supply(o)) END
$$;
REVOKE ALL ON relay_hosted.text_supply_cache,relay_hosted.text_supply_clock FROM PUBLIC;
REVOKE ALL ON FUNCTION relay_hosted.touch_text_supply(),relay_hosted.text_supply_generations(),
    relay_hosted.current_text_supply_ref(uuid,boolean),relay_hosted.prepare_text_supply(relay_hosted.text_offers,boolean),
    relay_hosted.listed_text_supply(relay_hosted.text_offers,boolean) FROM PUBLIC;
