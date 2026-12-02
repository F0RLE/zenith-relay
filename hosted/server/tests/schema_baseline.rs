#[allow(dead_code)]
#[path = "support/cluster.rs"]
mod cluster;
#[allow(dead_code)]
mod fixture_files;

use cluster::Cluster;
use sqlx::PgPool;
use uuid::Uuid;

const ORIGIN: &str = "https://relay-baseline.invalid";
const MIGRATOR: &str = "fixture_migrator";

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
