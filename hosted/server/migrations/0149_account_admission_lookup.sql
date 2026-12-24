-- Only an admitted account can prevent automatic API fallback. Look up
-- membership for this inventory item instead of joining the entire union
-- of configured accounts and included grants back to each matching model.
-- A missing readiness lease, busy slot or exhausted quota is not removal.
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
                AND NOT coalesce(v.paused,false) AND NOT relay_hosted.text_generation_fenced(i.id)
                AND NOT EXISTS(SELECT FROM relay_hosted.source_model_blocks b
                    WHERE (b.installation_id,b.source_id,b.model)=(member.installation_id,i.source_id,i.model)))
$$;
