-- Caller has already supplied synthetic provider generations. A checked
-- proposal can occupy capacity, but cannot authorize a purchase.
WITH observed AS (
    INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,
        uses_proxy,base_url,model,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,
        overhead_tokens,close_after_s,valid_until)
    SELECT gen_random_uuid(),qualification_scope_ref,connection_id,1,0,false,'https://fixture.example/v1',
        'fixture','Fixture',1000,100,1,0,65,now()+interval '1 hour'
    FROM relay_hosted.service_control CROSS JOIN unnest($1::uuid[]) connection_id RETURNING id,scope_id,model
)
INSERT INTO relay_hosted.text_model_rules(id,scope_id,model) SELECT * FROM observed
