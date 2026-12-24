-- Private operator policy, shared by every executor and every customer key.
CREATE TABLE relay_hosted.text_workspace_dispatch_limits (
    workspace_id uuid PRIMARY KEY REFERENCES relay_hosted.workspaces(id) ON DELETE CASCADE,
    max_active smallint NOT NULL CHECK (max_active BETWEEN 1 AND 20)
);
REVOKE ALL ON relay_hosted.text_workspace_dispatch_limits FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.text_workspace_dispatch_full(space uuid)
    RETURNS boolean LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
BEGIN
    RETURN EXISTS(SELECT FROM relay_hosted.text_requests r
        WHERE r.workspace_id=space AND r.closed_at IS NULL AND r.execution IN ('dispatched','uncertain')
        OFFSET coalesce((SELECT max_active FROM relay_hosted.text_workspace_dispatch_limits
            WHERE workspace_id=space),2)-1);
END $$;

-- One row per explicitly approved API credential, not per model or wire.
CREATE TABLE relay_hosted.text_api_windows (
    source_id uuid PRIMARY KEY,
    installation_id uuid NOT NULL,
    purpose text NOT NULL DEFAULT 'provider' CHECK (purpose='provider'),
    provider_revision bigint NOT NULL,
    proxy_revision bigint NOT NULL,
    ceiling smallint NOT NULL CHECK (ceiling BETWEEN 1 AND 32),
    slots smallint NOT NULL DEFAULT 1 CHECK (slots BETWEEN 1 AND ceiling),
    successes smallint NOT NULL DEFAULT 0 CHECK (successes BETWEEN 0 AND 127),
    changed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    FOREIGN KEY (installation_id,source_id,purpose)
        REFERENCES relay_hosted.connection_secret_slots ON DELETE CASCADE
);
REVOKE ALL ON relay_hosted.text_api_windows FROM PUBLIC;

CREATE FUNCTION relay_hosted.configure_text_api_window(src uuid, maximum integer)
    RETURNS void LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog'
AS $$
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||src::text,0));
    IF maximum=1 THEN
        DELETE FROM relay_hosted.text_api_windows WHERE source_id=src;
        RETURN;
    END IF;
    INSERT INTO relay_hosted.text_api_windows(source_id,installation_id,provider_revision,proxy_revision,ceiling)
    SELECT src,g.installation_id,g.provider_revision,g.proxy_revision,maximum
    FROM relay_hosted.text_live_generations g
    WHERE g.source_id=src
        AND NOT EXISTS(SELECT FROM relay_hosted.local_account_sources a WHERE a.source_id=src)
        AND NOT EXISTS(SELECT FROM relay_hosted.source_grant_capacity v WHERE v.connection_id=src)
        AND EXISTS(SELECT FROM relay_hosted.text_inventory i
            WHERE (i.source_id,i.provider_revision,i.proxy_revision)=(src,g.provider_revision,g.proxy_revision)
                AND i.local_source IS NULL)
    ON CONFLICT (source_id) DO UPDATE SET installation_id=excluded.installation_id,
        provider_revision=excluded.provider_revision,proxy_revision=excluded.proxy_revision,
        ceiling=excluded.ceiling,slots=1,successes=0,changed_at=clock_timestamp();
    IF NOT FOUND THEN RAISE EXCEPTION 'expected an active API source'; END IF;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.configure_text_api_window(uuid,integer) FROM PUBLIC;

CREATE FUNCTION relay_hosted.text_api_slots(src uuid) RETURNS integer
    LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
DECLARE w relay_hosted.text_api_windows;
BEGIN
    SELECT * INTO w FROM relay_hosted.text_api_windows WHERE source_id=src;
    IF NOT FOUND OR w.slots=1 THEN RETURN 1; END IF;
    IF NOT EXISTS(SELECT FROM relay_hosted.text_live_generations g
        WHERE (g.installation_id,g.source_id,g.provider_revision,g.proxy_revision)
            =(w.installation_id,src,w.provider_revision,w.proxy_revision))
        OR EXISTS(SELECT FROM relay_hosted.source_grant_capacity v WHERE v.connection_id=src)
        OR EXISTS(SELECT FROM relay_hosted.local_account_sources a WHERE a.source_id=src)
        OR EXISTS(SELECT FROM relay_hosted.text_supplier_incidents f
            JOIN relay_hosted.text_inventory i ON i.id=f.item
            WHERE (i.source_id,i.provider_revision,i.proxy_revision)=(src,w.provider_revision,w.proxy_revision)
                AND f.retry_at>statement_timestamp()-interval '10 minutes')
        THEN RETURN 1; END IF;
    RETURN w.slots;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.text_api_slots(uuid) FROM PUBLIC;

-- Probes and revocation still use text_source_in_flight (ANY outstanding send).
CREATE FUNCTION relay_hosted.text_api_available(src uuid) RETURNS integer
    LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
DECLARE slots integer:=relay_hosted.text_api_slots(src);
BEGIN
    IF slots=1 THEN RETURN CASE WHEN relay_hosted.text_source_in_flight(src) THEN 0 ELSE 1 END; END IF;
    RETURN slots-(SELECT count(*)::integer
        FROM relay_hosted.text_requests r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        LEFT JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
        LEFT JOIN relay_hosted.text_inventory i ON i.id=a.item
        WHERE r.closed_at IS NULL AND r.execution IN ('dispatched','uncertain')
            AND coalesce(i.source_id,o.source_id)=src);
END $$;
REVOKE ALL ON FUNCTION relay_hosted.text_api_available(uuid) FROM PUBLIC;

CREATE OR REPLACE FUNCTION relay_hosted.text_capacity_busy(src uuid) RETURNS boolean
    LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
DECLARE physical uuid; slots integer;
BEGIN
    SELECT a.capacity_key,coalesce((p.policy->>'slots')::integer,1) INTO physical,slots
        FROM relay_hosted.local_account_sources a
        JOIN relay_hosted.service_control c ON c.installation_id=a.installation_id
        LEFT JOIN relay_hosted.local_account_rotation p
            ON (p.scope_id,p.capacity_key)=(c.qualification_scope_ref,a.capacity_key)
        WHERE a.source_id=src;
    IF physical IS NULL THEN RETURN relay_hosted.text_api_available(src)<=0; END IF;
    RETURN EXISTS(
        SELECT FROM relay_hosted.text_requests r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        LEFT JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
        LEFT JOIN relay_hosted.text_inventory i ON i.id=a.item
        JOIN relay_hosted.local_account_sources s ON s.source_id=coalesce(i.source_id,o.source_id)
        WHERE r.closed_at IS NULL AND r.execution IN ('dispatched','uncertain') AND s.capacity_key=physical
        OFFSET slots-1);
END $$;

-- Compare live contenders against *free* slots, not the configured maximum.
CREATE OR REPLACE FUNCTION relay_hosted.text_dispatch_preceded(
    origin text, req relay_hosted.text_requests, src uuid, installation uuid, stamp timestamptz)
    RETURNS boolean LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog'
AS $$
DECLARE physical uuid; available integer;
BEGIN
    IF NOT EXISTS (SELECT FROM relay_hosted.text_requests w
        WHERE w.execution='reserved' AND w.dispatch_wait_until>stamp AND w.id<>req.id)
        THEN RETURN false; END IF;
    SELECT a.capacity_key,coalesce((p.policy->>'slots')::integer,1)
        INTO physical,available
        FROM relay_hosted.local_account_sources a
        JOIN relay_hosted.service_control c ON c.installation_id=a.installation_id
        LEFT JOIN relay_hosted.local_account_rotation p
            ON (p.scope_id,p.capacity_key)=(c.qualification_scope_ref,a.capacity_key)
        WHERE a.source_id=src AND a.installation_id=installation;
    IF physical IS NULL THEN
        available:=relay_hosted.text_api_available(src);
    ELSIF available>1 THEN
        SELECT available-count(*) INTO available
        FROM relay_hosted.text_requests r JOIN relay_hosted.text_offers o ON o.id=r.offer_id
        LEFT JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
        LEFT JOIN relay_hosted.text_inventory i ON i.id=a.item
        JOIN relay_hosted.local_account_sources s ON s.source_id=coalesce(i.source_id,o.source_id)
        WHERE r.closed_at IS NULL AND r.execution IN ('dispatched','uncertain') AND s.capacity_key=physical;
    END IF;
    IF available<=0 THEN RETURN true; END IF;
    RETURN EXISTS (
        SELECT FROM relay_hosted.text_requests w
        JOIN relay_hosted.text_offers o ON o.id=w.offer_id
        JOIN relay_hosted.text_model_rules rule ON rule.id=o.inventory_id AND rule.enabled AND rule.admitted
            AND o.revision>=rule.first_live_revision
        JOIN relay_hosted.customer_keys k ON k.id=w.key_id
        WHERE w.execution='reserved' AND w.dispatch_wait_until>stamp
            AND least(w.claim_by,k.expires_at)>stamp AND w.authority_epoch=req.authority_epoch
            AND CASE WHEN w.workspace_id=req.workspace_id THEN (w.started_at,w.id)<(req.started_at,req.id)
                ELSE (relay_hosted.text_dispatch_rank(w.workspace_id,w.started_at),w.workspace_id)
                    < ((SELECT relay_hosted.text_dispatch_rank(req.workspace_id,req.started_at)),req.workspace_id) END
            AND relay_hosted.qualified_key_workspace(origin,k.id,k.verifier)=w.workspace_id
            AND relay_hosted.key_allows_model(k.id,o.model)
            AND NOT relay_hosted.text_workspace_dispatch_full(w.workspace_id)
            AND NOT relay_hosted.model_publication_due(installation,o.model,true,stamp)
            AND EXISTS (SELECT FROM relay_hosted.text_request_api_supply(w,o,stamp) p
                WHERE (p.source_id=src OR (physical IS NOT NULL AND EXISTS (
                    SELECT FROM relay_hosted.local_account_sources a
                    WHERE a.source_id=p.source_id AND a.installation_id=installation AND a.capacity_key=physical)))
                    AND least(p.valid_until,p.scope_expires_at)>stamp
                    AND relay_hosted.text_source_state(p.source_id,p.model,
                        relay_hosted.text_request_purchase_bound(p,w,stamp),stamp)='ready')
        OFFSET available-1
    );
END $$;

-- Enrich only an already-authorized projection. No change to the older
-- contract or to account, conversion and cache fields.
CREATE OR REPLACE FUNCTION relay_hosted.request_text_candidates(
    origin text, rid uuid, aid uuid, kid uuid, tag bytea, affinity bytea)
    RETURNS jsonb LANGUAGE plpgsql SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE choices jsonb; position_us bigint;
BEGIN
    choices:=CASE WHEN affinity IS NULL
        THEN relay_hosted.request_text_candidates(origin,rid,aid,kid,tag)
        ELSE relay_hosted.warm_text_candidates(origin,rid,aid,kid,tag,affinity) END;
    IF choices IS NULL THEN RETURN NULL; END IF;
    SELECT (extract(epoch FROM relay_hosted.text_dispatch_rank(r.workspace_id,r.started_at))*1000000)::bigint
        INTO position_us FROM relay_hosted.text_requests r
        WHERE (r.id,r.attempt_id,r.key_id,r.send_tag)=(rid,aid,kid,tag) AND r.execution='reserved';
    IF position_us IS NULL THEN RETURN NULL; END IF;
    IF EXISTS(SELECT FROM relay_hosted.text_api_windows WHERE slots>1) THEN
        choices:=jsonb_set(choices,'{items}',coalesce((
            SELECT jsonb_agg(item || jsonb_build_object('api_slots',
                relay_hosted.text_api_slots((item->>'source')::uuid)) ORDER BY n)
            FROM jsonb_array_elements(choices->'items') WITH ORDINALITY x(item,n)
        ),'[]'::jsonb));
    END IF;
    RETURN choices || jsonb_build_object('rank_us',position_us);
END $$;

-- A late success from a sibling in the same burst cannot be a recovery
-- trial. Concurrent failures of that burst count as one incident.
ALTER TABLE relay_hosted.text_supplier_incidents ADD COLUMN reported_at timestamptz;
CREATE OR REPLACE FUNCTION relay_hosted.record_supplier_failure(oid uuid, rid uuid, aid uuid, status integer)
    RETURNS void LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog'
AS $$
DECLARE target uuid; src uuid; sent timestamptz; stamp timestamptz; previous relay_hosted.text_supplier_incidents;
    streak integer; delays constant integer[] := ARRAY[0,0,30,60,300,900,3600];
BEGIN
    IF status NOT IN (500,502,503,504,529) THEN RETURN; END IF;
    SELECT a.item,i.source_id,r.claimed_at INTO target,src,sent
    FROM relay_hosted.text_requests r JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
    JOIN relay_hosted.text_inventory i ON i.id=a.item
    WHERE (r.offer_id,r.id,r.attempt_id)=(oid,rid,aid)
        AND r.execution IN ('dispatched','uncertain') AND r.closed_at IS NULL
        AND i.local_source IS NULL
        AND NOT EXISTS(SELECT FROM relay_hosted.local_account_supply l WHERE l.item=a.item)
    FOR UPDATE OF r;
    IF NOT FOUND OR EXISTS(SELECT FROM relay_hosted.text_terminal_evidence t WHERE t.request_id=rid)
        THEN RETURN; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('text-source:'||src::text,0));
    SELECT * INTO previous FROM relay_hosted.text_supplier_incidents WHERE item=target FOR UPDATE;
    IF previous.attempt=aid OR previous.reported_at>=sent THEN RETURN; END IF;
    stamp:=clock_timestamp();
    streak:=CASE WHEN previous.retry_at >= stamp-interval '10 minutes'
        THEN least(7,previous.failures+1) ELSE 1 END;
    INSERT INTO relay_hosted.text_supplier_incidents(item,attempt,failures,retry_at,reported_at)
        VALUES(target,aid,streak,stamp+delays[streak]*interval '1 second',stamp)
    ON CONFLICT(item) DO UPDATE SET attempt=excluded.attempt,failures=excluded.failures,
        retry_at=excluded.retry_at,reported_at=stamp;
    UPDATE relay_hosted.text_api_windows w SET slots=greatest(1,w.slots/2),successes=0,changed_at=stamp
        FROM relay_hosted.text_inventory i WHERE i.id=target AND w.changed_at<=sent
        AND (w.source_id,w.provider_revision,w.proxy_revision)=(src,i.provider_revision,i.proxy_revision);
END $$;

CREATE FUNCTION relay_hosted.backoff_text_api_window() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog'
AS $$
BEGIN
    IF NEW.not_before>clock_timestamp() AND (TG_OP='INSERT' OR NEW.not_before>OLD.not_before) THEN
        UPDATE relay_hosted.text_api_windows SET slots=greatest(1,slots/2),successes=0,
            changed_at=clock_timestamp() WHERE source_id=NEW.source_id;
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION relay_hosted.backoff_text_api_window() FROM PUBLIC;
CREATE TRIGGER backoff_api_after_cooldown AFTER INSERT OR UPDATE ON relay_hosted.text_route_waits
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.backoff_text_api_window();

CREATE OR REPLACE FUNCTION relay_hosted.clear_supplier_incident() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog'
AS $$
DECLARE sent timestamptz; target uuid; src uuid; provider_rev bigint; proxy_rev bigint;
    window_row relay_hosted.text_api_windows; grow boolean;
BEGIN
    IF NOT EXISTS (SELECT FROM relay_hosted.text_supplier_incidents)
        AND NOT EXISTS (SELECT FROM relay_hosted.text_api_windows) THEN RETURN NEW; END IF;
    SELECT r.claimed_at,a.item,i.source_id,i.provider_revision,i.proxy_revision
        INTO sent,target,src,provider_rev,proxy_rev
        FROM relay_hosted.text_requests r JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
        JOIN relay_hosted.text_inventory i ON i.id=a.item
        WHERE r.id=NEW.request_id AND r.closed_at IS NULL AND r.execution IN ('dispatched','uncertain')
            AND NEW.observed_at<r.close_by;
    IF NOT FOUND THEN RETURN NEW; END IF;
    DELETE FROM relay_hosted.text_supplier_incidents f
        WHERE f.item=target AND (f.reported_at IS NULL OR f.reported_at<sent)
            AND f.attempt<>(SELECT attempt_id FROM relay_hosted.text_requests WHERE id=NEW.request_id);
    -- Require fresh, priced terminal evidence and demand on this binding.
    -- Old attempts do not undo a backoff or a generation/policy change.
    IF NEW.input_tokens IS NULL OR NEW.output_tokens IS NULL OR sent IS NULL THEN RETURN NEW; END IF;
    SELECT * INTO window_row FROM relay_hosted.text_api_windows w
        WHERE (w.source_id,w.provider_revision,w.proxy_revision)=(src,provider_rev,proxy_rev)
            AND w.slots<w.ceiling AND w.changed_at<=sent FOR UPDATE;
    IF NOT FOUND OR relay_hosted.text_api_available(src)>0
        OR EXISTS(SELECT FROM relay_hosted.text_supplier_incidents f WHERE f.item=target)
        OR NOT EXISTS(SELECT FROM relay_hosted.text_requests r
            JOIN relay_hosted.text_offers o ON o.id=r.offer_id
            WHERE r.execution='reserved' AND r.dispatch_wait_until>statement_timestamp()
                AND EXISTS(SELECT FROM relay_hosted.text_supply_members(r,o) m WHERE m.item=target))
        THEN RETURN NEW; END IF;
    grow:=window_row.successes+1>=4*window_row.slots;
    UPDATE relay_hosted.text_api_windows SET
        successes=CASE WHEN grow THEN 0 ELSE successes+1 END,
        slots=slots+grow::integer,changed_at=CASE WHEN grow THEN clock_timestamp() ELSE changed_at END
        WHERE source_id=src;
    RETURN NEW;
END $$;
