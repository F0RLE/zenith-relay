-- An installation switch or a missed heartbeat is not an owner withdrawal.
-- Retain the configured server accounts' places while the endpoint is off.
-- This avoids overfilling the roster by adding paid providers in the interim.
CREATE OR REPLACE VIEW relay_hosted.text_route_slots AS
    SELECT h.scope_id,h.account,h.resource_id,h.model,h.wire_api
    FROM relay_hosted.bound_text_routes h
    WHERE h.valid_until>statement_timestamp()
        AND NOT EXISTS(SELECT FROM relay_hosted.text_revoked_items f WHERE f.item=h.item)
    UNION
    SELECT h.scope_id,h.account,h.resource_id,h.model,h.wire_api
    FROM relay_hosted.text_route_heads h
    JOIN relay_hosted.service_control c ON c.qualification_scope_ref=h.scope_id
    JOIN relay_hosted.configuration_revisions q ON q.id=h.scope_id
    JOIN relay_hosted.local_account_supply a ON a.item=h.item AND a.configured
    JOIN relay_hosted.text_inventory i ON i.id=h.item AND i.local_source=a.source_id
    LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(c.installation_id,i.source_id)
    WHERE h.account AND i.base_url LIKE 'https://%' AND i.inventory_epoch=coalesce(v.inventory_epoch,0)
        AND least(q.expires_at,i.valid_until)>statement_timestamp()
        AND NOT EXISTS(SELECT FROM relay_hosted.server_account_endpoints e WHERE e.id=c.installation_id)
        AND NOT EXISTS(SELECT FROM relay_hosted.text_revoked_items f WHERE f.item=h.item);

-- Match each signed source directly, rather than comparing every unbound
-- source with every card. Retired sources keep their physical key while
-- old attempts drain. No new membership can be granted by a stale lease.
CREATE OR REPLACE FUNCTION relay_hosted.refresh_local_account_supply(origin text, roster jsonb)
    RETURNS void LANGUAGE plpgsql STRICT SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
DECLARE scope uuid; iid uuid; configured uuid[]; ready uuid[]; bound boolean;
BEGIN
    SELECT c.qualification_scope_ref,c.installation_id INTO scope,iid
    FROM relay_hosted.installations h JOIN relay_hosted.service_control c ON c.installation_id=h.id
    WHERE h.public_origin=origin AND relay_hosted.account_endpoint_allowed(origin,NULL) AND c.mode='qualification';
    IF scope IS NULL THEN RETURN; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('local-rotation:'||scope::text,0));
    INSERT INTO relay_hosted.local_account_rotation AS prior(scope_id,capacity_key,routes,policy)
        SELECT scope,p.physical,p.routes,p.policy
        FROM jsonb_to_recordset(roster) p(physical uuid,routes jsonb,policy jsonb)
    ON CONFLICT(scope_id,capacity_key) DO UPDATE SET routes=excluded.routes,policy=excluded.policy
        WHERE (prior.routes,prior.policy) IS DISTINCT FROM (excluded.routes,excluded.policy);
    DELETE FROM relay_hosted.local_account_rotation p WHERE p.scope_id=scope
        AND NOT EXISTS(SELECT FROM jsonb_to_recordset(roster) m(physical uuid) WHERE m.physical=p.capacity_key);
    IF EXISTS(SELECT FROM relay_hosted.local_account_sources a WHERE a.installation_id=iid AND a.capacity_key IS NULL) THEN
        UPDATE relay_hosted.local_account_sources a SET capacity_key=p.capacity_key
        FROM relay_hosted.local_account_rotation p CROSS JOIN LATERAL jsonb_each_text(p.routes) link
        WHERE p.scope_id=scope AND a.installation_id=iid AND a.capacity_key IS NULL
            AND (link.value::uuid,link.key)=(a.source_id,a.model);
        bound:=FOUND;
    END IF;
    SELECT coalesce(array_agg(a.source_id),'{}'),
           coalesce(array_agg(a.source_id) FILTER (WHERE p.ready ? a.source_id::text
               OR (p.busy ? a.source_id::text AND relay_hosted.text_capacity_busy(a.source_id))),'{}')
        INTO configured,ready
    FROM jsonb_to_recordset(roster) p(physical uuid,routes jsonb,ready jsonb,busy jsonb)
    JOIN relay_hosted.local_account_sources a ON a.installation_id=iid AND a.capacity_key=p.physical
        AND (p.routes->>a.model)::uuid=a.source_id;
    PERFORM relay_hosted.refresh_local_account_supply(origin,configured,ready);
    IF bound THEN PERFORM relay_hosted.check_text_route_capacity(scope); END IF;
END $$;
