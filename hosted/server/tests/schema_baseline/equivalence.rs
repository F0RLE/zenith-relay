use super::{Cluster, MIGRATOR, ORIGIN, PgPool};
use std::process::Command;
use zenith_relay_hosted::{config::Config, db, inference};

#[path = "equivalence/history.rs"]
mod history;

const GRANTS: &[(&str, &str)] = &[
    ("runtime", include_str!("../../runtime-grants.sql")),
    ("setup", include_str!("../../setup-grants.sql")),
    ("inference", include_str!("../../inference-grants.sql")),
    ("payment", include_str!("../../payment-grants.sql")),
    (
        "qualification",
        include_str!("../../qualification-grants.sql"),
    ),
    ("vault", include_str!("../../vault-grants.sql")),
    ("recovery", include_str!("../../owner-recovery-grants.sql")),
    (
        "vault_backup",
        include_str!("../../vault-backup-grants.sql"),
    ),
    (
        "model_monitor",
        include_str!("../../model-monitor-grants.sql"),
    ),
    (
        "image_operator",
        include_str!("../../image-operator-grants.sql"),
    ),
    (
        "backup_monitor",
        include_str!("../../backup-monitor-grants.sql"),
    ),
];

// PostgreSQL emits its own definitions of functions, policies, ACLs, column
// privileges, triggers, constraints and indexes. Keep owners and grants.
fn dump(cluster: &Cluster) -> Vec<String> {
    let mut cmd = Command::new(cluster.binary("pg_dump"));
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().to_ascii_uppercase().starts_with("PG") {
            cmd.env_remove(key);
        }
    }
    let output = cmd
        .args(["-h", "127.0.0.1", "-U", "fixture_boot", "-p"])
        .arg(cluster.pg_port.to_string())
        .args(["-w", "-s", "-n", "relay_hosted", "postgres"])
        .env("PGPASSWORD", &cluster.password)
        .env("PGSSLMODE", "disable")
        .env("PGCONNECT_TIMEOUT", "5")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "pg_dump: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        // The two psql guards contain a fresh random token on every dump.
        .filter(|line| !line.starts_with("\\restrict ") && !line.starts_with("\\unrestrict "))
        .map(str::to_owned)
        .collect()
}

struct Snapshot {
    schema: Vec<String>,
    roles: Vec<String>,
    candidates: Vec<(String, String)>,
}

async fn verify_dispatch_boundary(owner: &PgPool, worker: &PgPool) {
    inference::check_worker(worker, ORIGIN).await.unwrap();
    // A missing overload and a leaked private projection must independently
    // prevent startup. Exercise the actual startup query, not a copied ACL.
    for (change, restore) in [
        (
            "REVOKE EXECUTE ON FUNCTION relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea) FROM fixture_inference",
            "GRANT EXECUTE ON FUNCTION relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea) TO fixture_inference",
        ),
        (
            "REVOKE EXECUTE ON FUNCTION relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea,bytea) FROM fixture_inference",
            "GRANT EXECUTE ON FUNCTION relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea,bytea) TO fixture_inference",
        ),
        (
            "REVOKE EXECUTE ON FUNCTION relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea,uuid,bigint,bigint) FROM fixture_inference",
            "GRANT EXECUTE ON FUNCTION relay_hosted.request_text_candidates(text,uuid,uuid,uuid,bytea,uuid,bigint,bigint) TO fixture_inference",
        ),
        (
            "GRANT EXECUTE ON FUNCTION relay_hosted.text_quote_item TO fixture_inference",
            "REVOKE EXECUTE ON FUNCTION relay_hosted.text_quote_item FROM fixture_inference",
        ),
        (
            "GRANT EXECUTE ON FUNCTION relay_hosted.text_claim_evidence TO fixture_inference",
            "REVOKE EXECUTE ON FUNCTION relay_hosted.text_claim_evidence FROM fixture_inference",
        ),
        (
            "GRANT EXECUTE ON FUNCTION relay_hosted.text_state_at_capacity TO fixture_inference",
            "REVOKE EXECUTE ON FUNCTION relay_hosted.text_state_at_capacity FROM fixture_inference",
        ),
        (
            "GRANT EXECUTE ON FUNCTION relay_hosted.configure_text_api_window TO fixture_inference",
            "REVOKE EXECUTE ON FUNCTION relay_hosted.configure_text_api_window FROM fixture_inference",
        ),
        (
            "GRANT EXECUTE ON FUNCTION relay_hosted.text_api_available TO fixture_inference",
            "REVOKE EXECUTE ON FUNCTION relay_hosted.text_api_available FROM fixture_inference",
        ),
        (
            "GRANT UPDATE ON relay_hosted.text_workspace_dispatch_limits TO fixture_inference",
            "REVOKE UPDATE ON relay_hosted.text_workspace_dispatch_limits FROM fixture_inference",
        ),
        (
            "GRANT SELECT ON relay_hosted.text_api_windows TO fixture_inference",
            "REVOKE SELECT ON relay_hosted.text_api_windows FROM fixture_inference",
        ),
        (
            "GRANT EXECUTE ON FUNCTION relay_hosted.text_request_api_supply(relay_hosted.text_requests,relay_hosted.text_offers,timestamptz,uuid) TO fixture_inference",
            "REVOKE EXECUTE ON FUNCTION relay_hosted.text_request_api_supply(relay_hosted.text_requests,relay_hosted.text_offers,timestamptz,uuid) FROM fixture_inference",
        ),
        (
            "GRANT EXECUTE ON FUNCTION relay_hosted.text_offer_supply(relay_hosted.text_requests,relay_hosted.text_offers,timestamptz,uuid) TO fixture_inference",
            "REVOKE EXECUTE ON FUNCTION relay_hosted.text_offer_supply(relay_hosted.text_requests,relay_hosted.text_offers,timestamptz,uuid) FROM fixture_inference",
        ),
    ] {
        sqlx::query(change).execute(owner).await.unwrap();
        assert_eq!(
            inference::check_worker(worker, ORIGIN).await,
            Err("a separate restricted inference role is required"),
            "{change}"
        );
        sqlx::query(restore).execute(owner).await.unwrap();
        inference::check_worker(worker, ORIGIN).await.unwrap();
    }
}

async fn install(incremental: bool) -> Snapshot {
    let cluster = Cluster::new();
    let admin = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    let roles: Vec<_> = GRANTS
        .iter()
        .map(|(name, _)| format!("fixture_{name}"))
        .collect();
    let mut logins: Vec<_> = roles.iter().map(String::as_str).collect();
    logins.push(MIGRATOR);
    cluster.create_logins(&admin, &logins).await;
    sqlx::query("GRANT CREATE ON DATABASE postgres TO fixture_migrator")
        .execute(&admin)
        .await
        .unwrap();
    let config = Config::parse(include_str!("../../config.example.toml")).unwrap();
    let pool = db::connect(&config, &cluster.dsn(MIGRATOR)).await.unwrap();
    if incremental {
        let mut m = sqlx::migrate!("./migrations");
        m.create_schema("relay_hosted");
        m.dangerous_set_table_name("relay_hosted._sqlx_migrations");
        let previous = m.iter().rev().nth(1).unwrap().version;
        for version in history::checkpoints(previous) {
            let migration = m.iter().find(|m| m.version == version).unwrap();
            let before = history::targets(&pool, migration).await;
            let mut connection = pool.acquire().await.unwrap();
            connection.close_on_drop();
            sqlx::query("SELECT set_config('relay_hosted.initial_public_origin',$1,false)")
                .bind(ORIGIN)
                .execute(&mut *connection)
                .await
                .unwrap();
            m.run_to(version, &mut *connection).await.unwrap();
            drop(connection);
            let after = history::targets(&pool, migration).await;
            for ((name, old), (updated, new)) in before.into_iter().zip(after) {
                assert_eq!(name, updated, "migration {version} changed a signature");
                assert_ne!(old, new, "migration {version} did not change {name}");
            }
            let plan = db::upgrade_plan(&pool, ORIGIN).await.unwrap();
            assert_eq!(plan.installed, version);
            assert!(!plan.pending.is_empty());
            assert!(db::check_installation(&pool, ORIGIN).await.is_err());
        }
    }
    db::migrate(&pool, ORIGIN).await.unwrap();
    db::check_installation(&pool, ORIGIN).await.unwrap();
    assert!(
        db::upgrade_plan(&pool, ORIGIN)
            .await
            .unwrap()
            .pending
            .is_empty()
    );
    sqlx::raw_sql(
        "GRANT USAGE ON SCHEMA relay_hosted TO fixture_runtime;
         GRANT SELECT ON relay_hosted.closed_installation,relay_hosted._sqlx_migrations TO fixture_runtime",
    )
    .execute(&pool)
    .await
    .unwrap();
    for ((name, script), login) in GRANTS.iter().zip(&roles) {
        let operator = if *name == "backup_monitor" {
            &admin
        } else {
            &pool
        };
        sqlx::raw_sql(sqlx::AssertSqlSafe(
            script.replace(&format!(":\"{name}_role\""), login),
        ))
        .execute(operator)
        .await
        .unwrap();
    }
    let runtime = db::connect(&config, &cluster.dsn("fixture_runtime"))
        .await
        .unwrap();
    db::check_runtime(&runtime, ORIGIN).await.unwrap();
    runtime.close().await;
    let worker = db::connect(&config, &cluster.dsn("fixture_inference"))
        .await
        .unwrap();
    verify_dispatch_boundary(&pool, &worker).await;
    worker.close().await;
    let candidates: Vec<(String, String)> = sqlx::query_as(
        "SELECT p.oid::regprocedure::text,pg_get_functiondef(p.oid)
         FROM pg_proc p WHERE pronamespace='relay_hosted'::regnamespace
           AND proname IN ('request_text_candidates','claim_bound_text_candidate',
               'authorized_text_request_supply','text_quote_item','text_claim_evidence',
               'text_state_at_capacity','text_request_api_supply','text_offer_supply',
               'text_dispatch_rank','text_dispatch_preceded','text_workspace_dispatch_full','text_source_in_flight',
               'key_allows_model','text_stream_available','request_lines',
               'claim_proxied_text_candidate','text_capacity_busy','configure_text_api_window',
               'text_api_slots','text_api_available','clear_supplier_incident','backoff_text_api_window',
               'member_minute_full','record_member_minute','publish_account_minute','text_state_before_minute',
               'guard_api_growth','trained_api_slots','purge_text_supply','purge_text_supply_sets',
               'owner_pool_rotation','change_pool_rotation','text_pool_rotation_view','text_pool_rotation_roster',
               'record_supplier_failure',
               'text_compatible_supply','affordable_text_offer_supply','qualified_key_workspace',
               'admitted_account_only','text_transport_purchase_bound','text_endpoint_wire',
               'key_http_features_allowed','native_http_profile','converted_http_features','conversion_clients',
               'web_key_upload_plan','web_grant_target','text_http_profile','listed_text_supply') ORDER BY 1",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(candidates.len(), 59);
    let roles: Vec<String> = sqlx::query_scalar(
        "SELECT jsonb_build_array(rolname,rolsuper,rolinherit,rolcreaterole,rolcreatedb,
                 rolcanlogin,rolreplication,rolbypassrls,rolconnlimit,rolconfig,
                 ARRAY(SELECT pg_get_userbyid(m.roleid) FROM pg_auth_members m
                       WHERE m.member=r.oid ORDER BY 1),
                 has_function_privilege(r.oid,'pg_catalog.pg_control_system()','EXECUTE'),
                 has_function_privilege(r.oid,'pg_catalog.pg_ls_archive_statusdir()','EXECUTE'))::text
         FROM pg_roles r WHERE rolname=ANY($1) ORDER BY rolname",
    )
    .bind(&logins)
    .fetch_all(&admin)
    .await
    .unwrap();
    assert_eq!(roles.len(), logins.len());
    let schema = dump(&cluster);
    assert!(
        schema
            .iter()
            .any(|line| line.starts_with("GRANT ") && line.contains(" ON FUNCTION "))
    );
    assert!(
        schema
            .iter()
            .any(|line| line.contains("CREATE UNIQUE INDEX"))
    );
    pool.close().await;
    admin.close().await;
    Snapshot {
        schema,
        roles,
        candidates,
    }
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL 16 and pg_dump via RELAY_TEST_PG_BIN"]
async fn clean_schema_and_incremental_upgrade_have_identical_definitions_and_grants() {
    let clean = install(false).await;
    let upgraded = install(true).await;
    assert_eq!(clean.candidates, upgraded.candidates);
    assert_eq!(clean.roles, upgraded.roles);
    for (i, (expected, actual)) in clean.schema.iter().zip(&upgraded.schema).enumerate() {
        assert_eq!(expected, actual, "pg_dump line {}", i + 1);
    }
    assert_eq!(clean.schema.len(), upgraded.schema.len());
}
