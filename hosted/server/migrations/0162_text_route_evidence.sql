-- Share the installation and collision checks between a standalone generation
-- lookup and a route which already has the matching account and inventory row.
CREATE VIEW relay_hosted.text_account_origins AS
    SELECT a.installation_id,a.source_id,a.model,a.endpoint,a.capacity_key,
        (a.installation_id,a.endpoint) IN (SELECT id,endpoint FROM relay_hosted.server_account_endpoints)
        AND NOT EXISTS(SELECT FROM relay_hosted.connection_secret_slots s WHERE s.connection_id=a.source_id)
        AND NOT EXISTS(SELECT FROM relay_hosted.static_source_provisions p WHERE p.source_id=a.source_id)
        AS server_source
    FROM relay_hosted.local_account_sources a;
REVOKE ALL ON relay_hosted.text_account_origins FROM PUBLIC;

CREATE OR REPLACE VIEW relay_hosted.text_live_generations AS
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
    FROM relay_hosted.text_account_origins a
    WHERE a.server_source AND EXISTS(SELECT FROM relay_hosted.local_account_supply s
        JOIN relay_hosted.text_inventory i ON (i.id,i.local_source)=(s.item,s.source_id)
        WHERE s.source_id=a.source_id AND i.base_url=a.endpoint AND i.model=a.model);

-- Keep the wire and the unshortened inventory lifetime from the observation,
-- not from the head. A listed route and its purchase binding have different
-- row types and expiry semantics, but need only one read of that observation.
CREATE VIEW relay_hosted.text_route_evidence AS
    SELECT h.scope_id,h.account,h.resource_id,h.model,h.wire_api,h.admitted,h.item,
        i.source_id,i.provider_revision,i.proxy_revision,i.inventory_epoch,r.revision AS rule_revision,
        r.purchase_revision,r.last_offer,a.ready_until,least(i.valid_until,q.expires_at) AS valid_until,
        c.installation_id,coalesce(v.paused,false) AS paused,q.expires_at AS scope_expires_at,
        i.uses_proxy,i.base_url,i.source_label,i.max_input_bytes,i.max_output_tokens,i.tokens_per_byte,
        i.overhead_tokens,i.close_after_s,i.checked_at,i.valid_until AS inventory_until,i.direct_ipv4,
        i.wire_api AS inventory_wire,a.item IS NULL OR a.configured AS configured,
        t.revision AS rate_revision,t.input_rate,t.cached_rate,t.output_rate
    FROM relay_hosted.text_route_heads h
    JOIN relay_hosted.text_inventory i ON (i.id,i.scope_id,i.model)=(h.item,h.scope_id,h.model)
    JOIN relay_hosted.text_model_rules r ON r.id=h.item AND r.admitted=h.admitted
    JOIN relay_hosted.service_control c ON c.qualification_scope_ref=h.scope_id AND c.mode='qualification'
    JOIN relay_hosted.configuration_revisions q ON q.id=h.scope_id
    LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(c.installation_id,i.source_id)
    LEFT JOIN relay_hosted.local_account_supply a ON a.item=h.item
    LEFT JOIN relay_hosted.text_account_origins s ON (s.installation_id,s.source_id)=(a.installation_id,a.source_id)
    LEFT JOIN relay_hosted.local_account_rotation p ON h.account AND (p.scope_id,p.capacity_key)=(h.scope_id,h.resource_id)
    LEFT JOIN relay_hosted.text_purchase_rates t ON (t.item,t.revision)=(h.item,r.purchase_revision)
    WHERE i.inventory_epoch=coalesce(v.inventory_epoch,0)
        AND (NOT h.account OR (a.configured AND s.source_id=i.source_id AND s.model=h.model
            AND s.endpoint=i.base_url AND coalesce(s.capacity_key,s.source_id)=h.resource_id
            AND (s.capacity_key IS NULL OR (i.local_source IS NULL AND p.capacity_key IS NULL)
                 OR (p.routes->>h.model)::uuid=i.source_id)))
        -- For this HTTPS account, a.item=i.id, a.source_id=i.local_source
        -- and the model and endpoint above already witness the EXISTS in
        -- text_live_generations. Never infer that for a vault-backed route.
        AND CASE WHEN h.account AND i.local_source=a.source_id AND s.endpoint LIKE 'https://%'
                    AND s.installation_id=c.installation_id
            THEN s.server_source AND (i.provider_revision,i.proxy_revision,i.uses_proxy)=(1,0,false)
            ELSE (SELECT true FROM relay_hosted.text_live_generations g WHERE
                (g.installation_id,g.source_id,g.provider_revision,g.proxy_revision,g.uses_proxy)=
                (c.installation_id,i.source_id,i.provider_revision,i.proxy_revision,i.uses_proxy) LIMIT 1)
        END;
REVOKE ALL ON relay_hosted.text_route_evidence FROM PUBLIC;

CREATE OR REPLACE VIEW relay_hosted.bound_text_routes AS
    SELECT scope_id,account,resource_id,model,wire_api,admitted,item,source_id,provider_revision,
        proxy_revision,inventory_epoch,rule_revision,purchase_revision,last_offer,ready_until,
        valid_until,installation_id,paused,scope_expires_at
    FROM relay_hosted.text_route_evidence;

CREATE OR REPLACE VIEW relay_hosted.text_supply_binding AS
    SELECT item AS id,scope_id,source_id,provider_revision,proxy_revision,uses_proxy,base_url,
        model COLLATE "C" AS model,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,
        overhead_tokens,close_after_s,checked_at,inventory_until AS valid_until,direct_ipv4,
        scope_expires_at,rate_revision,input_rate,cached_rate,output_rate
    FROM relay_hosted.text_route_evidence WHERE admitted;

-- As before, select the newest compatible envelope *before* checking
-- freshness and fences. A blocked head must never reveal an older route.
CREATE OR REPLACE FUNCTION relay_hosted.text_compatible_supply(scope uuid, model_id text, inputs integer,
    outputs integer, multiplier integer, overhead integer, closure integer, fresh_only boolean, wire text,
    target_source uuid)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog' AS $$
BEGIN
    RETURN QUERY
    WITH newest AS MATERIALIZED (
        SELECT DISTINCT ON (b.source_id) b.*
        FROM relay_hosted.text_route_evidence b
        WHERE b.admitted AND b.inventory_wire=wire
            AND (b.scope_id,b.model COLLATE "C",b.tokens_per_byte,b.overhead_tokens,b.close_after_s)
                =(scope,model_id,multiplier,overhead,closure)
            AND b.max_input_bytes>=inputs AND b.max_output_tokens>=outputs
            AND (target_source IS NULL OR b.source_id=target_source)
        ORDER BY b.source_id,b.checked_at DESC,b.item
    )
    SELECT n.item,n.scope_id,n.source_id,n.provider_revision,n.proxy_revision,n.uses_proxy,n.base_url,
        n.model COLLATE "C",n.source_label,n.max_input_bytes,n.max_output_tokens,n.tokens_per_byte,
        n.overhead_tokens,n.close_after_s,n.checked_at,n.inventory_until,n.direct_ipv4,
        n.scope_expires_at,n.rate_revision,n.input_rate,n.cached_rate,n.output_rate
    FROM newest n
    WHERE NOT fresh_only OR (n.valid_until>statement_timestamp() AND NOT n.paused
        AND n.configured AND (n.ready_until IS NULL OR n.ready_until>statement_timestamp())
        AND NOT EXISTS(SELECT FROM relay_hosted.text_generation_blocks f WHERE f.item=n.item)
        AND NOT EXISTS(SELECT FROM relay_hosted.source_model_blocks b
            WHERE (b.installation_id,b.source_id,b.model)=(n.installation_id,n.source_id,n.model COLLATE "C")));
END $$;
