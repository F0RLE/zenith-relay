use super::{Fixture, issue, request_id};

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
