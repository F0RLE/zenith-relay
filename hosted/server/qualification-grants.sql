GRANT USAGE ON SCHEMA relay_hosted TO :"qualification_role";
GRANT SELECT ON relay_hosted.closed_installation,relay_hosted._sqlx_migrations TO :"qualification_role";
GRANT EXECUTE ON FUNCTION relay_hosted.text_check_scope(text),relay_hosted.text_check_step(text,uuid,uuid,uuid,bigint,bigint,boolean,jsonb,text),
    relay_hosted.begin_proxy_io(text,uuid,uuid,uuid,bytea,inet,integer,integer),
    relay_hosted.finish_proxy_io(uuid),
    relay_hosted.text_stream_check(text,uuid,uuid,uuid,text),
    relay_hosted.record_text_check(text,uuid,uuid,uuid,bigint,bigint,boolean,text,text,text,integer,integer,integer,integer,integer,integer,inet),
    relay_hosted.record_text_check(text,uuid,uuid,uuid,bigint,bigint,boolean,text,text,text,integer,integer,integer,integer,integer,integer,inet,inet) TO :"qualification_role";
GRANT EXECUTE ON FUNCTION relay_hosted.take_web_catalog_refresh(text,uuid[]),
    relay_hosted.finish_web_catalog_refresh(text,uuid,text[]),
    relay_hosted.finish_web_catalog_refresh(text,uuid,text[],jsonb,jsonb) TO :"qualification_role";
GRANT EXECUTE ON FUNCTION relay_hosted.take_source_probe(text),relay_hosted.claim_source_probe(text,uuid,integer,integer),
    relay_hosted.finish_source_probe(text,uuid,boolean,bigint,bigint,bigint,bigint,jsonb) TO :"qualification_role";
