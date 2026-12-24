use super::*;
use customer_reader::{Reader, add_workspace, setup_reader};
use supply_confirmation_race::wait_for_block;

const BINDING: &[u8] = &[0x11; 32];

async fn budget(reader: &Reader, key: Uuid, rev: i64, cap: i64) -> (String, Option<Value>) {
    sqlx::query_as("SELECT * FROM relay_hosted.change_customer_key_budget($1,$2,$3,$4,$5,$6,$7)")
        .bind(ORIGIN)
        .bind(reader.provider)
        .bind(BINDING)
        .bind(reader.tag.as_slice())
        .bind(key)
        .bind(rev)
        .bind(cap)
        .fetch_one(&reader.pool)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn monthly_key_budget_counts_in_flight_holds_once_and_blocks_before_dispatch() {
    let f = Fixture::new().await;
    setup_reader(&f).await;
    let reader = Reader::new(&f, f.space, 44).await;
    let (space, _) = add_workspace(&f).await;
    let other = Reader::new(&f, space, 45).await;
    assert_eq!(budget(&other, f.key, 0, 5000).await.0, "missing");
    assert_eq!(budget(&reader, f.key, 0, 5000).await.0, "updated");
    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let sent = tokio::spawn(f.submit("first", 1000, 100).send());
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    let pending = budget(&reader, f.key, 1, 5000).await.1.unwrap();
    assert_eq!(pending["month_charged_micro_usd"], "0");
    assert_ne!(pending["month_reserved_micro_usd"], "0");
    let blocked = f.submit("over-limit", 1000, 100).send().await.unwrap();
    assert_eq!(blocked.status(), 402);
    assert!(!blocked.headers().contains_key("x-request-id"));
    assert_eq!(
        blocked.json::<Value>().await.unwrap()["error"]["code"],
        "relay_key_budget_exceeded"
    );
    assert_eq!(budget(&reader, f.key, 1, 5000).await.1.unwrap(), pending);
    gate.release.notify_one();
    let response = sent.await.unwrap().unwrap();
    f.verify_purchase(response, f.b.item, 3500, 1600, "1600")
        .await;
    let closed = budget(&reader, f.key, 1, 5000).await.1.unwrap();
    assert_eq!(closed["month_charged_micro_usd"], "3500");
    assert_eq!(closed["month_reserved_micro_usd"], "0");
    assert_eq!(
        f.submit("over-limit", 1000, 100)
            .send()
            .await
            .unwrap()
            .status(),
        402
    );
    assert_eq!(f.sends(), (0, 1));
    let hold = pending["month_reserved_micro_usd"]
        .as_str()
        .unwrap()
        .parse::<i64>()
        .unwrap();
    // The rejected operation remains available. An exact fit must be admitted.
    assert_eq!(budget(&reader, f.key, 1, 3500 + hold).await.0, "updated");
    *f.b.provider.reply_gate.lock().unwrap() = None;
    let sent = f.submit("over-limit", 1000, 100).send().await.unwrap();
    assert_eq!(sent.status(), 200);
    assert_eq!(
        budget(&reader, f.key, 2, 3500 + hold).await.1.unwrap()["month_charged_micro_usd"],
        "7000"
    );
}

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

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn reissue_rotates_one_key_and_keeps_its_accounting_and_pause() {
    let f = Fixture::new().await;
    setup_reader(&f).await;
    let reader = Reader::new(&f, f.space, 44).await;
    let rotate = |op: Uuid, expected: Uuid, bearer: &str| {
        sqlx::query_as::<_, (String, Option<Value>)>(
            "SELECT * FROM relay_hosted.issue_customer_key($1,$2,$3,$4,$5,'Fixture',$6,NULL,$6,$7,NULL,NULL,$8)",
        )
        .bind(ORIGIN)
        .bind(reader.provider)
        .bind(BINDING)
        .bind(reader.tag.as_slice())
        .bind(op)
        .bind(f.key)
        .bind(digest(&SHA256, bearer.as_bytes()).as_ref().to_vec())
        .bind(expected)
        .fetch_one(&reader.pool)
    };
    let status = |bearer: &str| {
        f.http
            .get(format!("{}/v1/models", f.server.url))
            .bearer_auth(bearer)
            .send()
    };
    let sent = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(sent.claim(&f, f.b.id, f.b.item, 1).await);
    let waiting = Held::reserve(&f, f.key, &f.bearer).await;
    let before = budget(&reader, f.key, 0, 5000).await.1.unwrap();
    let initial = serde_json::from_value(before["operation_id"].clone()).unwrap();
    let secrets = ["bd", "ce"].map(|s| format!("rlk_{}.{}", f.key.simple(), s.repeat(32)));
    let operations = [Uuid::new_v4(), Uuid::new_v4()];
    let (a, b) = tokio::join!(
        rotate(operations[0], initial, &secrets[0]),
        rotate(operations[1], initial, &secrets[1])
    );
    let results = [a.unwrap(), b.unwrap()];
    let winner = usize::from(results[0].0 != "issued");
    assert_eq!(results[winner].0, "issued");
    assert_eq!(results[1 - winner].0, "conflict");
    let after = results[winner].1.as_ref().unwrap();
    assert_eq!(after["id"], before["id"]);
    assert_eq!(after["expires_at_s"], before["expires_at_s"]);
    assert_eq!(after["month_reserved_micro_usd"], sent.amount.to_string());
    assert_eq!(status(&f.bearer).await.unwrap().status(), 401);
    assert_eq!(status(&secrets[1 - winner]).await.unwrap().status(), 401);
    assert_eq!(status(&secrets[winner]).await.unwrap().status(), 200);
    assert!(!waiting.claim(&f, f.a.id, f.a.item, 1).await);
    assert_eq!(waiting.finish(&f.worker, "not_sent").await, "released");
    assert_eq!(sent.finish(&f.worker, "completed").await, "settled");
    let paused = change(&reader, f.key, true).await.1.unwrap();
    let op = Uuid::new_v4();
    let (outcome, rotated) = rotate(op, operations[winner], &secrets[1 - winner])
        .await
        .unwrap();
    assert_eq!(outcome, "issued");
    let mut expected = paused;
    expected["operation_id"] = json!(op);
    assert_eq!(rotated.unwrap(), expected);
    assert_eq!(expected["status"], "paused");
    assert_eq!(expected["month_charged_micro_usd"], "3500");
    assert_eq!(expected["monthly_limit_micro_usd"], "5000");
    assert_eq!(status(&secrets[1 - winner]).await.unwrap().status(), 401);
    assert_eq!(change(&reader, f.key, false).await.0, "updated");
    assert_eq!(status(&secrets[winner]).await.unwrap().status(), 401);
    assert_eq!(
        f.submit_model(&secrets[1 - winner], MODEL, "after-rotation", 1000, 100)
            .send()
            .await
            .unwrap()
            .status(),
        402
    );
    let history = reader.current_receipt(sent.id).await;
    assert_eq!(history["items"][0]["key_id"], json!(f.key));
    assert_eq!(history["items"][0]["charge_micro_usd"], "3500");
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
async fn deleted_keys_skip_management_pages_but_keep_recovery_and_usage() {
    let f = Fixture::new().await;
    setup_reader(&f).await;
    let reader = Reader::new(&f, f.space, 44).await;
    let response = f.submit("before-delete", 1000, 100).send().await.unwrap();
    let request = request_id(&response);
    f.verify_purchase(response, f.b.item, 3500, 1600, "1600")
        .await;
    let original = reader.keys(None, None).await;
    let op = original[0]["operation_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    // More than four pages of newer deletions, plus a key invalidated by an epoch change.
    sqlx::query(
        "INSERT INTO relay_hosted.customer_keys(id,workspace_id,scope_id,issue_operation,label,verifier,
            user_epoch,installation_epoch,created_at,expires_at,revoked_at)
         SELECT gen_random_uuid(),workspace_id,scope_id,gen_random_uuid(),'Removed',sha256(uuid_send(gen_random_uuid())),
            CASE WHEN n=151 THEN user_epoch-1 ELSE user_epoch END,installation_epoch,now(),expires_at,
            CASE WHEN n<=150 THEN now() END
         FROM relay_hosted.customer_keys CROSS JOIN generate_series(1,151) n WHERE id=$1",
    )
    .bind(f.key)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(reader.keys(None, None).await, original);
    let (paused, _) = issue(&f.admin, f.scope, f.space).await;
    assert_eq!(change(&reader, paused, true).await.0, "updated");
    assert_eq!(reader.keys(None, None).await[0]["status"], "paused");
    assert_eq!(revoke(&reader, paused).await, "revoked");
    assert_eq!(reader.keys(None, Some(paused)).await, original);

    assert_eq!(revoke(&reader, f.key).await, "revoked");
    assert_eq!(reader.keys(None, None).await, json!([]));
    let recovered = reader.keys(Some(op), None).await;
    assert_eq!(recovered[0]["id"], json!(f.key));
    assert_eq!(recovered[0]["status"], "revoked");
    assert!(recovered[0].get("secret").is_none());
    let history = reader.current_receipt(request).await;
    assert_eq!(history["items"][0]["key_id"], json!(f.key));
    assert_eq!(history["items"][0]["charge_micro_usd"], "3500");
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
    active["month_reserved_micro_usd"] = json!("0");
    active["month_charged_micro_usd"] = json!("3500");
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

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn key_model_policy_filters_discovery_and_fences_waiting_permits() {
    let f = Fixture::new().await;
    setup_reader(&f).await;
    let reader = Reader::new(&f, f.space, 44).await;
    let (foreign_space, _) = add_workspace(&f).await;
    let foreign = Reader::new(&f, foreign_space, 45).await;
    let other = Uuid::new_v4();
    stock(
        &f.admin,
        f.scope,
        &f.b,
        other,
        OTHER_MODEL,
        1000,
        ["1", ".4", "1"],
    )
    .await;
    publish(&f.admin, other, 1, None).await;
    // The key editor follows the catalog's first-seen order, not lexical order.
    assert_eq!(
        reader.key_models().await["items"],
        json!([MODEL, OTHER_MODEL])
    );
    assert_eq!(
        foreign
            .change_key_models(&foreign.pool, f.key, 0, Some(&[MODEL]))
            .await,
        ("missing".into(), None)
    );
    assert_eq!(
        reader
            .change_key_models(&reader.pool, f.key, 0, Some(&["Fixture-text"]))
            .await,
        ("models".into(), None)
    );

    let active = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(active.claim(&f, f.b.id, f.b.item, 1).await);
    let waiting = Held::reserve(&f, f.key, &f.bearer).await;
    let mut tx = reader.pool.begin().await.unwrap();
    let (result, key) = reader
        .change_key_models(&mut *tx, f.key, 0, Some(&[OTHER_MODEL]))
        .await;
    assert_eq!(result, "updated");
    let key = key.unwrap();
    assert_eq!(key["allowed_models"], json!([OTHER_MODEL]));
    assert_eq!(key["model_policy_revision"], "1");
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let (permit, ()) = tokio::join!(
        waiting.claim_on(&f.worker, f.space, f.b.id, f.b.item, 1),
        async {
            wait_for_block(&f.admin, pid, "relay_hosted.claim_text_candidate(").await;
            tx.commit().await.unwrap();
        }
    );
    assert_eq!(permit, "denied");
    assert!(waiting.quotes(&f.worker).await.is_empty());
    assert_eq!(waiting.finish(&f.worker, "not_sent").await, "released");
    assert_eq!(active.finish(&f.worker, "completed").await, "settled");
    verify_receipt(&f.admin, active.id, f.b.item, 3500, 1600, "1600").await;
    let receipt = reader.current_receipt(active.id).await;
    assert_eq!(receipt["items"][0]["request_id"], active.id.to_string());
    assert_eq!(receipt["items"][0]["charge_micro_usd"], "3500");
    let models: Value = f
        .http
        .get(format!("{}/v1/models", f.server.url))
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        models["data"],
        json!([published_text_model(OTHER_MODEL, 1000)])
    );
    let discovery = f.discover_with_key().await;
    assert_eq!(discovery.models, [OTHER_MODEL]);
    let route = discovery
        .capabilities
        .iter()
        .find(|entry| entry.status.available())
        .unwrap();
    assert_eq!(
        route.upstream_wire_api,
        zenith_relay_core::WireApi::Responses
    );
    assert_eq!(
        route.features[&zenith_relay_core::ProtocolFeature::Images],
        zenith_relay_core::CapabilityStatus::Unsupported
    );
    let rejected = f
        .http
        .post(format!("{}/v1/responses", f.server.url))
        .bearer_auth(&f.bearer)
        .json(&json!({"model":OTHER_MODEL,"max_output_tokens":20,
            "input":"Fixture.","tools":[{"type":"function","name":"lookup"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), 400);
    assert!(!rejected.headers().contains_key("x-request-id"));
    assert_eq!(discovery.detected_model_prices.len(), 1);
    let price = discovery.detected_model_prices[OTHER_MODEL];
    assert_eq!(price.input_micro_usd_per_million, 3_000_000);
    assert_eq!(price.cached_input_micro_usd_per_million, Some(400_000));
    assert_eq!(price.output_micro_usd_per_million, 5_000_000);
    let blocked = f
        .submit("blocked-key-model", 1000, 100)
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), 403);
    assert!(!blocked.headers().contains_key("x-request-id"));
    assert_eq!(f.sends(), (0, 0));
    f.verify_purchase(
        f.submit_model(&f.bearer, OTHER_MODEL, "permitted-key-model", 1000, 100)
            .send()
            .await
            .unwrap(),
        other,
        3500,
        1100,
        "1100",
    )
    .await;

    assert_eq!(
        reader.change_key_models(&reader.pool, f.key, 0, None).await,
        ("conflict".into(), None)
    );
    let (outcome, restored) = reader.change_key_models(&reader.pool, f.key, 1, None).await;
    assert_eq!(outcome, "updated");
    assert_eq!(restored.unwrap()["allowed_models"], Value::Null);
    assert_eq!(
        f.submit("blocked-key-model", 1000, 100)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(f.sends(), (0, 2));
}
