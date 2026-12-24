-- With a fresh inventory, PostgreSQL can estimate one row for a whole
-- model and use the display indexes even inside a correlated lookup.
-- Keep model and envelope predicates above the item lookup on that path.
-- A full quote must still be able to push them into the evidence view.
CREATE OR REPLACE FUNCTION relay_hosted.text_compatible_supply(scope uuid, model_id text, inputs integer,
    outputs integer, multiplier integer, overhead integer, closure integer, fresh_only boolean, wire text,
    target_source uuid)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog' AS $$
BEGIN
    RETURN QUERY
    WITH newest AS MATERIALIZED (
        SELECT DISTINCT ON (b.source_id) b.* FROM (
            SELECT * FROM relay_hosted.text_route_evidence WHERE target_source IS NULL
            UNION ALL
            SELECT e.* FROM (
                SELECT id,scope_id,model,wire_api FROM relay_hosted.text_inventory
                WHERE source_id=target_source OFFSET 0
            ) i
            CROSS JOIN LATERAL (
                SELECT * FROM relay_hosted.text_route_evidence WHERE item=i.id OFFSET 0
            ) e
            WHERE target_source IS NOT NULL AND i.scope_id=scope
                AND i.model COLLATE "C"=model_id AND i.wire_api=wire
        ) b
        WHERE b.admitted AND b.inventory_wire=wire
            AND (b.scope_id,b.model COLLATE "C",b.tokens_per_byte,b.overhead_tokens,b.close_after_s)
                =(scope,model_id,multiplier,overhead,closure)
            AND b.max_input_bytes>=inputs AND b.max_output_tokens>=outputs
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
