-- The identity of a pool link is (scope, kind, physical resource, model,
-- wire). An observation is not a link. Keep separate heads for a checked
-- proposal and an admitted route: a recheck is not permission to serve.
-- Distinct input/output envelopes can still qualify different offers.
CREATE TABLE relay_hosted.text_route_heads (
    scope_id uuid NOT NULL,
    account boolean NOT NULL,
    resource_id uuid NOT NULL,
    model text NOT NULL,
    wire_api text NOT NULL,
    admitted boolean NOT NULL,
    limits integer[] NOT NULL CHECK (cardinality(limits)=5),
    item uuid NOT NULL UNIQUE,
    checked_at timestamptz NOT NULL,
    PRIMARY KEY(scope_id,account,resource_id,model,wire_api,admitted,limits),
    FOREIGN KEY(item,scope_id,model) REFERENCES relay_hosted.text_inventory(id,scope_id,model)
);
CREATE INDEX text_route_model ON relay_hosted.text_route_heads(scope_id,model,wire_api) WHERE admitted;
CREATE INDEX text_account_items ON relay_hosted.local_account_supply(source_id,item);
CREATE INDEX text_account_configured ON relay_hosted.local_account_supply(installation_id,source_id) WHERE configured;
CREATE INDEX text_offers_item ON relay_hosted.text_offers(inventory_id);

-- Use the same predicates for a single check and for set-based projection.
-- Re-running a security-definer function per (account, model) dominates a
-- full inventory read. Compute the configured loopback endpoint per install.
CREATE VIEW relay_hosted.server_account_endpoints AS
    SELECT h.id,h.public_origin,'https://127.0.0.1:'||h.account_supply_port||'/v1' AS endpoint
    FROM relay_hosted.installations h JOIN relay_hosted.service_control c ON c.installation_id=h.id
    WHERE c.runtime_enabled AND h.account_supply_port IS NOT NULL
        AND h.public_origin COLLATE "C" ~ '^https://[a-z0-9-]+(\.[a-z0-9-]+)+(:[0-9]+)?$'
        AND h.public_origin !~ '(\.localhost|[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+)(:[0-9]+)?$';

CREATE OR REPLACE FUNCTION relay_hosted.server_account_enabled(origin text, endpoint text)
    RETURNS boolean LANGUAGE sql STABLE SECURITY DEFINER SET search_path TO 'pg_catalog' AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.server_account_endpoints h
        WHERE h.public_origin=$1 AND ($2 IS NULL OR h.endpoint=$2))
$$;

CREATE VIEW relay_hosted.text_live_generations AS
    SELECT s.installation_id,s.connection_id AS source_id,s.revision AS provider_revision,
        coalesce(p.revision,0) AS proxy_revision,p.generation IS NOT NULL AS uses_proxy
    FROM relay_hosted.connection_secret_slots s
    LEFT JOIN relay_hosted.connection_secret_slots p
        ON (p.installation_id,p.connection_id,p.purpose)=(s.installation_id,s.connection_id,'proxy')
    WHERE s.purpose='provider' AND s.generation IS NOT NULL
        AND NOT EXISTS(SELECT FROM relay_hosted.local_account_sources a
            WHERE (a.installation_id,a.source_id)=(s.installation_id,s.connection_id) AND a.endpoint LIKE 'https://%')
        AND NOT EXISTS(SELECT FROM relay_hosted.static_source_provisions r
            WHERE (r.installation_id,r.source_id)=(s.installation_id,s.connection_id)
              AND r.proxied<>(p.generation IS NOT NULL))
    UNION ALL
    SELECT a.installation_id,a.source_id,1::bigint,0::bigint,false
    FROM relay_hosted.local_account_sources a
    JOIN relay_hosted.server_account_endpoints h ON (h.id,h.endpoint)=(a.installation_id,a.endpoint)
    WHERE NOT EXISTS(SELECT FROM relay_hosted.connection_secret_slots s WHERE s.connection_id=a.source_id)
        AND NOT EXISTS(SELECT FROM relay_hosted.static_source_provisions p WHERE p.source_id=a.source_id)
        AND EXISTS(SELECT FROM relay_hosted.local_account_supply s
            JOIN relay_hosted.text_inventory i ON (i.id,i.local_source)=(s.item,s.source_id)
            WHERE s.source_id=a.source_id AND i.base_url=a.endpoint AND i.model=a.model);

CREATE OR REPLACE FUNCTION relay_hosted.text_source_matches(
    iid uuid, source uuid, provider_rev bigint, proxy_rev bigint, proxied boolean) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.text_live_generations g
        WHERE (g.installation_id,g.source_id,g.provider_revision,g.proxy_revision,g.uses_proxy)=($1,$2,$3,$4,$5))
$$;

CREATE VIEW relay_hosted.text_revoked_items AS
    SELECT f.item FROM relay_hosted.text_route_fences f
    UNION ALL
    SELECT o.inventory_id FROM relay_hosted.text_fences f JOIN relay_hosted.text_offers o ON o.id=f.offer_id;
CREATE VIEW relay_hosted.text_generation_blocks AS
    SELECT item FROM relay_hosted.text_revoked_items
    UNION ALL
    SELECT i.id FROM relay_hosted.text_inventory i
    JOIN relay_hosted.service_control s ON s.qualification_scope_ref=i.scope_id
    JOIN relay_hosted.web_source_intakes w ON (w.installation_id,w.source_id)=(s.installation_id,i.source_id)
        AND w.committed_at IS NOT NULL AND w.edit_target IS NULL
    LEFT JOIN relay_hosted.reference_publishers p ON (p.installation_id,p.model)=(s.installation_id,lower(i.model COLLATE "C"))
    WHERE (w.group_overrides->>coalesce(p.publisher,'other'))<>i.wire_api;

CREATE OR REPLACE FUNCTION relay_hosted.text_inventory_revoked(item uuid) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.text_revoked_items f WHERE f.item=$1)
$$;
CREATE OR REPLACE FUNCTION relay_hosted.text_generation_fenced(item uuid) RETURNS boolean
    LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog' AS $$
    SELECT EXISTS(SELECT FROM relay_hosted.text_generation_blocks f WHERE f.item=$1)
$$;

-- A pre-roster, single-account installation has no physical key yet. Use
-- its immutable source until the first roster binds it to the card.
CREATE VIEW relay_hosted.text_route_observations AS
    SELECT i.scope_id,a.item IS NOT NULL AS account,coalesce(s.capacity_key,i.source_id) AS resource_id,
        i.model,i.wire_api,r.admitted,
        ARRAY[i.max_input_bytes,i.max_output_tokens,i.tokens_per_byte,i.overhead_tokens,i.close_after_s] AS limits,
        i.id AS item,i.checked_at
    FROM relay_hosted.text_inventory i
    JOIN relay_hosted.text_model_rules r ON r.id=i.id
    LEFT JOIN relay_hosted.local_account_supply a ON a.item=i.id
    LEFT JOIN relay_hosted.local_account_sources s ON (s.installation_id,s.source_id)=(a.installation_id,a.source_id)
    LEFT JOIN relay_hosted.local_account_rotation p ON (p.scope_id,p.capacity_key)=(i.scope_id,s.capacity_key)
    WHERE (a.item IS NULL AND i.local_source IS NULL) OR
        (a.configured AND s.source_id=i.source_id AND s.model=i.model AND s.endpoint=i.base_url
            AND (s.capacity_key IS NULL OR (i.local_source IS NULL AND p.capacity_key IS NULL)
                OR (p.routes->>i.model)::uuid=i.source_id));

-- Do not prefilter expired or fenced observations before choosing a head.
-- Otherwise removal of the latest check could resurrect an earlier one.
INSERT INTO relay_hosted.text_route_heads
    SELECT DISTINCT ON (scope_id,account,resource_id,model,wire_api,admitted,limits) *
    FROM relay_hosted.text_route_observations
    ORDER BY scope_id,account,resource_id,model,wire_api,admitted,limits,checked_at DESC,item;

CREATE FUNCTION relay_hosted.project_text_route(target uuid) RETURNS void
    LANGUAGE plpgsql STRICT SET search_path TO 'pg_catalog' AS $$
BEGIN
    -- A change of kind, physical card, admission or membership must not
    -- retain the old projection. Never update the immutable observation.
    DELETE FROM relay_hosted.text_route_heads WHERE item=target;
    INSERT INTO relay_hosted.text_route_heads AS prior
        SELECT * FROM relay_hosted.text_route_observations o WHERE o.item=target
    ON CONFLICT(scope_id,account,resource_id,model,wire_api,admitted,limits)
        DO UPDATE SET item=excluded.item,checked_at=excluded.checked_at
        WHERE excluded.checked_at>prior.checked_at
            OR (excluded.checked_at=prior.checked_at AND excluded.item<prior.item)
            OR (excluded.account AND NOT EXISTS (
                SELECT FROM relay_hosted.text_route_observations o WHERE o.item=prior.item));
END $$;

CREATE FUNCTION relay_hosted.project_changed_text_route() RETURNS trigger
    LANGUAGE plpgsql SET search_path TO 'pg_catalog' AS $$
DECLARE target uuid;
BEGIN
    IF TG_TABLE_NAME='local_account_sources' THEN
        FOR target IN SELECT a.item FROM relay_hosted.local_account_supply a
            WHERE a.source_id=NEW.source_id AND a.configured ORDER BY a.item
        LOOP
            PERFORM relay_hosted.project_text_route(target);
        END LOOP;
    ELSIF TG_TABLE_NAME='local_account_supply' THEN
        PERFORM relay_hosted.project_text_route(NEW.item);
    ELSE
        PERFORM relay_hosted.project_text_route(NEW.id);
    END IF;
    RETURN NULL;
END $$;

CREATE TRIGGER project_rule AFTER INSERT OR UPDATE OF admitted ON relay_hosted.text_model_rules
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.project_changed_text_route();
CREATE TRIGGER project_account AFTER INSERT ON relay_hosted.local_account_supply
    FOR EACH ROW EXECUTE FUNCTION relay_hosted.project_changed_text_route();
CREATE TRIGGER project_membership AFTER UPDATE OF configured ON relay_hosted.local_account_supply
    FOR EACH ROW WHEN (OLD.configured IS DISTINCT FROM NEW.configured)
    EXECUTE FUNCTION relay_hosted.project_changed_text_route();
CREATE TRIGGER project_physical AFTER UPDATE OF capacity_key ON relay_hosted.local_account_sources
    FOR EACH ROW WHEN (OLD.capacity_key IS DISTINCT FROM NEW.capacity_key)
    EXECUTE FUNCTION relay_hosted.project_changed_text_route();

-- An index entry never authorizes a send. Current generation, scope and
-- permanent fences govern membership; pauses and short leases govern readiness.
CREATE VIEW relay_hosted.bound_text_routes AS
    SELECT h.scope_id,h.account,h.resource_id,h.model,h.wire_api,h.admitted,h.item,
        i.source_id,i.provider_revision,i.proxy_revision,i.inventory_epoch,r.revision AS rule_revision,
        r.purchase_revision,r.last_offer,a.ready_until,least(i.valid_until,q.expires_at) AS valid_until,
        c.installation_id,coalesce(v.paused,false) AS paused,q.expires_at AS scope_expires_at
    FROM relay_hosted.text_route_heads h
    JOIN relay_hosted.text_inventory i ON i.id=h.item
    JOIN relay_hosted.text_model_rules r ON r.id=h.item AND r.admitted=h.admitted
    JOIN relay_hosted.service_control c ON c.qualification_scope_ref=h.scope_id AND c.mode='qualification'
    JOIN relay_hosted.configuration_revisions q ON q.id=h.scope_id
    -- Probe only the chosen model's sources. A flattened UNION may start
    -- with every generation on the installation, including unrelated models.
    JOIN LATERAL (SELECT FROM relay_hosted.text_live_generations g WHERE
        (g.installation_id,g.source_id,g.provider_revision,g.proxy_revision,g.uses_proxy)=
        (c.installation_id,i.source_id,i.provider_revision,i.proxy_revision,i.uses_proxy) LIMIT 1) live ON true
    LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(c.installation_id,i.source_id)
    LEFT JOIN relay_hosted.local_account_supply a ON a.item=h.item
    LEFT JOIN relay_hosted.local_account_rotation p ON h.account AND (p.scope_id,p.capacity_key)=(h.scope_id,h.resource_id)
    WHERE i.inventory_epoch=coalesce(v.inventory_epoch,0)
        AND (NOT h.account OR (a.configured AND (h.resource_id=i.source_id
            OR (i.local_source IS NULL AND p.capacity_key IS NULL) OR (p.routes->>h.model)::uuid=i.source_id)));

CREATE VIEW relay_hosted.current_text_routes AS
    SELECT h.* FROM relay_hosted.bound_text_routes h
    WHERE h.valid_until>statement_timestamp()
        AND NOT EXISTS(SELECT FROM relay_hosted.text_generation_blocks f WHERE f.item=h.item);

-- Historical readback is deliberately off the dispatch path. The actual
-- purchase attempt, not the initial listing, holds the physical permit.
CREATE VIEW relay_hosted.text_route_lifecycle AS
    SELECT i.id AS item,i.scope_id,i.source_id,i.model,i.wire_api,
        coalesce(s.capacity_key,i.source_id) AS resource_id,
        CASE WHEN h.admitted THEN 'active'
             WHEN EXISTS (SELECT FROM relay_hosted.text_requests r
                JOIN relay_hosted.text_offers o ON o.id=r.offer_id
                LEFT JOIN relay_hosted.text_purchase_attempts a ON a.attempt_id=r.attempt_id
                WHERE r.closed_at IS NULL AND r.execution IN ('dispatched','uncertain')
                    AND coalesce(a.item,o.inventory_id)=i.id) THEN 'draining'
             WHEN h.item IS NOT NULL THEN 'checked' ELSE 'retired' END AS state
    FROM relay_hosted.text_inventory i
    LEFT JOIN relay_hosted.local_account_supply a ON a.item=i.id
    LEFT JOIN relay_hosted.local_account_sources s ON s.source_id=a.source_id
    LEFT JOIN relay_hosted.current_text_routes h ON h.item=i.id;

REVOKE ALL ON relay_hosted.text_route_heads,relay_hosted.text_route_observations,
    relay_hosted.server_account_endpoints,relay_hosted.text_live_generations,
    relay_hosted.text_revoked_items,relay_hosted.text_generation_blocks,
    relay_hosted.bound_text_routes,relay_hosted.current_text_routes,relay_hosted.text_route_lifecycle FROM PUBLIC;
REVOKE ALL ON FUNCTION relay_hosted.project_text_route(uuid),
    relay_hosted.project_changed_text_route() FROM PUBLIC;
