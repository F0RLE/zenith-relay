#[allow(dead_code)]
#[path = "support/cluster.rs"]
mod cluster;
#[path = "schema_baseline/equivalence.rs"]
mod equivalence;
#[allow(dead_code)]
mod fixture_files;

use cluster::Cluster;
use sqlx::PgPool;
use uuid::Uuid;

const ORIGIN: &str = "https://relay-baseline.invalid";
const MIGRATOR: &str = "fixture_migrator";

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn live_installation_check_binds_every_version_to_its_own_checksum() {
    use sqlx::Connection;
    use zenith_relay_hosted::db::{InstallationError, check_installation, migrate};
    let cluster = Cluster::new();
    let pool = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    migrate(&pool, ORIGIN).await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    for (change, affected) in [
        // Keep the checksum order, changing only the last version number.
        (
            "UPDATE relay_hosted._sqlx_migrations SET version=version+1
             WHERE version=(SELECT max(version) FROM relay_hosted._sqlx_migrations)",
            1,
        ),
        // Keep both the versions and the set of valid, full-width checksums.
        (
            "UPDATE relay_hosted._sqlx_migrations m SET checksum=other.checksum
             FROM relay_hosted._sqlx_migrations other
             WHERE m.version IN (1,2) AND other.version=3-m.version",
            2,
        ),
        (
            "DELETE FROM relay_hosted._sqlx_migrations WHERE version=2",
            1,
        ),
        (
            "UPDATE relay_hosted._sqlx_migrations SET success=false WHERE version=2",
            1,
        ),
        (
            "UPDATE relay_hosted._sqlx_migrations SET checksum=checksum || checksum WHERE version=2",
            1,
        ),
        // An invalid extra entry must not simply disappear from the aggregate.
        (
            "INSERT INTO relay_hosted._sqlx_migrations
             (version,description,success,checksum,execution_time)
             SELECT max(version)+1,'fixture',false,''::bytea,0 FROM relay_hosted._sqlx_migrations",
            1,
        ),
    ] {
        check_installation(&mut *conn, ORIGIN).await.unwrap();
        let mut tx = conn.begin().await.unwrap();
        let changed = sqlx::query(change).execute(&mut *tx).await.unwrap();
        assert_eq!(changed.rows_affected(), affected);
        assert_eq!(
            check_installation(&mut *tx, ORIGIN).await,
            Err(InstallationError::Incompatible),
            "{change}"
        );
        tx.rollback().await.unwrap();
    }
    check_installation(&mut *conn, ORIGIN).await.unwrap();
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn claimed_installation_upgrades_to_persistent_workspace_without_reset() {
    use zenith_relay_hosted::db;
    let cluster = Cluster::new();
    let admin = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    cluster
        .create_logins(&admin, &[MIGRATOR, "fixture_runtime"])
        .await;
    sqlx::query("GRANT CREATE ON DATABASE postgres TO fixture_migrator")
        .execute(&admin)
        .await
        .unwrap();
    let pool = PgPool::connect(&cluster.dsn(MIGRATOR)).await.unwrap();
    let runtime = PgPool::connect(&cluster.dsn("fixture_runtime"))
        .await
        .unwrap();
    let mut m = sqlx::migrate!("./migrations");
    m.create_schema("relay_hosted");
    m.dangerous_set_table_name("relay_hosted._sqlx_migrations");
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query(
        "SELECT set_config('relay_hosted.initial_public_origin',$1,false),
        set_config('search_path','pg_catalog',false)",
    )
    .bind(ORIGIN)
    .execute(&mut *conn)
    .await
    .unwrap();
    m.run_to(3, &mut *conn).await.unwrap();
    drop(conn);
    let (id, epoch): (Uuid, i64) =
        sqlx::query_as("SELECT id,authorization_epoch FROM relay_hosted.installations")
            .fetch_one(&pool)
            .await
            .unwrap();
    let owner = Uuid::new_v4();
    let bound: bool = sqlx::query_scalar(
        "SELECT relay_hosted.bind_first_owner($1,$2,$3,$4,decode('01','hex'),'{}',
            floor(extract(epoch FROM clock_timestamp())*1000)::bigint+10000)",
    )
    .bind(id)
    .bind(epoch)
    .bind(ORIGIN)
    .bind(owner)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(bound);
    let (existing, missing): (Uuid, Uuid) = sqlx::query_as(
        "WITH people AS (INSERT INTO relay_hosted.users(id) SELECT gen_random_uuid()
                     FROM generate_series(1,2) RETURNING id),
              spaces AS (INSERT INTO relay_hosted.workspaces(owner_user_id)
                     SELECT id FROM people RETURNING id)
         SELECT (array_agg(id ORDER BY id))[1], (array_agg(id ORDER BY id))[2] FROM spaces",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let old_code: Uuid = sqlx::query_scalar(
        "INSERT INTO relay_hosted.customer_referral_codes(workspace_id) VALUES($1) RETURNING code",
    )
    .bind(existing)
    .fetch_one(&pool)
    .await
    .unwrap();
    let plan = db::upgrade_plan(&pool, ORIGIN).await.unwrap();
    let target = m.iter().last().unwrap().version;
    assert_eq!(
        (plan.installed, plan.target, plan.pending),
        (3, target, (4..=target).collect())
    );
    db::migrate(&pool, ORIGIN).await.unwrap();
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT strict FROM relay_hosted.desktop_auth_policy")
            .fetch_one(&pool)
            .await
            .unwrap()
    );
    let codes: (Uuid, Uuid) = sqlx::query_as(
        "SELECT a.code,b.code FROM relay_hosted.customer_referral_codes a
         CROSS JOIN relay_hosted.customer_referral_codes b WHERE a.workspace_id=$1 AND b.workspace_id=$2",
    )
    .bind(existing)
    .bind(missing)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(codes.0, old_code);
    assert_ne!(codes.0, codes.1);
    sqlx::raw_sql(sqlx::AssertSqlSafe(
        include_str!("../runtime-grants.sql").replace(":\"runtime_role\"", "fixture_runtime"),
    ))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::raw_sql("GRANT USAGE ON SCHEMA relay_hosted TO fixture_runtime;
                   GRANT SELECT ON relay_hosted.closed_installation,relay_hosted._sqlx_migrations TO fixture_runtime")
        .execute(&pool).await.unwrap();
    db::check_runtime(&runtime, ORIGIN).await.unwrap();
    assert!(
        db::enable_runtime_workspace(&runtime, ORIGIN)
            .await
            .is_err()
    );
    for _ in 0..2 {
        db::enable_runtime_workspace(&pool, ORIGIN).await.unwrap();
    }
    let stored: (Uuid, Uuid, i64, bool, String, i64, String) = sqlx::query_as(
        "SELECT i.id,i.owner_user_id,i.authorization_epoch,s.runtime_enabled,s.mode,s.revision,r.expires_at::text
         FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
         JOIN relay_hosted.configuration_revisions r ON r.id=s.qualification_scope_ref",
    ).fetch_one(&pool).await.unwrap();
    assert_eq!(
        stored,
        (
            id,
            owner,
            epoch + 1,
            true,
            "qualification".into(),
            2,
            "infinity".into()
        )
    );
    assert!(
        db::upgrade_plan(&runtime, ORIGIN)
            .await
            .unwrap()
            .pending
            .is_empty()
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn version_one_installs_closed_and_seeds_once() {
    let cluster = Cluster::new();
    let admin = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    cluster.create_logins(&admin, &[MIGRATOR]).await;
    sqlx::query("GRANT CREATE ON DATABASE postgres TO fixture_migrator")
        .execute(&admin)
        .await
        .unwrap();
    let pool = PgPool::connect(&cluster.dsn(MIGRATOR)).await.unwrap();
    let mut migrator = sqlx::migrate!("./migrations");
    migrator.create_schema("relay_hosted");
    migrator.dangerous_set_table_name("relay_hosted._sqlx_migrations");
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query(
        "SELECT set_config('relay_hosted.initial_public_origin',$1,false),
                set_config('search_path','pg_catalog',false)",
    )
    .bind(ORIGIN)
    .execute(&mut *conn)
    .await
    .unwrap();

    let mut identity = None;
    for _ in 0..2 {
        migrator.run_to(1, &mut *conn).await.unwrap();
        let history: Vec<(i64, bool, Vec<u8>)> =
            sqlx::query_as("SELECT version,success,checksum FROM relay_hosted._sqlx_migrations")
                .fetch_all(&mut *conn)
                .await
                .unwrap();
        let baseline = migrator.iter().find(|entry| entry.version == 1).unwrap();
        assert_eq!(history, [(1, true, baseline.checksum.to_vec())]);

        let state: Vec<(Uuid, bool)> = sqlx::query_as(
            "SELECT i.id, i.public_origin=$1 AND i.setup_state='unclaimed'
                 AND i.owner_user_id IS NULL AND i.authorization_epoch=1
                 AND s.mode='setup' AND s.revision=1 AND s.admission_epoch=1
                 AND s.qualification_scope_ref IS NULL AND s.restore_operation IS NULL
             FROM relay_hosted.installations i
             JOIN relay_hosted.service_control s ON s.installation_id=i.id
             JOIN relay_hosted.model_display_layout l ON l.installation_id=i.id",
        )
        .bind(ORIGIN)
        .fetch_all(&mut *conn)
        .await
        .unwrap();
        let [(id, true)] = state.as_slice() else {
            panic!("expected one closed, unclaimed installation");
        };
        assert!(!id.is_nil());
        assert_eq!(*identity.get_or_insert(*id), *id);
    }

    let accounts: Vec<String> = sqlx::query_scalar(
        "SELECT account_kind FROM relay_hosted.ledger_accounts ORDER BY account_kind",
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    assert_eq!(
        accounts,
        ["inference_revenue", "payment_clearing", "referral_expense"]
    );
    let seeds: (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM relay_hosted.checkout_policy),
                (SELECT count(*) FROM relay_hosted.checkout_builder
                    WHERE draft->'methods'='[]'::jsonb AND checked_until IS NULL),
                (SELECT count(*) FROM relay_hosted.referral_program),
                (SELECT count(*) FROM relay_hosted.usage_report_slots),
                (SELECT count(*) FROM relay_hosted.operation_jobs)",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(seeds, (1, 1, 1, 96, 6));

    let empty: bool = sqlx::query_scalar(
        "SELECT NOT (EXISTS (SELECT FROM relay_hosted.users)
                  OR EXISTS (SELECT FROM relay_hosted.wallets)
                  OR EXISTS (SELECT FROM relay_hosted.customer_keys)
                  OR EXISTS (SELECT FROM relay_hosted.checkout_methods)
                  OR EXISTS (SELECT FROM relay_hosted.connection_secret_slots)
                  OR EXISTS (SELECT FROM relay_hosted.active_text_listings))",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert!(empty);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn trusted_desktop_is_not_an_owner_session_or_a_pairing() {
    let cluster = Cluster::new();
    let admin = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    cluster
        .create_logins(&admin, &[MIGRATOR, "fixture_runtime", "fixture_vault"])
        .await;
    sqlx::query("GRANT CREATE ON DATABASE postgres TO fixture_migrator")
        .execute(&admin)
        .await
        .unwrap();
    let pool = PgPool::connect(&cluster.dsn(MIGRATOR)).await.unwrap();
    zenith_relay_hosted::db::migrate(&pool, ORIGIN)
        .await
        .unwrap();
    for grants in [
        include_str!("../runtime-grants.sql").replace(":\"runtime_role\"", "fixture_runtime"),
        include_str!("../vault-grants.sql").replace(":\"vault_role\"", "fixture_vault"),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(grants))
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::raw_sql(include_str!("support/desktop_authorization.sql"))
        .execute(&pool)
        .await
        .unwrap();
}
