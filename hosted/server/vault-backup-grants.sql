GRANT USAGE ON SCHEMA relay_hosted TO :"vault_backup_role";
GRANT SELECT ON relay_hosted.closed_installation,relay_hosted._sqlx_migrations,
    relay_hosted.vault_bindings,relay_hosted.connection_secret_slots,
    relay_hosted.vault_recovery_frames TO :"vault_backup_role";
GRANT SELECT (id,singleton,public_origin) ON relay_hosted.installations TO :"vault_backup_role";
GRANT SELECT (installation_id,mode,restore_operation) ON relay_hosted.service_control TO :"vault_backup_role";
