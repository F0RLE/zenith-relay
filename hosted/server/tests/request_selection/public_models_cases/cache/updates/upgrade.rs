use super::*;
use sqlx::Connection;

const SITE: &str = "https://relay.example";

// Use a fresh backend for each probe: pending function counters can survive
// transaction boundaries. Compare the full status roster, not just sale prices.
async fn measure(admin: &PgPool, origin: &str, phase: &str) -> (Value, i64) {
    let mut conn = admin.acquire().await.unwrap();
    conn.close_on_drop();
    let mut tx = conn.begin().await.unwrap();
    sqlx::query("SET LOCAL track_functions='all'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let before = Reads::snapshot(&mut tx).await;
    let rows = sqlx::query_scalar(
        "SELECT coalesce(jsonb_agg(to_jsonb(c) ORDER BY c.ordinal),'[]')
         FROM relay_hosted.public_text_catalog($1) c",
    )
    .bind(origin)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let visits = before.delta(&mut tx).await;
    let calls: i64 = sqlx::query_scalar(
        "SELECT coalesce(sum(calls),0)::bigint FROM pg_stat_xact_user_functions
         WHERE schemaname='relay_hosted' AND funcname='model_display_inventory'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    println!(
        "catalog_layout phase={phase} layouts={calls} inventory={} accounts={}",
        visits["text_inventory"], visits["local_account_sources"]
    );
    (rows, calls)
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn catalog_upgrade_keeps_status_prices_and_order_with_one_layout() {
    let cluster = Cluster::new();
    let (admin, scope) = server_dispatch_cases::scale_at(&cluster, 194, SITE).await;
    let mut models = initial_prices(&admin, SITE, scope).await;
    reprice(&admin, SITE, &mut models[..1], 6).await;
    sqlx::raw_sql(
        "UPDATE relay_hosted.model_display_layout SET model_order=ARRAY['scale-7','scale-2'];
         UPDATE relay_hosted.local_account_sources SET catalog_publisher='fixture' WHERE model='scale-3';
         INSERT INTO relay_hosted.text_pool_model_access
            SELECT id,'scale-7',false,1 FROM relay_hosted.installations",
    )
    .execute(&admin)
    .await
    .unwrap();
    let (before, _) = measure(&admin, SITE, "before").await;
    let rows = before.as_array().unwrap();
    assert_eq!(rows.len(), 10);
    assert_eq!(rows[0]["model"], "scale-7");
    assert_eq!(rows[0]["paused"], true);
    assert_eq!(rows[0]["listed"], false);
    assert_eq!(rows[1]["model"], "scale-2");
    assert!(rows.iter().any(|r| r["publisher"] == "fixture"));
    let prices = published(&admin, SITE).await;
    let listed: Vec<Value> = serde_json::from_slice(&prices).unwrap();
    assert_eq!(listed.len(), 9);
    assert!(listed.iter().all(|r| r["model"] != "scale-7"));
    assert!(listed.iter().any(|r| r["revision"] == "2"));

    let plan = db::upgrade_plan(&admin, SITE).await.unwrap();
    assert_eq!(plan.pending.first(), Some(&195));
    db::migrate(&admin, SITE).await.unwrap();
    db::check_installation(&admin, SITE).await.unwrap();
    let (after, calls) = measure(&admin, SITE, "after").await;
    assert!(before == after, "status publication or rank changed");
    assert_eq!(calls, 1, "one layout per published scope");
    assert_eq!(prices, published(&admin, SITE).await);
    let empty = measure(&admin, "https://empty.example", "empty").await;
    assert_eq!(empty, (json!([]), 0));
}
