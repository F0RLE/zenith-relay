-- Reuse the worker's statement plans from the first quote and locked
-- claim. Never change the connection default or cache a decision.
ALTER FUNCTION relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea)
    SET plan_cache_mode TO force_generic_plan;
ALTER FUNCTION relay_hosted.claim_bound_text_candidate(
    text,uuid,uuid,uuid,uuid,uuid,text,bigint,bigint,bigint,bytea,integer,integer,uuid,bigint)
    SET plan_cache_mode TO force_generic_plan;

-- A single optional predicate (target IS NULL OR source_id=target)
-- hides the source index from a generic plan. Keep the two paths mutually
-- exclusive and push the source restriction into the same evidence view.
-- As in 0162, apply freshness and fences only after choosing the head.
CREATE OR REPLACE FUNCTION relay_hosted.text_compatible_supply(scope uuid, model_id text, inputs integer,
    outputs integer, multiplier integer, overhead integer, closure integer, fresh_only boolean, wire text,
    target_source uuid)
    RETURNS SETOF relay_hosted.text_supply_binding
    LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog' AS $$
BEGIN
    RETURN QUERY
    WITH compatible AS NOT MATERIALIZED (
        SELECT b.* FROM relay_hosted.text_route_evidence b
        WHERE b.admitted AND b.inventory_wire=wire
            AND (b.scope_id,b.model COLLATE "C",b.tokens_per_byte,b.overhead_tokens,b.close_after_s)
                =(scope,model_id,multiplier,overhead,closure)
            AND b.max_input_bytes>=inputs AND b.max_output_tokens>=outputs
    ), newest AS MATERIALIZED (
        SELECT DISTINCT ON (b.source_id) b.* FROM (
            SELECT * FROM compatible WHERE target_source IS NULL
            UNION ALL
            SELECT * FROM compatible WHERE target_source IS NOT NULL AND source_id=target_source
        ) b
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
