WITH issuer AS (
    INSERT INTO relay_hosted.identity_providers
    VALUES (gen_random_uuid(),'https://identity.example','fixture',decode(repeat('11',32),'hex'))
    RETURNING id
), scope AS (
    INSERT INTO relay_hosted.configuration_revisions
    SELECT gen_random_uuid(),2,1,'qualification','verify_customer_access',h.owner_user_id,issuer.id,
        ARRAY[gen_random_uuid()],now(),now()+interval '1 hour' FROM relay_hosted.installations h,issuer
    RETURNING id
)
UPDATE relay_hosted.service_control SET mode='qualification',revision=2,qualification_scope_ref=(SELECT id FROM scope);

WITH items AS (
    INSERT INTO relay_hosted.text_inventory(id,scope_id,source_id,provider_revision,proxy_revision,uses_proxy,
        base_url,model,source_label,max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,close_after_s,valid_until)
    SELECT ('10000000-0000-4000-8000-'||lpad(n::text,12,'0'))::uuid,s.qualification_scope_ref,
        gen_random_uuid(),1,0,false,'https://provider.example/v1',m.model,'Fixture source',1000,100,1,0,65,
        now()+interval '30 minutes'
    FROM relay_hosted.service_control s CROSS JOIN unnest(ARRAY[
        'fixture-alpha','fixture-beta','fixture-expired','fixture-missing','fixture-no-cache','fixture-outside','fixture-other'
    ]) WITH ORDINALITY m(model,n)
    RETURNING id,scope_id,model
), purchase AS (
    INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
    SELECT id,1,CASE WHEN model='fixture-outside' THEN .1 ELSE .2 END,.01,.25
    FROM items WHERE model IN ('fixture-alpha','fixture-beta','fixture-outside','fixture-other')
    RETURNING item,revision
)
INSERT INTO relay_hosted.text_model_rules(id,scope_id,model,admitted,purchase_revision)
SELECT id,scope_id,model,model<>'fixture-outside',purchase.revision FROM items LEFT JOIN purchase ON id=item;

INSERT INTO relay_hosted.reference_publishers(installation_id,model,publisher)
SELECT s.installation_id,i.model,CASE WHEN i.model='fixture-other' THEN 'anthropic' ELSE 'openai' END
FROM relay_hosted.service_control s JOIN relay_hosted.text_inventory i ON i.scope_id=s.qualification_scope_ref;

INSERT INTO relay_hosted.text_offers(id,inventory_id,scope_id,source_id,provider_revision,base_url,model,revision,
    max_input_bytes,max_output_tokens,tokens_per_byte,overhead_tokens,input_rate,cached_rate,output_rate,close_after_s)
SELECT gen_random_uuid(),id,scope_id,source_id,provider_revision,base_url,model,1,max_input_bytes,max_output_tokens,
    tokens_per_byte,overhead_tokens,3,.4,5,close_after_s
FROM relay_hosted.text_inventory WHERE model IN ('fixture-alpha','fixture-beta','fixture-other');

INSERT INTO relay_hosted.text_cache_sale_rates(offer_id,short_rate,long_rate,default_responses_write)
SELECT id,.53,.72,true FROM relay_hosted.text_offers WHERE model='fixture-beta';

UPDATE relay_hosted.text_model_rules r SET enabled=true,last_offer=o.id,first_live_revision=1
FROM relay_hosted.text_offers o WHERE r.id=o.inventory_id;

INSERT INTO relay_hosted.text_publication_revisions(installation_id,model,revision,terms_offer_id,enabled,recorded_at)
SELECT s.installation_id,o.model,1,o.id,true,now() FROM relay_hosted.text_offers o
JOIN relay_hosted.service_control s ON s.qualification_scope_ref=o.scope_id;
