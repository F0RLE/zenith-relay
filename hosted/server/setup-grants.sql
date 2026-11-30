GRANT USAGE ON SCHEMA relay_hosted TO :"setup_role";
GRANT SELECT ON relay_hosted.closed_installation, relay_hosted._sqlx_migrations,
    relay_hosted.pending_owner TO :"setup_role";
GRANT EXECUTE ON FUNCTION relay_hosted.bind_first_owner(uuid,bigint,text,uuid,bytea,jsonb,bigint),
    relay_hosted.bind_first_owner_for_install(uuid,bigint,text,uuid,bytea,jsonb,bigint,bytea) TO :"setup_role";
