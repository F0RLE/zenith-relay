-- The inventory carries the source predicate on a targeted claim. Attach
-- the optional account to that row, not to the equivalent head key: joining
-- the head to the entire roster first costs one lookup per model member.
CREATE OR REPLACE VIEW relay_hosted.text_route_evidence AS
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
    LEFT JOIN relay_hosted.local_account_supply a ON a.item=i.id
    LEFT JOIN relay_hosted.text_account_origins s ON (s.installation_id,s.source_id)=(a.installation_id,a.source_id)
    LEFT JOIN relay_hosted.local_account_rotation p ON h.account AND (p.scope_id,p.capacity_key)=(h.scope_id,h.resource_id)
    LEFT JOIN relay_hosted.text_purchase_rates t ON (t.item,t.revision)=(h.item,r.purchase_revision)
    WHERE i.inventory_epoch=coalesce(v.inventory_epoch,0)
        AND (NOT h.account OR (a.configured AND s.source_id=i.source_id AND s.model=h.model
            AND s.endpoint=i.base_url AND coalesce(s.capacity_key,s.source_id)=h.resource_id
            AND (s.capacity_key IS NULL OR (i.local_source IS NULL AND p.capacity_key IS NULL)
                 OR (p.routes->>h.model)::uuid=i.source_id)))
        AND CASE WHEN h.account AND i.local_source=a.source_id AND s.endpoint LIKE 'https://%'
                    AND s.installation_id=c.installation_id
            THEN s.server_source AND (i.provider_revision,i.proxy_revision,i.uses_proxy)=(1,0,false)
            ELSE (SELECT true FROM relay_hosted.text_live_generations g WHERE
                (g.installation_id,g.source_id,g.provider_revision,g.proxy_revision,g.uses_proxy)=
                (c.installation_id,i.source_id,i.provider_revision,i.proxy_revision,i.uses_proxy) LIMIT 1)
        END;
