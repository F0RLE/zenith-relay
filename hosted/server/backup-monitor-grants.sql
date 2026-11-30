-- Apply as the database operator; no pg_monitor role membership is needed.
GRANT USAGE ON SCHEMA relay_hosted TO :"backup_monitor_role";
GRANT SELECT (id,singleton,public_origin) ON relay_hosted.installations TO :"backup_monitor_role";
GRANT SELECT (installation_id,restore_operation) ON relay_hosted.service_control TO :"backup_monitor_role";
GRANT EXECUTE ON FUNCTION pg_catalog.pg_control_system(),pg_catalog.pg_ls_archive_statusdir()
    TO :"backup_monitor_role";
