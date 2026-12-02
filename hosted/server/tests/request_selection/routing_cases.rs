use super::*;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn hosted_request_limits_allow_large_inputs_and_reject_before_a_hold() {
    use zenith_relay_core::gateway::hosted::HOSTED_TEXT_BODY_BYTES;

    let input_limit = 256 * 1024;
    let f = Fixture::setup_with_input_bound(ORIGIN, false, input_limit).await;
    let catalog: Value = f
        .http
        .get(format!("{}/v1/models", f.server.url))
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        catalog["data"],
        json!([{"id":MODEL,"object":"model","max_input_bytes":input_limit,"max_output_tokens":1000}])
    );
    let input_bytes = 96 * 1024;
    let accepted = f
        .submit("large-input", input_bytes, 256)
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), 200);
    let rid = request_id(&accepted);
    let account = sqlx::query_as::<_, (i32, i32, String)>(
        "SELECT input_bound,output_bound,execution::text FROM relay_hosted.text_requests WHERE id=$1",
    ).bind(rid).fetch_one(&f.admin).await.unwrap();
    assert_eq!(account, (input_bytes as i32, 256, "completed".into()));
    let sends = f.sends();
    assert_eq!(sends.0 + sends.1, 1);

    let prefix = format!(r#"{{"model":"{MODEL}","input":""#);
    let suffix = r#"","max_output_tokens":256}"#;
    let grows_on_normalization = format!(
        "{prefix}{}{suffix}",
        "x".repeat(HOSTED_TEXT_BODY_BYTES - prefix.len() - suffix.len())
    );
    for (call, status, code) in [
        (
            f.submit("route-input-limit", input_limit as usize + 1, 256),
            403,
            "relay_model_unavailable",
        ),
        (
            f.submit("model-output-limit", 100, 1001),
            403,
            "relay_model_unavailable",
        ),
        (
            f.submit("raw-json-limit", HOSTED_TEXT_BODY_BYTES, 256),
            413,
            "relay_request_too_large",
        ),
        (
            f.http
                .post(format!("{}/v1/responses", f.server.url))
                .bearer_auth(&f.bearer)
                .header("content-type", "application/json")
                .header("idempotency-key", "normalized-json-limit")
                .body(grows_on_normalization),
            413,
            "relay_request_too_large",
        ),
    ] {
        let reply = call.send().await.unwrap();
        assert_eq!(reply.status(), status);
        assert!(!reply.headers().contains_key("x-request-id"));
        assert_eq!(reply.json::<Value>().await.unwrap()["error"]["code"], code);
    }
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_requests")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(rows, 1);
    assert_eq!(f.sends(), sends);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn automatic_selects_by_whole_request_then_respects_capacity_caps_and_cooldowns() {
    let f = Fixture::new().await;
    assert!(f.listed().await);
    f.verify_purchase(
        f.submit("input-heavy", 1000, 100).send().await.unwrap(),
        f.b.item,
        3500,
        1600,
        "1600",
    )
    .await;
    f.verify_purchase(
        f.submit("output-heavy", 100, 1000).send().await.unwrap(),
        f.a.item,
        5300,
        3200,
        "3200",
    )
    .await;
    assert_eq!(f.sends(), (1, 1));

    // Fill B's cap after its quote was selected, but before the physical permit.
    let mut cap = f.admin.begin().await.unwrap();
    lock_source(&mut *cap, f.b.id).await;
    let request = tokio::spawn(f.submit("cap-race", 1000, 100).send());
    wait_for_worker(&f.admin, "claim_text_candidate", Some("advisory"), 0.0).await;
    limit(&mut *cap, f.b.id, Some(0)).await;
    cap.commit().await.unwrap();
    f.verify_purchase(
        request.await.unwrap().unwrap(),
        f.a.item,
        3500,
        2300,
        "2300",
    )
    .await;
    f.verify_purchase(
        f.submit("skip-capped", 1000, 100).send().await.unwrap(),
        f.a.item,
        3500,
        2300,
        "2300",
    )
    .await;
    limit(&f.admin, f.a.id, Some(0)).await;
    let unavailable = f.submit("no-headroom", 1000, 100).send().await.unwrap();
    let released = request_id(&unavailable);
    assert_eq!(unavailable.status(), 503);
    assert_eq!(
        unavailable.json::<Value>().await.unwrap()["error"]["code"],
        "relay_not_dispatched"
    );
    assert_eq!(f.sends(), (3, 1));
    let state: (String, i64, i64) = sqlx::query_as(
        "SELECT r.basis,r.charged,w.reserved_micro_usd FROM relay_hosted.text_requests r
         JOIN relay_hosted.wallets w USING(workspace_id) WHERE r.id=$1",
    )
    .bind(released)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(state, ("not_sent".into(), 0, 0));
    assert!(f.listed().await);

    limit(&f.admin, f.a.id, None).await;
    limit(&f.admin, f.b.id, None).await;
    f.b.provider.retry_after.store(8 * 24 * 3600, SeqCst);
    let limited = f
        .submit("limited-after-send", 1000, 100)
        .send()
        .await
        .unwrap();
    let limited_id = request_id(&limited);
    assert_eq!(limited.status(), 503);
    assert_eq!(
        limited.json::<Value>().await.unwrap()["error"]["code"],
        "relay_outcome_pending"
    );
    let wait: (Uuid, String, bool) = sqlx::query_as(
        "SELECT source_id,model,not_before>clock_timestamp()+interval '7 days 23 hours' FROM relay_hosted.text_route_waits",
    ).fetch_one(&f.admin).await.unwrap();
    assert_eq!(wait, (f.b.id, MODEL.into(), true));
    assert_eq!(f.sends(), (3, 2), "a 429 is not a retry grant");
    let duplicate = f
        .submit("limited-after-send", 1000, 100)
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), 409);
    assert_eq!(request_id(&duplicate), limited_id);
    f.verify_purchase(
        f.submit("next-operation", 1000, 100).send().await.unwrap(),
        f.a.item,
        3500,
        2300,
        "2300",
    )
    .await;
    assert_eq!(f.sends(), (4, 2));

    f.a.provider.retry_after.store(u64::MAX, SeqCst);
    let too_far = f
        .submit("unrepresentable-wait", 1000, 100)
        .send()
        .await
        .unwrap();
    assert_eq!(too_far.status(), 503);
    let indefinite: bool = sqlx::query_scalar(
        "SELECT not_before='infinity'::timestamptz FROM relay_hosted.text_route_waits WHERE source_id=$1",
    ).bind(f.a.id).fetch_one(&f.admin).await.unwrap();
    assert!(indefinite, "an unrepresentable wait must remain blocked");
    let all_waiting = f.submit("all-cooling", 1000, 100).send().await.unwrap();
    assert_eq!(all_waiting.status(), 503);
    assert_eq!(
        all_waiting.json::<Value>().await.unwrap()["error"]["code"],
        "relay_not_dispatched"
    );
    assert_eq!(f.sends(), (5, 2));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn superseded_quotes_new_supply_and_revocation_cannot_widen_a_hold() {
    let f = Fixture::new().await;
    let incompatible = Uuid::new_v4();
    stock(
        &f.admin,
        f.scope,
        &f.b,
        incompatible,
        MODEL,
        99,
        ["0", "0", "0"],
    )
    .await;
    let review: Value = sqlx::query_scalar(
        "SELECT relay_hosted.text_price_inputs(i,false) FROM relay_hosted.text_inventory i WHERE i.id=$1",
    ).bind(f.a.item).fetch_one(&f.admin).await.unwrap();
    let rows = review.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|p| p["item"] == json!(f.b.item)));

    let hold = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!((hold.offer, hold.amount), (f.offer, 3500));
    let mut quotes = hold.quotes(&f.worker).await;
    quotes.sort_unstable_by_key(|row| row.2);
    assert_eq!(quotes, [(f.b.item, 1, 1600), (f.a.item, 1, 2300)]);
    assert!(!hold.claim(&f, f.b.id, incompatible, 1).await);
    sqlx::query(
        "WITH next AS (
            INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
            VALUES($1,2,2,.25,6) RETURNING item
         ) UPDATE relay_hosted.text_model_rules SET purchase_revision=2 FROM next WHERE id=item",
    ).bind(f.b.item).execute(&f.admin).await.unwrap();
    assert!(!hold.claim(&f, f.b.id, f.b.item, 1).await, "stale quote");
    let new = Uuid::new_v4();
    stock(&f.admin, f.scope, &f.b, new, MODEL, 1000, ["1", ".25", "6"]).await;
    assert_eq!(hold.quotes(&f.worker).await, [(f.a.item, 1, 2300)]);
    assert!(!hold.claim(&f, f.b.id, new, 1).await, "unpinned inventory");
    let latest_offer = publish(&f.admin, f.a.item, 2, Some("2")).await;
    assert!(hold.claim(&f, f.a.id, f.a.item, 1).await);
    assert!(
        !hold.claim(&f, f.a.id, f.a.item, 1).await,
        "claim acknowledgement cannot be recovered as a permit"
    );
    assert_eq!(hold.finish(&f.worker, "completed").await, "settled");
    verify_receipt(&f.admin, hold.id, f.a.item, 3500, 2300, "2300").await;

    let (key, raw) = issue(&f.admin, f.scope, f.space).await;
    let revoked = Held::reserve(&f, key, &raw).await;
    assert_eq!(revoked.offer, latest_offer);
    sqlx::query("UPDATE relay_hosted.customer_keys SET revoked_at=now() WHERE id=$1")
        .bind(key)
        .execute(&f.admin)
        .await
        .unwrap();
    assert!(revoked.quotes(&f.worker).await.is_empty());
    assert!(!revoked.claim(&f, f.b.id, new, 1).await);
    assert_eq!(revoked.finish(&f.worker, "not_sent").await, "released");
    assert_eq!(f.sends(), (0, 0));

    assert_eq!(
        f.vault.revoke(f.a.id, Purpose::Provider, 1).await.unwrap(),
        2
    );
    assert!(
        f.listed().await,
        "one lost credential does not withdraw the offer when a compatible supplier remains"
    );
    f.verify_purchase(
        f.submit("after-anchor-loss", 1000, 100)
            .send()
            .await
            .unwrap(),
        new,
        2500,
        1600,
        "1600",
    )
    .await;
    f.b.provider.exceed_bound.store(true, SeqCst);
    f.verify_purchase(
        f.submit("bound-breach", 1000, 100).send().await.unwrap(),
        new,
        2500,
        1600,
        "1606",
    )
    .await;
    assert_eq!(f.sends(), (0, 2));
    let fences: Vec<Uuid> = sqlx::query_scalar("SELECT item FROM relay_hosted.text_route_fences")
        .fetch_all(&f.admin)
        .await
        .unwrap();
    assert_eq!(fences, [new]);
    assert!(!f.listed().await);
    assert_eq!(
        f.submit("no-qualified-supplier", 1000, 100)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(f.sends(), (0, 2));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn capacity_lost_between_quote_and_claim_can_wait_for_the_same_source() {
    let f = Fixture::new().await;
    limit(&f.admin, f.a.id, Some(0)).await;
    let occupying = Held::reserve(&f, f.key, &f.bearer).await;
    let mut permit = f.admin.begin().await.unwrap();
    lock_source(&mut *permit, f.b.id).await;
    let request = tokio::spawn(f.submit("capacity-race", 1000, 100).send());
    wait_for_worker(&f.admin, "claim_text_candidate", Some("advisory"), 0.0).await;

    // A different database connection claims the slot after the HTTP worker selected it.
    assert_eq!(
        occupying
            .claim_on(&mut *permit, f.space, f.b.id, f.b.item, 1)
            .await,
        "claimed"
    );
    let since: f64 =
        sqlx::query_scalar("SELECT extract(epoch FROM clock_timestamp())::double precision")
            .fetch_one(&mut *permit)
            .await
            .unwrap();
    permit.commit().await.unwrap();
    wait_for_worker(&f.admin, "request_text_candidates", None, since).await;
    assert_eq!(f.sends(), (0, 0));

    assert_eq!(occupying.finish(&f.worker, "completed").await, "settled");
    f.verify_purchase(
        request.await.unwrap().unwrap(),
        f.b.item,
        3500,
        1600,
        "1600",
    )
    .await;
    assert_eq!(f.sends(), (0, 1));
}
