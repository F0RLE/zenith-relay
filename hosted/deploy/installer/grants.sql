GRANT USAGE ON SCHEMA relay_hosted TO :"runtime_role";
GRANT SELECT ON relay_hosted.closed_installation, relay_hosted._sqlx_migrations TO :"runtime_role";
\ir ../../server/runtime-grants.sql
\ir ../../server/setup-grants.sql
\ir ../../server/vault-grants.sql
