//! Estimate the cost of repetition, not the CPU cost of a new wire format.
//! Run after release, outside all counters, using PostgreSQL's JSONB spelling
//! for every variant. Keep the row and physical identities in each item.
use super::*;

pub(super) async fn measure(db: &PgPool, kind: &str, items: &Value) {
    let size = items.as_array().unwrap().len();
    let rows: Vec<(String, i32, bool)> = sqlx::query_as(include_str!("shape.sql"))
        .bind(items)
        .fetch_all(db)
        .await
        .unwrap();
    assert_eq!(rows.len(), 4);
    for (variant, bytes, restored) in rows {
        assert!(restored, "{kind}/{variant}: field or order changed");
        println!("selection_shape kind={kind} size={size} variant={variant} bytes={bytes}");
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn projection_preserves_exceptions_and_explicit_nulls() {
    let cluster = Cluster::new();
    let db = PgPool::connect(&cluster.dsn("fixture_boot")).await.unwrap();
    let mut items = json!([
        {"model":"a","cost":1,"plan_connector":null,"account":{"physical":"b","slots":2,"quota":null}},
        {"model":"a","cost":2,"plan_connector":null,"account":{"physical":"a","slots":2}},
        {"model":"a","cost":2,"plan_connector":null,"account":{"physical":"c","slots":1,"quota":{}}}
    ]);
    measure(&db, "policies", &items).await;
    items.as_array_mut().unwrap().extend([
        json!({"model":"a","cost":0,"source_grant":true,"account":null}),
        json!({"model":"a","cost":0,"api_slots":2}),
    ]);
    measure(&db, "mixed", &items).await;
}
