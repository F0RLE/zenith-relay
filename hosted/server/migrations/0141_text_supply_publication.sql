-- A publication already updates the indexed route heads. Coalesce further
-- work per model so that publishing a batch neither scans the inventory for
-- each member nor waits for an optional cache fill. An occupied slot is a
-- miss, not a reason to stop a publication.
CREATE UNLOGGED TABLE relay_hosted.text_supply_warmup (
    slot integer PRIMARY KEY CHECK (slot BETWEEN 0 AND 4095),
    scope_id uuid NOT NULL,
    model text COLLATE "C" NOT NULL,
    enqueued_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
REVOKE ALL ON relay_hosted.text_supply_warmup FROM PUBLIC;

CREATE FUNCTION relay_hosted.queue_text_supply() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
DECLARE target integer:=hashtext(NEW.scope_id::text||NEW.model)&4095;
BEGIN
    IF pg_try_advisory_xact_lock(98653251,target)
        AND NOT EXISTS(SELECT FROM relay_hosted.text_supply_warmup WHERE slot=target) THEN
        INSERT INTO relay_hosted.text_supply_warmup(slot,scope_id,model)
            VALUES(target,NEW.scope_id,NEW.model) ON CONFLICT DO NOTHING;
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER queue_text_supply AFTER UPDATE OF last_offer,enabled,purchase_revision,admitted
    ON relay_hosted.text_model_rules FOR EACH ROW
    WHEN ((OLD.last_offer,OLD.enabled,OLD.purchase_revision,OLD.admitted)
          IS DISTINCT FROM (NEW.last_offer,NEW.enabled,NEW.purchase_revision,NEW.admitted))
    EXECUTE FUNCTION relay_hosted.queue_text_supply();

-- A roster writer can extend a live lease and then commit AFTER the old
-- deadline. A concurrent reader in that gap must not cache the temporary
-- absence. Try before the eligibility snapshot; never wait for a heartbeat.
-- Cache hits and private selections need no rotation lock.
CREATE OR REPLACE FUNCTION relay_hosted.prepare_text_supply(o relay_hosted.text_offers, stream boolean)
    RETURNS relay_hosted.text_supply_cache
    LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
DECLARE entry relay_hosted.text_supply_cache; publishable boolean;
BEGIN
    entry:=relay_hosted.current_text_supply_ref(o.id,stream);
    IF entry.snapshot IS NOT NULL THEN
        IF EXISTS(SELECT FROM relay_hosted.text_supply_sets s WHERE s.id=entry.snapshot
            AND s.created_at>clock_timestamp()-interval '29 days') THEN RETURN entry; END IF;
        PERFORM FROM relay_hosted.text_supply_sets s WHERE s.id=entry.snapshot FOR KEY SHARE;
        IF FOUND THEN RETURN entry; END IF;
    END IF;
    publishable:=pg_try_advisory_xact_lock_shared(hashtextextended('local-rotation:'||o.scope_id::text,0));
    entry:=relay_hosted.capture_text_supply(o,stream,NULL,NULL,NULL,0::smallint,NULL,NULL,statement_timestamp());
    IF entry.snapshot IS NULL THEN RETURN NULL; END IF;
    IF publishable AND pg_try_advisory_xact_lock(98653250,entry.slot) THEN
        INSERT INTO relay_hosted.text_supply_cache SELECT entry.*
        ON CONFLICT(slot) DO UPDATE SET offer_id=entry.offer_id,streaming=entry.streaming,snapshot=entry.snapshot,
            has_account=entry.has_account,valid_from=entry.valid_from,valid_until=entry.valid_until,generations=entry.generations;
    END IF;
    RETURN entry;
END $$;

-- This is optional work in the cache maintenance loop, never the financial
-- recovery loop. Re-read the published offer; no private parent, key or
-- workspace-specific transport evidence belongs in the shared selection.
CREATE FUNCTION relay_hosted.warm_published_text_supply() RETURNS void
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' SET lock_timeout TO '100ms' AS $$
DECLARE o relay_hosted.text_offers;
BEGIN
    WITH work AS (
        DELETE FROM relay_hosted.text_supply_warmup WHERE slot IN (
            SELECT slot FROM relay_hosted.text_supply_warmup
            ORDER BY enqueued_at,slot LIMIT 1 FOR UPDATE SKIP LOCKED
        ) RETURNING scope_id,model
    )
    SELECT offer.* INTO o FROM work w
    JOIN relay_hosted.service_control c ON c.qualification_scope_ref=w.scope_id AND c.runtime_enabled
    JOIN relay_hosted.text_model_rules r ON (r.scope_id,r.model)=(w.scope_id,w.model) AND r.admitted AND r.enabled
    JOIN relay_hosted.text_offers offer ON (offer.id,offer.inventory_id)=(r.last_offer,r.id)
    WHERE relay_hosted.text_pool_model_enabled(w.scope_id,w.model)
        AND NOT relay_hosted.model_publication_due(c.installation_id,w.model,false,clock_timestamp());
    IF FOUND THEN
        PERFORM relay_hosted.prepare_text_supply(o,false);
        PERFORM relay_hosted.prepare_text_supply(o,true);
    END IF;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.queue_text_supply(),relay_hosted.warm_published_text_supply() FROM PUBLIC;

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
    BEGIN
        PERFORM relay_hosted.warm_published_text_supply();
    EXCEPTION WHEN lock_not_available THEN NULL;
    END;
END $$;
