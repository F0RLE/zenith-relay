-- Expose scope and model from the indexed head. Reading them from the last
-- inventory join prevents predicate pushdown into the generation checks.
-- The inventory model uses bytewise collation. Match it on this index too.
CREATE INDEX text_admitted_model ON relay_hosted.text_route_heads(scope_id,model COLLATE "C",wire_api)
    WHERE admitted;

CREATE OR REPLACE VIEW relay_hosted.bound_text_routes AS
    SELECT h.scope_id,h.account,h.resource_id,h.model,h.wire_api,h.admitted,h.item,
        i.source_id,i.provider_revision,i.proxy_revision,i.inventory_epoch,r.revision AS rule_revision,
        r.purchase_revision,r.last_offer,a.ready_until,least(i.valid_until,q.expires_at) AS valid_until,
        c.installation_id,coalesce(v.paused,false) AS paused,q.expires_at AS scope_expires_at
    FROM relay_hosted.text_route_heads h
    JOIN relay_hosted.text_inventory i ON (i.id,i.scope_id,i.model)=(h.item,h.scope_id,h.model)
    JOIN relay_hosted.text_model_rules r ON r.id=h.item AND r.admitted=h.admitted
    JOIN relay_hosted.service_control c ON c.qualification_scope_ref=h.scope_id AND c.mode='qualification'
    JOIN relay_hosted.configuration_revisions q ON q.id=h.scope_id
    JOIN LATERAL (SELECT FROM relay_hosted.text_live_generations g WHERE
        (g.installation_id,g.source_id,g.provider_revision,g.proxy_revision,g.uses_proxy)=
        (c.installation_id,i.source_id,i.provider_revision,i.proxy_revision,i.uses_proxy) LIMIT 1) live ON true
    LEFT JOIN relay_hosted.source_serving v ON (v.installation_id,v.source_id)=(c.installation_id,i.source_id)
    LEFT JOIN relay_hosted.local_account_supply a ON a.item=h.item
    LEFT JOIN relay_hosted.local_account_sources s ON (s.installation_id,s.source_id)=(a.installation_id,a.source_id)
    LEFT JOIN relay_hosted.local_account_rotation p ON h.account AND (p.scope_id,p.capacity_key)=(h.scope_id,h.resource_id)
    WHERE i.inventory_epoch=coalesce(v.inventory_epoch,0)
        AND (NOT h.account OR (a.configured AND s.source_id=i.source_id AND s.model=h.model
            AND s.endpoint=i.base_url AND coalesce(s.capacity_key,s.source_id)=h.resource_id
            AND (s.capacity_key IS NULL OR (i.local_source IS NULL AND p.capacity_key IS NULL)
                 OR (p.routes->>h.model)::uuid=i.source_id)));

CREATE OR REPLACE VIEW relay_hosted.text_supply_binding AS
    SELECT h.item AS id,h.scope_id,h.source_id,h.provider_revision,h.proxy_revision,i.uses_proxy,i.base_url,
        h.model COLLATE "C" AS model,i.source_label,i.max_input_bytes,i.max_output_tokens,i.tokens_per_byte,i.overhead_tokens,
        i.close_after_s,i.checked_at,i.valid_until,i.direct_ipv4,h.scope_expires_at,
        p.revision AS rate_revision,p.input_rate,p.cached_rate,p.output_rate
    FROM relay_hosted.bound_text_routes h
    JOIN relay_hosted.text_inventory i ON (i.id,i.scope_id,i.model)=(h.item,h.scope_id,h.model)
    LEFT JOIN relay_hosted.text_purchase_rates p ON (p.item,p.revision)=(h.item,h.purchase_revision)
    WHERE h.admitted;
