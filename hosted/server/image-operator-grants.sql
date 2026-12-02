GRANT USAGE ON SCHEMA relay_hosted TO :"image_operator_role";
GRANT SELECT ON relay_hosted.closed_installation,relay_hosted._sqlx_migrations TO :"image_operator_role";
GRANT EXECUTE ON FUNCTION relay_hosted.image_check_step(text,jsonb,inet,text,integer,integer),
    relay_hosted.withdraw_image_generation(text,uuid),
    relay_hosted.record_image_purchase(text,uuid,bigint) TO :"image_operator_role";
