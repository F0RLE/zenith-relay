GRANT USAGE ON SCHEMA relay_hosted TO :"vault_role";
GRANT EXECUTE ON FUNCTION relay_hosted.desktop_upload_allowed(text,uuid,boolean) TO :"vault_role";
GRANT EXECUTE ON FUNCTION relay_hosted.desktop_legacy_allowed(text) TO :"vault_role";
GRANT SELECT ON relay_hosted.closed_installation, relay_hosted._sqlx_migrations TO :"vault_role";
GRANT SELECT (id, singleton, public_origin) ON relay_hosted.installations TO :"vault_role";
GRANT SELECT, INSERT ON relay_hosted.vault_bindings, relay_hosted.connection_secret_slots TO :"vault_role";
GRANT UPDATE (revision, generation, manifest_digest) ON relay_hosted.connection_secret_slots TO :"vault_role";
GRANT SELECT, INSERT, UPDATE ON relay_hosted.vertex_renewals TO :"vault_role";
GRANT SELECT, INSERT, UPDATE (lease, ciphertext, expires_ms, wait_until, rejected)
    ON relay_hosted.partner_renewals TO :"vault_role";
GRANT SELECT, INSERT ON relay_hosted.source_grant_capacity TO :"vault_role";
GRANT INSERT ON relay_hosted.vault_recovery_frames TO :"vault_role";
GRANT SELECT (installation_id,manifest_digest) ON relay_hosted.vault_recovery_frames TO :"vault_role";
GRANT SELECT (installation_id,mode,restore_operation) ON relay_hosted.service_control TO :"vault_role";
GRANT SELECT, INSERT ON relay_hosted.static_source_provisions TO :"vault_role";
GRANT SELECT, INSERT ON relay_hosted.desktop_copy_proxies TO :"vault_role";
GRANT EXECUTE ON FUNCTION relay_hosted.source_copy_access(text,uuid,uuid,uuid,bytea,boolean),
    relay_hosted.finish_source_copy(text,uuid,uuid,uuid,bytea),
    relay_hosted.source_copy_route(uuid,uuid,text,boolean) TO :"vault_role";
GRANT EXECUTE ON FUNCTION relay_hosted.web_source_access(text,uuid,uuid,bytea),
    relay_hosted.web_source_upload_plan(text,uuid,uuid,bytea),
    relay_hosted.web_key_upload_plan(text,uuid,uuid,bytea),
    relay_hosted.openrouter_web_authorization(text,uuid,uuid,bytea,text),
    relay_hosted.web_grant_target(text,uuid,uuid,bytea),
    relay_hosted.web_copilot_rebind_target(text,uuid,uuid,bytea),
    relay_hosted.web_subscription_target(text,uuid,uuid,bytea),
    relay_hosted.finish_partner_verification(text,uuid,uuid,bytea),
    relay_hosted.prepare_web_source_edit(text,uuid,uuid,bytea,boolean),
    relay_hosted.finish_web_source(text,uuid,uuid,bytea) TO :"vault_role";
GRANT EXECUTE ON FUNCTION relay_hosted.take_owner_proxy_import(text,uuid,uuid,bytea) TO :"vault_role";
GRANT SELECT, INSERT ON relay_hosted.owner_saved_proxies TO :"vault_role";
GRANT INSERT ON relay_hosted.owner_proxy_sources TO :"vault_role";
