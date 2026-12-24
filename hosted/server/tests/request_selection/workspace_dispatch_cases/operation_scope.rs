use super::*;

const OPERATION: &str = "shared-operation";

async fn status(f: &Fixture, bearer: &str, id: Uuid) -> reqwest::Response {
    f.http
        .get(format!(
            "{}/api/hosted/v1/requests/{id}/status",
            f.server.url
        ))
        .bearer_auth(bearer)
        .send()
        .await
        .unwrap()
}

async fn denied_without_id(response: reqwest::Response, status: u16, original: Uuid) {
    assert_eq!(response.status(), status);
    assert!(!response.headers().contains_key("x-request-id"));
    assert!(
        !response
            .text()
            .await
            .unwrap()
            .contains(&original.to_string())
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn concurrent_reservations_share_one_hold_and_only_the_originating_key_can_read_it() {
    let f = Fixture::new().await;
    let [(_left, left), (_right, right)] = text_workers(&f).await;
    let other_key = issue(&f.admin, f.scope, f.space).await.1;
    let (space, other_workspace) = fund_workspace(&f, "operation-scope").await;
    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());

    // Both processes must enter SQL before either can create the hold. Do not
    // depend on the relative speed of HTTP connects or assume which one wins.
    let mut tx = f.admin.begin().await.unwrap();
    sqlx::query("SELECT FROM relay_hosted.wallets WHERE workspace_id=$1 FOR NO KEY UPDATE")
        .bind(f.space)
        .execute(&mut *tx)
        .await
        .unwrap();
    let send = |url: &str, bearer: &str| submit_text(&f.http, url, bearer, OPERATION, false).send();
    let mut a = tokio::spawn(send(&left, &f.bearer));
    let mut b = tokio::spawn(send(&right, &f.bearer));
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let blocked: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database()
                 AND wait_event_type='Lock' AND query LIKE '%reserve_published_text%'",
            )
            .fetch_one(&f.admin)
            .await
            .unwrap();
            if blocked == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("two concurrent reservation transactions");
    assert_eq!(f.sends(), (0, 0));
    tx.rollback().await.unwrap();
    let (duplicate, winner) = tokio::select! {
        response = &mut a => (response.unwrap().unwrap(), b),
        response = &mut b => (response.unwrap().unwrap(), a),
    };
    assert_eq!(duplicate.status(), 409);
    let id = request_id(&duplicate);
    assert_eq!(
        duplicate.json::<Value>().await.unwrap()["error"]["code"],
        "relay_request_in_progress"
    );
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    assert_eq!(f.sends(), (0, 1));
    let held: i64 = sqlx::query_scalar(
        "SELECT held FROM relay_hosted.text_requests WHERE id=$1 AND key_id=$2 AND closed_at IS NULL",
    )
    .bind(id)
    .bind(f.key)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(held > 0);
    payment::assert_wallet_with_holds(&f.admin, f.space, CREDIT - held, held, 2).await;
    let changed = f
        .http
        .post(&right)
        .bearer_auth(&f.bearer)
        .header("idempotency-key", OPERATION)
        .json(
            &json!({"model":MODEL,"input":"y".repeat(1000),"max_output_tokens":100,"stream":false}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(changed.status(), 409);
    assert!(!changed.headers().contains_key("x-request-id"));
    assert_eq!(
        changed.json::<Value>().await.unwrap()["error"]["code"],
        "relay_idempotency_conflict"
    );
    for bearer in [&other_key, &other_workspace] {
        denied_without_id(status(&f, bearer, id).await, 404, id).await;
    }
    gate.release.notify_one();
    let first = winner.await.unwrap().unwrap();
    assert_eq!(first.status(), 200);
    assert_eq!(request_id(&first), id);
    let replay = send(&right, &f.bearer).await.unwrap();
    assert_eq!(replay.status(), 409);
    assert_eq!(request_id(&replay), id);
    assert_eq!(
        replay.json::<Value>().await.unwrap()["error"]["code"],
        "relay_request_result_unavailable"
    );
    assert_eq!(f.sends(), (0, 1));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500, 3).await;

    // Equal client labels under independent keys are new operations.
    for bearer in [&other_key, &other_workspace] {
        let independent = send(&left, bearer).await.unwrap();
        assert_eq!(independent.status(), 200);
        assert_ne!(request_id(&independent), id);
    }
    sqlx::query("UPDATE relay_hosted.customer_keys SET revoked_at=clock_timestamp() WHERE id=$1")
        .bind(f.key)
        .execute(&f.admin)
        .await
        .unwrap();
    denied_without_id(send(&right, &f.bearer).await.unwrap(), 401, id).await;
    denied_without_id(status(&f, &f.bearer, id).await, 404, id).await;
    let (a, b) = f.sends();
    assert_eq!(a + b, 3);
    payment::assert_wallet(&f.admin, f.space, CREDIT - 7000, 5).await;
    payment::assert_wallet(&f.admin, space, CREDIT - 3500, 3).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn identical_posts_without_an_operation_key_are_independent() {
    let f = Fixture::new().await;
    let send = || {
        f.http
            .post(format!("{}/v1/responses", f.server.url))
            .bearer_auth(&f.bearer)
            .json(&json!({"model":MODEL,"input":"x".repeat(1000),"max_output_tokens":100}))
            .send()
    };
    let first = send().await.unwrap();
    let second = send().await.unwrap();
    assert_eq!(first.status(), 200);
    assert_eq!(second.status(), 200);
    assert_ne!(request_id(&first), request_id(&second));
    let (a, b) = f.sends();
    assert_eq!(a + b, 2);
    payment::assert_wallet(&f.admin, f.space, CREDIT - 7000, 5).await;
}
