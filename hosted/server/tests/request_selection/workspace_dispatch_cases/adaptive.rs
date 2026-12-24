use super::*;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn adaptive_http_limits_are_enforced_and_repeats_never_reprice_or_resend() {
    let mut f = Fixture::new().await;
    let omitted = |f: &Fixture, op: &'static str| {
        f.http
            .post(format!("{}/v1/responses", f.server.url))
            .bearer_auth(&f.bearer)
            .header("idempotency-key", op)
            .json(&json!({"model": MODEL, "input": "hello"}))
    };
    assert_eq!(omitted(&f, "cold").send().await.unwrap().status(), 400);
    configure(&mut f, "adaptive_output_tokens = 100").await;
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
    assert_eq!(catalog["adaptive_output_tokens"], 100);
    // The fixture supplier reports exactly the cap it received.
    let first = omitted(&f, "cold")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let original = request_id(&first);
    assert_eq!(first.headers()["x-relay-output-limit"], "100");
    assert_eq!(
        first.json::<Value>().await.unwrap()["usage"]["output_tokens"],
        100
    );
    for n in 0..8 {
        let reply = f
            .submit_model(&f.bearer, MODEL, &format!("explicit-{n}"), 5, 4)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert!(!reply.headers().contains_key("x-relay-output-limit"));
        assert_eq!(
            reply.json::<Value>().await.unwrap()["usage"]["output_tokens"],
            4
        );
    }
    let next = omitted(&f, "warm")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let id = request_id(&next);
    let limit: u32 = next.headers()["x-relay-output-limit"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let actual = next.json::<Value>().await.unwrap()["usage"]["output_tokens"]
        .as_i64()
        .unwrap();
    assert!((13..100).contains(&actual));
    assert_eq!(actual, i64::from(limit));
    let stored: (i32, i64, i64) = sqlx::query_as(
        "SELECT output_bound,held,charged FROM relay_hosted.text_requests WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(stored, (actual as i32, 15 + 5 * actual, 15 + 5 * actual));
    let before = f.sends();
    let replay = omitted(&f, "cold").send().await.unwrap();
    assert_eq!(replay.status(), 409);
    assert_eq!(request_id(&replay), original);
    assert_eq!(f.sends(), before);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn adaptive_balance_refusal_distinguishes_another_keys_hold_from_insufficient_funds() {
    let f = Fixture::setup_with_input_bound(ORIGIN, false, 400_000).await;
    let (_, other) = issue(&f.admin, f.scope, f.space).await;
    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let first = tokio::spawn(f.submit("in-flight", 200_000, 100).send());
    tokio::time::timeout(Duration::from_secs(4), gate.entered.notified())
        .await
        .unwrap();
    for (input, code) in [
        (200_000, "relay_balance_reserved"),
        (400_000, "relay_insufficient_balance"),
    ] {
        let refused = f
            .submit_model(&other, MODEL, code, input, 100)
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), 402);
        assert_eq!(
            refused.json::<Value>().await.unwrap()["error"]["code"],
            code
        );
    }
    gate.release.notify_one();
    assert_eq!(first.await.unwrap().unwrap().status(), 200);
    assert_eq!(f.sends(), (0, 1));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 600_500, 3).await;
}

pub(super) async fn configure(f: &mut Fixture, fields: &str) {
    let example = include_str!("../../../config.example.toml");
    let limits = Config::parse(&format!("{example}\n[server.limits]\n{fields}"))
        .unwrap()
        .server
        .text_request_limits;
    db::migrate_with_limits(&f.admin, &f.origin, Some(limits))
        .await
        .unwrap();
    f.server = Listener::start(
        inference::router(
            f.worker.clone(),
            &f.origin,
            f.vault.clone(),
            OutboundPolicy::default(),
            inference::WorkerOptions {
                request_limits: limits,
                ..Default::default()
            },
        )
        .await
        .unwrap(),
    )
    .await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_pending_key_check_protects_the_last_place_without_spending_it() {
    let mut f = Fixture::new().await;
    configure(&mut f, "max_requests_per_second = 1").await;
    let mut bad = f.bearer.clone();
    let last = bad.pop().unwrap();
    bad.push(if last == '0' { '1' } else { '0' });
    let mut lock = f.admin.begin().await.unwrap();
    sqlx::query("LOCK TABLE relay_hosted._sqlx_migrations IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let pending = tokio::spawn(f.submit_model(&bad, MODEL, "invalid", 1000, 100).send());
    wait_for_workers(
        &f.admin,
        "qualified_key_workspace",
        Some("relation"),
        0.0,
        1,
    )
    .await;
    // The first key is still unknown. A second SQL lookup would block on
    // the same lock; no body, hold or upstream operation is needed.
    let response = tokio::time::timeout(
        Duration::from_millis(500),
        f.submit("contender", 1000, 100).send(),
    )
    .await
    .expect("the contender entered PostgreSQL")
    .unwrap();
    assert_eq!(response.status(), 429);
    assert!(!response.headers().contains_key("x-request-id"));
    assert!(!pending.is_finished());
    lock.rollback().await.unwrap();
    assert_eq!(pending.await.unwrap().unwrap().status(), 401);
    let metrics = worker_metrics_cases::scrape(&f, &f.server.url).await;
    assert!(metrics.contains("relay_hosted_text_auth_pending 0\n"));
    assert!(metrics.contains("relay_hosted_text_refused_total{reason=\"rate\"} 1\n"));
    assert_eq!(f.sends(), (0, 0));
    let response = f.submit("accepted", 1000, 100).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(f.sends(), (0, 1));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500, 3).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_claimed_installation_publishes_the_local_window_before_serving() {
    let mut f = Fixture::new().await;
    f.server.task.abort();
    let _owner = owner_usage_cases::owner(&f).await;
    configure(&mut f, "max_concurrent_requests = 7").await;
    let published: Option<i32> = sqlx::query_scalar("SELECT relay_hosted.text_executor_window()")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    let metrics = worker_metrics_cases::scrape(&f, &f.server.url).await;
    let window = worker_metrics_cases::request_limit(&metrics);
    assert!((1..=7).contains(&window));
    assert_eq!(published, Some(window as i32));
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn two_claimed_executors_can_send_beyond_the_cold_workspace_fallback() {
    let f = Fixture::new().await;
    f.server.task.abort();
    let spare = stock_spare_source(&f).await;
    let _owner = owner_usage_cases::owner(&f).await;
    let config = format!(
        "{}\n[server.limits]\nmax_concurrent_requests = 2",
        include_str!("../../../config.example.toml")
    );
    let (_left, left) = start_text_worker(&f, &config).await;
    let (_right, right) = start_text_worker(&f, &config).await;
    let windows: (i64, Option<i32>) = sqlx::query_as(
        "SELECT count(*),relay_hosted.text_executor_window() FROM relay_hosted.executor_pressure",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(windows, (2, Some(4)));
    let mut pending = Vec::new();
    for (source, url, op) in [
        (&f.b, &left, "first"),
        (&f.a, &right, "second"),
        (&spare, &left, "third"),
    ] {
        let gate = Arc::new(ReplyGate::default());
        *source.provider.reply_gate.lock().unwrap() = Some(gate.clone());
        let reply = tokio::spawn(submit_text(&f.http, url, &f.bearer, op, false).send());
        tokio::time::timeout(Duration::from_secs(3), gate.entered.notified())
            .await
            .expect("ready source did not receive the request");
        pending.push((gate, reply));
    }
    let full: bool = sqlx::query_scalar("SELECT relay_hosted.text_workspace_dispatch_full($1)")
        .bind(f.space)
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert!(
        full,
        "the fourth slot must remain available to another tenant"
    );
    for (gate, reply) in pending {
        gate.release.notify_one();
        assert_eq!(reply.await.unwrap().unwrap().status(), 200);
    }
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3 * 3500, 7).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn shared_ceiling_and_deadline_apply_before_a_second_key_can_hold_funds() {
    let mut f = Fixture::new().await;
    configure(
        &mut f,
        "max_concurrent_per_workspace = 1\nmax_queue_wait_seconds = 7",
    )
    .await;
    let mismatch = inference::router(
        f.worker.clone(),
        &f.origin,
        f.vault.clone(),
        OutboundPolicy::default(),
        inference::WorkerOptions::default(),
    )
    .await;
    assert_eq!(
        mismatch.err(),
        Some("shared admission limits differ; run migrate with the same configuration")
    );
    let (other, key) = issue(&f.admin, f.scope, f.space).await;
    let first = Held::reserve(&f, f.key, &f.bearer).await;
    let seconds: i32 = sqlx::query_scalar(
        "SELECT extract(epoch FROM claim_by-started_at)::integer FROM relay_hosted.text_requests WHERE id=$1",
    )
    .bind(first.id)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(seconds, 7);
    // Exercise the financial guard directly, even if local pressure also
    // happens to reject the HTTP request.
    let state: String = sqlx::query_scalar(
        "SELECT result FROM relay_hosted.reserve_published_text($1,$2,$3,NULL,$4,$4,$5,1000,100,false,'responses',NULL,0::smallint)",
    )
    .bind(&f.origin)
    .bind(other)
    .bind(ring::digest::digest(&ring::digest::SHA256, key.as_bytes()).as_ref())
    .bind(SEAL)
    .bind(MODEL)
    .fetch_one(&f.worker)
    .await
    .unwrap();
    assert_eq!(state, "capacity");
    let response = f
        .submit_model(&key, MODEL, "other-key", 1000, 100)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 429);
    assert_eq!(response.headers()["retry-after"], "1");
    assert!(!response.headers().contains_key("x-request-id"));
    assert_eq!(f.sends(), (0, 0));
    let holds: (i64, i64) = sqlx::query_as(
        "SELECT count(*),sum(held)::bigint FROM relay_hosted.text_requests WHERE workspace_id=$1",
    )
    .bind(f.space)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(holds, (1, first.amount));
    assert_eq!(first.finish(&f.worker, "not_sent").await, "released");
    payment::assert_wallet(&f.admin, f.space, CREDIT, 3).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn live_executor_lends_unused_slots_but_stale_or_fenced_pulses_do_not() {
    let f = Fixture::new().await;
    let spare = stock_spare_source(&f).await;
    let a = Held::reserve(&f, f.key, &f.bearer).await;
    let b = Held::reserve(&f, f.key, &f.bearer).await;
    let c = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(a.claim(&f, f.a.id, f.a.item, 1).await);
    assert!(b.claim(&f, f.b.id, f.b.item, 1).await);
    let full = async || {
        sqlx::query_scalar::<_, bool>("SELECT relay_hosted.text_workspace_dispatch_full($1)")
            .bind(f.space)
            .fetch_one(&f.admin)
            .await
            .unwrap()
    };
    assert!(full().await);
    let _reader = owner_usage_cases::owner(&f).await;
    let pulse = async || {
        sqlx::query("SELECT relay_hosted.executor_pulse($1,gen_random_uuid(),2,64,80,4096,'{}')")
            .bind(ORIGIN)
            .execute(&f.worker)
            .await
            .unwrap();
    };
    pulse().await;
    assert!(!full().await);
    sqlx::query("UPDATE relay_hosted.executor_pressure SET epoch=epoch-1")
        .execute(&f.admin)
        .await
        .unwrap();
    assert!(full().await);
    pulse().await;
    assert!(c.claim(&f, spare.id, spare.item, 1).await);
    let mut extra = Vec::new();
    for _ in 3..21 {
        extra.push(Held::reserve(&f, f.key, &f.bearer).await);
    }
    sqlx::query(
        "UPDATE relay_hosted.executor_pressure SET observed_at=now()-interval '12 seconds'",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    assert!(full().await);
    let wait: Option<i32> = sqlx::query_scalar("SELECT relay_hosted.text_reservation_wait($1)")
        .bind(f.space)
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(wait, None);
    for held in extra {
        assert_eq!(held.finish(&f.worker, "not_sent").await, "released");
    }
    for held in [a, b, c] {
        assert_eq!(held.finish(&f.worker, "completed").await, "settled");
    }
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3 * 3500, 43).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn explicit_rate_is_per_process_and_rejection_has_no_side_effects() {
    let mut f = Fixture::new().await;
    configure(&mut f, "max_requests_per_second = 1").await;
    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let first = tokio::spawn(f.submit("rate-first", 1000, 100).send());
    tokio::time::timeout(Duration::from_secs(3), gate.entered.notified())
        .await
        .unwrap();
    let mut connections = Vec::new();
    for _ in 0..f.worker.options().get_max_connections() {
        connections.push(f.worker.acquire().await.unwrap());
    }
    // Every connection is checked out. Even a single key lookup would
    // have to wait for the test to give one back.
    let blocked = tokio::time::timeout(
        Duration::from_millis(500),
        f.submit("rate-next", 1000, 100).send(),
    )
    .await
    .expect("local rate refusal waited on PostgreSQL")
    .unwrap();
    drop(connections);
    assert_eq!(blocked.status(), 429);
    assert_eq!(blocked.headers()["retry-after"], "1");
    assert!(!blocked.headers().contains_key("x-request-id"));
    gate.release.notify_one();
    assert_eq!(first.await.unwrap().unwrap().status(), 200);
    assert_eq!(f.sends(), (0, 1));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500, 3).await;
    let metrics = worker_metrics_cases::scrape(&f, &f.server.url).await;
    assert!(metrics.contains("relay_hosted_text_refused_total{reason=\"rate\"} 1\n"));
}
