#[allow(dead_code, unused_imports)]
mod support;

use sqlx::PgPool;
use uuid::Uuid;
use zenith_relay_hosted::{config::Config, db};

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn referrals_and_customer_totp_use_the_current_account_scope() {
    let cluster = support::Cluster::new();
    let cfg = Config::parse(include_str!("../config.example.toml")).unwrap();
    let pool = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    db::migrate(&pool, &cfg.server.public_origin).await.unwrap();
    sqlx::raw_sql(include_str!("support/customer_profile.sql"))
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn referral_rewards_and_payouts_are_scoped_and_atomic() {
    let cluster = support::Cluster::new();
    let cfg = Config::parse(include_str!("../config.example.toml")).unwrap();
    let origin = &cfg.server.public_origin;
    let boot = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    db::migrate(&boot, origin).await.unwrap();
    cluster
        .create_logins(&boot, &["fixture_runtime", "fixture_payment"])
        .await;
    sqlx::raw_sql(
        "GRANT USAGE ON SCHEMA relay_hosted TO fixture_runtime;
         GRANT SELECT ON relay_hosted.closed_installation,relay_hosted._sqlx_migrations TO fixture_runtime;",
    )
    .execute(&boot)
    .await
    .unwrap();
    let grants =
        include_str!("../runtime-grants.sql").replace(":\"runtime_role\"", "fixture_runtime");
    for sql in [
        grants.clone(),
        grants,
        include_str!("../payment-grants.sql").replace(":\"payment_role\"", "fixture_payment"),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&boot)
            .await
            .unwrap();
    }
    db::check_runtime(
        &PgPool::connect(&cluster.dsn("fixture_runtime"))
            .await
            .unwrap(),
        origin,
    )
    .await
    .unwrap();
    sqlx::raw_sql(include_str!("support/referral_rewards.sql"))
        .execute(&boot)
        .await
        .unwrap();
    let runtime = PgPool::connect(&cluster.dsn("fixture_runtime"))
        .await
        .unwrap();
    let provider: Uuid = sqlx::query_scalar("SELECT id FROM relay_hosted.identity_providers")
        .fetch_one(&boot)
        .await
        .unwrap();
    let run = |op| {
        sqlx::query_scalar::<_, String>(
            "SELECT relay_hosted.redeem_customer_referral($1,$2,$3,$4,$5,70000000,'api',0,0)",
        )
        .bind(origin)
        .bind(provider)
        .bind(&[0x11_u8; 32][..])
        .bind(&[0x44_u8; 32][..])
        .bind(op)
        .fetch_one(&runtime)
    };
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    let (first, second) = tokio::join!(run(a), run(b));
    let (first, second) = (first.unwrap(), second.unwrap());
    assert!(matches!(
        (first.as_str(), second.as_str()),
        ("applied", "balance") | ("balance", "applied")
    ));
    assert_eq!(
        run(if first == "applied" { a } else { b }).await.unwrap(),
        "applied"
    );
    sqlx::raw_sql(include_str!("support/referral_payouts.sql"))
        .execute(&boot)
        .await
        .unwrap();
}
