#[allow(dead_code, unused_imports)]
mod support;

use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;
use zenith_relay_hosted::{config::Config, db};

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn owner_profile_keeps_customer_authority_and_sessions_separate() {
    let cluster = support::Cluster::new();
    let cfg = Config::parse(include_str!("../config.example.toml")).unwrap();
    let pool = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    db::migrate(&pool, &cfg.server.public_origin).await.unwrap();
    sqlx::raw_sql(include_str!("support/owner_profile.sql"))
        .execute(&pool)
        .await
        .unwrap();
}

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

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn referral_wallet_upgrade_preserves_existing_payouts() {
    let cluster = support::Cluster::new();
    let cfg = Config::parse(include_str!("../config.example.toml")).unwrap();
    let origin = &cfg.server.public_origin;
    let boot = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    let mut conn = boot.acquire().await.unwrap();
    sqlx::query("SELECT set_config('relay_hosted.initial_public_origin',$1,false)")
        .bind(origin)
        .execute(&mut *conn)
        .await
        .unwrap();
    let mut migrator = sqlx::migrate!("./migrations");
    migrator.create_schema("relay_hosted");
    migrator.dangerous_set_table_name("relay_hosted._sqlx_migrations");
    migrator.run_to(18, &mut *conn).await.unwrap();
    sqlx::query("INSERT INTO relay_hosted.referral_payout_methods VALUES ('usdt',true,3000000)")
        .execute(&mut *conn)
        .await
        .unwrap();
    let destination = Uuid::new_v4();
    let external = Uuid::new_v4();
    let (paid, pending): (Uuid, Uuid) = sqlx::query_as(
        "WITH customer AS (INSERT INTO relay_hosted.users (id) VALUES (gen_random_uuid()) RETURNING id),
         space AS (INSERT INTO relay_hosted.workspaces(owner_user_id) SELECT id FROM customer RETURNING id),
         paid AS (INSERT INTO relay_hosted.referral_payouts(workspace_id,operation_id,method,destination_ref,
             amount_micro_usd,fee_micro_usd,due_at,state,external_reference)
             SELECT id,gen_random_uuid(),'usdt',$1,50000000,3000000,now()+interval '1 day','paid',$2 FROM space RETURNING id),
         pending AS (INSERT INTO relay_hosted.referral_payouts(workspace_id,operation_id,method,destination_ref,
             amount_micro_usd,fee_micro_usd,due_at)
             SELECT id,gen_random_uuid(),'usdt',$1,50000000,3000000,now()+interval '1 day' FROM space RETURNING id)
         SELECT paid.id,pending.id FROM paid CROSS JOIN pending",
    )
    .bind(destination)
    .bind(external)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    drop(conn);
    db::migrate(&boot, origin).await.unwrap();
    for (id, state, external_reference) in [
        (paid, "paid", serde_json::json!(external)),
        (pending, "requested", Value::Null),
    ] {
        let (saved_destination, summary): (Uuid, Value) = sqlx::query_as(
            "SELECT p.destination_ref,relay_hosted.referral_payout_summary(p)
             FROM relay_hosted.referral_payouts p WHERE id=$1",
        )
        .bind(id)
        .fetch_one(&boot)
        .await
        .unwrap();
        assert_eq!(saved_destination, destination);
        assert_eq!(summary["state"], state);
        assert_eq!(summary["wallet"], Value::Null);
        assert_eq!(summary["external_reference"], external_reference);
        assert_eq!(summary["fee_micro_usd"], "3000000");
    }
}
