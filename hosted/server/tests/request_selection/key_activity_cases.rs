use super::{
    Fixture, Held, ORIGIN,
    customer_reader::{Reader, add_workspace, setup_reader},
    issue, request_id,
};
use serde_json::Value;

async fn setup(reader: &Reader) -> Option<Value> {
    sqlx::query_scalar("SELECT relay_hosted.customer_first_setup($1,$2,$3,$4)")
        .bind(ORIGIN)
        .bind(reader.provider)
        .bind(&[0x11_u8; 32][..])
        .bind(reader.tag.as_slice())
        .fetch_one(&reader.pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn first_setup_requires_a_completed_request_and_does_not_renew_the_session() {
    let f = Fixture::new().await;
    setup_reader(&f).await;
    let reader = Reader::new(&f, f.space, 44).await;
    let (space, _) = add_workspace(&f).await;
    let other = Reader::new(&f, space, 45).await;
    let initial = setup(&reader).await.unwrap();
    assert_eq!(initial["step"], "connect");
    assert_eq!(initial["funding"], "none");
    let untouched: bool = sqlx::query_scalar(
        "SELECT last_seen_at=created_at FROM relay_hosted.customer_sessions WHERE verifier=$1",
    )
    .bind(reader.tag.as_slice())
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(untouched);
    let pending = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(setup(&reader).await.unwrap()["step"], "request");
    assert_eq!(pending.finish(&f.worker, "not_sent").await, "released");
    assert_eq!(setup(&reader).await.unwrap()["step"], "request");
    let response = f.submit("first-success", 1000, 100).send().await.unwrap();
    f.verify_purchase(response, f.b.item, 3500, 1600, "1600")
        .await;
    assert_eq!(setup(&reader).await.unwrap()["step"], "done");
    let independent = setup(&other).await.unwrap();
    assert_eq!(independent["step"], "connect");
    assert_eq!(independent["funding"], "balance");
    sqlx::query("UPDATE relay_hosted.customer_sessions SET last_seen_at=now()-interval '31 minutes' WHERE verifier=$1")
        .bind(reader.tag.as_slice()).execute(&f.admin).await.unwrap();
    assert!(setup(&reader).await.is_none());
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn first_setup_offers_checkout_only_for_an_available_paid_catalog() {
    let f = Fixture::setup(true).await;
    setup_reader(&f).await;
    let (space, key) = add_workspace(&f).await;
    let reader = Reader::new(&f, space, 46).await;
    assert_eq!(setup(&reader).await.unwrap()["funding"], "top_up");
    sqlx::query("UPDATE relay_hosted.text_model_rules SET enabled=false WHERE scope_id=$1")
        .bind(f.scope)
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(setup(&reader).await.unwrap()["funding"], "none");
    sqlx::query("UPDATE relay_hosted.customer_keys SET paused_at=now() WHERE id=$1")
        .bind(key)
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(setup(&reader).await.unwrap()["step"], "key");
    sqlx::query("UPDATE relay_hosted.service_control SET customer_api_enabled=false")
        .execute(&f.admin)
        .await
        .unwrap();
    assert_eq!(setup(&reader).await.unwrap()["step"], "unavailable");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn masked_key_last_request_uses_only_its_own_journal() {
    let f = Fixture::new().await;
    let (unused, _) = issue(&f.admin, f.scope, f.space).await;
    let read = |key| {
        sqlx::query_scalar::<_, Option<i64>>(
            "SELECT (relay_hosted.key_summary(k,k.scope_id)->>'last_request_at_s')::bigint
             FROM relay_hosted.customer_keys k WHERE k.id=$1",
        )
        .bind(key)
        .fetch_one(&f.admin)
    };
    assert_eq!(read(f.key).await.unwrap(), None);
    for op in ["first-key-use", "second-key-use"] {
        let r = f.submit(op, 1000, 100).send().await.unwrap();
        assert_eq!(r.status(), 200);
        let started: i64 = sqlx::query_scalar(
            "SELECT floor(extract(epoch FROM started_at))::bigint FROM relay_hosted.text_requests WHERE id=$1",
        )
        .bind(request_id(&r))
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(read(f.key).await.unwrap(), Some(started));
    }
    assert_eq!(read(unused).await.unwrap(), None);
}
