-- The eight inner joins start at a unique customer key. Keep that order
-- instead of planning permutations for each of the first checks on every
-- connection. This setting is local to the function; every check still runs.
ALTER FUNCTION relay_hosted.qualified_key_workspace(text,uuid,bytea)
    SET join_collapse_limit TO 1;

-- Use the same generation-block relation as the live route projection.
-- Expose the anti-join to the planner, not a separate query per inventory row.
CREATE OR REPLACE FUNCTION relay_hosted.admitted_account_only(
    r relay_hosted.text_requests, o relay_hosted.text_offers, stamp timestamptz)
    RETURNS boolean LANGUAGE sql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
    SELECT (r).websocket_features IS NULL AND (r).cache_policy=0
        AND NOT EXISTS(SELECT FROM relay_hosted.text_pool_rotation_changes p
            WHERE (p.operation_id,p.scope_id)=((r).rotation_operation_id,(o).scope_id) AND p.mode<>'automatic')
        AND EXISTS(
            SELECT FROM relay_hosted.text_inventory i
            JOIN relay_hosted.text_inventory anchor ON anchor.id=(o).inventory_id AND anchor.wire_api=i.wire_api
            JOIN relay_hosted.text_model_rules m ON m.id=i.id AND m.admitted
            CROSS JOIN LATERAL (
                SELECT a.installation_id FROM relay_hosted.local_account_supply a
                WHERE a.item=i.id AND a.source_id=i.source_id AND a.configured
                UNION ALL
                SELECT g.installation_id FROM relay_hosted.service_control c
                JOIN relay_hosted.source_grant_capacity g ON g.installation_id=c.installation_id
                WHERE c.qualification_scope_ref=i.scope_id AND g.connection_id=i.source_id AND g.included
            ) member
            LEFT JOIN relay_hosted.source_serving v
                ON (v.installation_id,v.source_id)=(member.installation_id,i.source_id)
            WHERE i.scope_id=(o).scope_id AND i.model=(o).model
                AND (i.tokens_per_byte,i.overhead_tokens,i.close_after_s)
                    =((o).tokens_per_byte,(o).overhead_tokens,(o).close_after_s)
                AND i.max_input_bytes>=(o).max_input_bytes AND i.max_output_tokens>=(o).max_output_tokens
                AND i.valid_until>$3 AND i.inventory_epoch=coalesce(v.inventory_epoch,0)
                AND NOT coalesce(v.paused,false)
                AND NOT EXISTS(SELECT FROM relay_hosted.text_generation_blocks f WHERE f.item=i.id)
                AND NOT EXISTS(SELECT FROM relay_hosted.source_model_blocks b
                    WHERE (b.installation_id,b.source_id,b.model)=(member.installation_id,i.source_id,i.model)))
$$;

-- The HTTP transport check already computed the flat bound. Reuse it
-- only after matching the exact purchase revision and all three rates.
-- Context bands and WebSocket evidence still use their own calculations.
CREATE OR REPLACE FUNCTION relay_hosted.text_transport_purchase_bound(p relay_hosted.text_supply_binding, space uuid,
    streaming boolean, sized integer, output_cap integer, policy smallint, features smallint, stamp timestamptz)
    RETURNS bigint LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog' AS $$
DECLARE http_cost bigint;
BEGIN
    IF features IS NULL THEN
        http_cost:=relay_hosted.text_cache_purchase_bound(p,space,streaming,sized,output_cap,policy,stamp);
        IF http_cost IS NULL THEN RETURN NULL; END IF;
    END IF;
    RETURN (
        SELECT CASE
            WHEN r.context_bands='[]' AND http_cost IS NOT NULL
                AND (r.input_rate,r.cached_rate,r.output_rate)=(p.input_rate,p.cached_rate,p.output_rate)
                THEN http_cost
            WHEN r.context_bands='[]' THEN relay_hosted.text_cost_bound($4,$5,
                greatest(r.input_rate,CASE WHEN $6&1<>0 THEN c.short_rate END,CASE WHEN $6&2<>0 THEN c.long_rate END),
                r.cached_rate,r.output_rate)
            ELSE relay_hosted.text_terms_bound(relay_hosted.text_purchase_terms(r),$4,$5,$6) END
        FROM relay_hosted.text_purchase_rates r
        LEFT JOIN relay_hosted.text_cache_purchase_rates c USING(item,revision)
        WHERE (r.item,r.revision)=((p).id,(p).rate_revision) AND
            CASE WHEN $7 IS NULL THEN true
            ELSE EXISTS(SELECT FROM relay_hosted.fresh_text_websocket_check(($1).id,($1).rate_revision,$2,$8) e
                WHERE (e.features & $7)=$7
                    AND CASE WHEN $6=4 THEN e.explicit_without_breakpoints ELSE (e.lifetimes & $6)=$6 END
                    AND relay_hosted.text_cache_rates_cover($6,c.short_rate,c.long_rate))
            END
    );
END $$;
