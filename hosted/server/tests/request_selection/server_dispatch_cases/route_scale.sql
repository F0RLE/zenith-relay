-- Isolated projection load, not permission to bypass the public admission cap.
-- The control process has registered a generation for every (card, model).
CREATE TEMP TABLE fixture_routes AS
    WITH cards AS MATERIALIZED (SELECT gen_random_uuid() AS physical FROM generate_series(1,1000))
    SELECT physical,gen_random_uuid() AS source,gen_random_uuid() AS item,'scale-'||n AS model,
        i.id AS installation,c.qualification_scope_ref AS scope,
        'https://127.0.0.1:'||i.account_supply_port||'/v1' AS endpoint
    FROM cards CROSS JOIN generate_series(1,10) n
    CROSS JOIN relay_hosted.installations i JOIN relay_hosted.service_control c ON c.installation_id=i.id;
INSERT INTO relay_hosted.local_account_rotation(scope_id,capacity_key,routes,policy)
    SELECT scope,physical,jsonb_object_agg(model,source),
        '{"mode":"automatic","slots":1,"priority":0,"weight":1,"windows":{},"limits":{}}'
    FROM fixture_routes GROUP BY scope,physical;
INSERT INTO relay_hosted.local_account_sources(installation_id,source_id,model,endpoint,capacity_key)
    SELECT installation,source,model,endpoint,physical FROM fixture_routes;
INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,uses_proxy,
    base_url,model,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,
    close_after_s,valid_until,wire_api,local_source)
    SELECT item,scope,source,1,0,false,endpoint,model,'Synthetic',1048576,16384,1,4096,65,
        'infinity','responses',source FROM fixture_routes;
INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
    SELECT item,1,0,0,0 FROM fixture_routes;
INSERT INTO relay_hosted.text_model_rules(id,scope_id,model,admitted,purchase_revision)
    SELECT item,scope,model,true,1 FROM fixture_routes;
INSERT INTO relay_hosted.local_account_supply(item,installation_id,source_id,ready_until,initial_terms)
    SELECT item,installation,source,now()+interval '10 minutes','{}' FROM fixture_routes;
DROP TABLE fixture_routes;
