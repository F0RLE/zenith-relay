-- Prepare the repeated statements on each worker connection, not per row
-- or per retry. Membership, model access and account policy remain live.
CREATE OR REPLACE FUNCTION relay_hosted.text_pool_model_enabled(scope uuid, requested text)
    RETURNS boolean LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
BEGIN
    RETURN EXISTS(SELECT FROM relay_hosted.service_control s
        LEFT JOIN relay_hosted.text_pool_model_access a
            ON (a.installation_id,a.model)=(s.installation_id,requested)
        WHERE s.qualification_scope_ref=scope AND a.enabled IS DISTINCT FROM false
            AND (EXISTS(SELECT FROM relay_hosted.text_model_rules r
                    WHERE (r.scope_id,r.model)=(scope,requested) AND r.enabled AND r.admitted)
                OR EXISTS(SELECT FROM relay_hosted.text_offers o
                    JOIN relay_hosted.image_generation_offers i ON i.offer_id=o.id
                    WHERE (o.scope_id,o.model)=(scope,requested))));
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.automatic_account_only(r relay_hosted.text_requests,
    o relay_hosted.text_offers, stamp timestamptz) RETURNS boolean
    LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
BEGIN
    RETURN relay_hosted.admitted_account_only(r,o,stamp) OR (
        (r).websocket_features IS NULL AND (r).cache_policy=0
        AND (o).max_input_bytes<=1048576 AND (o).max_output_tokens<=16384
        AND ((o).tokens_per_byte,(o).overhead_tokens,(o).close_after_s)=(1,4096,65)
        AND EXISTS(SELECT FROM relay_hosted.text_inventory i WHERE i.id=(o).inventory_id AND i.wire_api='responses')
        AND NOT EXISTS(SELECT FROM relay_hosted.text_pool_rotation_changes p
            WHERE (p.operation_id,p.scope_id)=((r).rotation_operation_id,(o).scope_id) AND p.mode<>'automatic')
        AND EXISTS(SELECT FROM relay_hosted.local_account_rotation p
            WHERE p.scope_id=(o).scope_id AND p.routes ? (o).model
            AND NOT EXISTS(SELECT FROM relay_hosted.local_account_supply a
                JOIN relay_hosted.text_inventory i ON i.id=a.item AND i.scope_id=p.scope_id
                WHERE a.source_id=(p.routes->>(o).model)::uuid AND i.valid_until>stamp)));
END $$;

CREATE OR REPLACE FUNCTION relay_hosted.text_supply_members(r relay_hosted.text_requests, o relay_hosted.text_offers)
    RETURNS TABLE(item uuid,rate_revision bigint,rule_revision bigint)
    LANGUAGE plpgsql STABLE STRICT SET search_path TO 'pg_catalog'
AS $$
BEGIN
    RETURN QUERY
    SELECT m.item,m.rate,m.rule FROM relay_hosted.text_supply_sets s
    CROSS JOIN LATERAL unnest(s.items,s.rates,s.rules) m(item,rate,rule)
    WHERE (s.id,s.scope_id)=((r).supply_set_id,(o).scope_id) AND (r).offer_id=(o).id
    UNION ALL
    SELECT i,NULL::bigint,NULL::bigint FROM unnest(coalesce((r).supply_items,ARRAY[(o).inventory_id])) i
    WHERE (r).supply_set_id IS NULL AND (r).offer_id=(o).id;
END $$;

-- Optional fields are absent only for the corresponding route kinds.
-- Preserve explicit JSON nulls, including a missing account policy.
CREATE OR REPLACE FUNCTION relay_hosted.text_quote_item(
    binding relay_hosted.text_supply_binding, input_bytes integer, cost bigint,
    busy boolean, priority integer, has_grant boolean, included boolean,
    connector text, physical uuid, policy jsonb, occupied bigint)
    RETURNS jsonb LANGUAGE plpgsql STABLE SET search_path TO 'pg_catalog'
AS $$
DECLARE
    quote jsonb;
BEGIN
    quote := jsonb_build_object(
        'item',(binding).id,'source',(binding).source_id,'model',(binding).model,
        'endpoint',(binding).base_url,
        'source_grant',(binding).base_url LIKE 'https://%' AND has_grant,
        'included_grant',coalesce(included,false),'plan_connector',connector,
        'provider_revision',(binding).provider_revision,'proxy_revision',(binding).proxy_revision,
        'uses_proxy',(binding).uses_proxy,'direct_ipv4',host((binding).direct_ipv4),
        'input_bytes',input_bytes,'rate_revision',(binding).rate_revision,
        'cost',cost,'busy',busy,'priority',priority);
    IF (binding).base_url='https://api.anthropic.com/v1/messages' THEN
        quote := quote || jsonb_build_object('message_features',
            relay_hosted.native_message_features((binding).id,(binding).base_url));
    END IF;
    IF physical IS NOT NULL THEN
        quote := quote || jsonb_build_object('account',
            policy||jsonb_build_object('physical',physical,'occupied',occupied));
    END IF;
    RETURN quote;
END $$;
