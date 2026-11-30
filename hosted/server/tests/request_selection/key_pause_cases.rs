use super::*;
use customer_reader::{Reader, add_workspace, setup_reader};

const BINDING: &[u8] = &[0x11; 32];

async fn change(reader: &Reader, key: Uuid, paused: bool) -> (String, Option<Value>) {
    sqlx::query_as("SELECT * FROM relay_hosted.set_customer_key_paused($1,$2,$3,$4,$5,$6)")
        .bind(ORIGIN)
        .bind(reader.provider)
        .bind(BINDING)
        .bind(reader.tag.as_slice())
        .bind(key)
        .bind(paused)
        .fetch_one(&reader.pool)
        .await
        .unwrap()
}

async fn revoke(reader: &Reader, key: Uuid) -> String {
    sqlx::query_scalar("SELECT relay_hosted.revoke_customer_key($1,$2,$3,$4,$5)")
        .bind(ORIGIN)
        .bind(reader.provider)
        .bind(BINDING)
        .bind(reader.tag.as_slice())
        .bind(key)
        .fetch_one(&reader.pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn pause_blocks_new_requests_and_waiting_claims_but_preserves_in_flight_work() {
    let f = Fixture::new().await;
    setup_reader(&f).await;
    let reader = Reader::new(&f, f.space, 44).await;
    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let sent = tokio::spawn(f.submit("sent-before-key-pause", 1000, 100).send());
    tokio::time::timeout(Duration::from_secs(3), gate.entered.notified())
        .await
        .unwrap();
    let queued = Held::reserve(&f, f.key, &f.bearer).await;

    let (outcome, summary) = change(&reader, f.key, true).await;
    assert_eq!(outcome, "updated");
    let summary = summary.unwrap();
    assert_eq!(summary["id"], f.key.to_string());
    assert_eq!(summary["status"], "paused");
    assert!(summary["last_request_at_s"].is_number());
    assert_eq!(
        change(&reader, f.key, true).await,
        ("updated".into(), Some(summary.clone()))
    );
    let blocked = f.submit("blocked-key", 1000, 100).send().await.unwrap();
    assert_eq!(blocked.status(), 401);
    assert!(!blocked.headers().contains_key("x-request-id"));
    assert_eq!(
        blocked.json::<Value>().await.unwrap()["error"]["code"],
        "relay_invalid_key"
    );
    let models = f
        .http
        .get(format!("{}/v1/models", f.server.url))
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(models.status(), 401);
    assert!(queued.quotes(&f.worker).await.is_empty());
    assert_eq!(
        queued
            .claim_on(&f.worker, f.space, f.a.id, f.a.item, 1)
            .await,
        "denied"
    );
    assert_eq!(queued.finish(&f.worker, "not_sent").await, "released");

    gate.release.notify_one();
    let response = sent.await.unwrap().unwrap();
    let id = request_id(&response);
    f.verify_purchase(response, f.b.item, 3500, 1600, "1600")
        .await;
    assert_eq!(f.sends(), (0, 1));
    let status = || {
        f.http
            .get(format!(
                "{}/api/hosted/v1/requests/{id}/status",
                f.server.url
            ))
            .bearer_auth(&f.bearer)
            .send()
    };
    assert_eq!(status().await.unwrap().status(), 404);
    let history = reader.current_receipt(id).await;
    assert!(!history.is_null() && !history["error"].is_string());

    let mut active = summary;
    active["status"] = json!("active");
    assert_eq!(
        change(&reader, f.key, false).await,
        ("updated".into(), Some(active.clone()))
    );
    assert_eq!(
        change(&reader, f.key, false).await,
        ("updated".into(), Some(active))
    );
    assert_eq!(status().await.unwrap().status(), 200);
    assert!(f.listed().await);
    assert_eq!(
        f.submit("blocked-key", 1000, 100)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(f.sends().0 + f.sends().1, 2);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn key_pause_checks_ownership_expiration_and_revocation() {
    let f = Fixture::new().await;
    setup_reader(&f).await;
    let reader = Reader::new(&f, f.space, 44).await;
    let (other_space, other_key) = add_workspace(&f).await;
    let other = Reader::new(&f, other_space, 45).await;
    assert_eq!(change(&other, f.key, true).await, ("missing".into(), None));
    assert_eq!(
        change(&reader, other_key, false).await,
        ("missing".into(), None)
    );

    let (expiring, _) = issue(&f.admin, f.scope, f.space).await;
    assert_eq!(change(&reader, expiring, true).await.0, "updated");
    sqlx::query("UPDATE relay_hosted.customer_keys SET expires_at=created_at+interval '1 microsecond' WHERE id=$1")
        .bind(expiring).execute(&f.admin).await.unwrap();
    assert_eq!(
        change(&reader, expiring, false).await,
        ("conflict".into(), None)
    );

    assert_eq!(change(&reader, f.key, true).await.0, "updated");
    // Regardless of ordering, a concurrent enable cannot undo revocation.
    let (enabled, revoked) = tokio::join!(change(&reader, f.key, false), revoke(&reader, f.key));
    assert!(matches!(enabled.0.as_str(), "updated" | "conflict"));
    assert_eq!(revoked, "revoked");
    assert_eq!(
        change(&reader, f.key, false).await,
        ("conflict".into(), None)
    );
    assert_eq!(
        f.submit("revoked-key", 1000, 100)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(f.sends(), (0, 0));
}
