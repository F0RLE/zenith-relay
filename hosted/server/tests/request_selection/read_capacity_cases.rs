use super::*;
use axum::http::StatusCode;
use tokio::time::timeout;
use zenith_relay_hosted::operations::{Reconciliation, reconcile_continuously};

pub(super) async fn small_worker(
    f: &Fixture,
    connections: u32,
) -> (PgPool, Listener, Reconciliation) {
    let mut config = fixture_config();
    config.database.max_connections = connections;
    let pool = db::connect_inference(&config, &f._cluster.dsn("route_worker"))
        .await
        .unwrap();
    let job = Reconciliation::new(&pool);
    let server = Listener::start(
        inference::router_with_vault(
            job.database(),
            &f.origin,
            std::future::ready(Ok(f.vault.clone())),
            OutboundPolicy::default(),
            fixture_worker(&f.origin),
        )
        .await
        .unwrap(),
    )
    .await;
    (pool, server, job)
}

pub(super) async fn assert_pool_available(pool: &PgPool) {
    timeout(Duration::from_secs(2), async {
        let mut connections = Vec::new();
        for _ in 0..pool.options().get_max_connections() {
            connections.push(pool.acquire().await.unwrap());
        }
    })
    .await
    .expect("waiting requests retained database connections");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn two_streams_settle_on_the_last_connection_while_a_read_is_blocked() {
    use text_stream_fixture::{
        StreamWriter, delta, qualifier, qualify, read_prefix, response_event, submit_at, usage,
    };

    let f = Fixture::new().await;
    let (pool, server, job) = small_worker(&f, 2).await;
    let q = qualifier(&f).await;
    let start = async |source: &Source, operation: &str| {
        // Only the newly qualified source has a free streaming slot.
        qualify(&f, &q, source).await;
        let writer = StreamWriter::arm(source, "text/event-stream");
        let prefix = [response_event("in_progress", 0, Value::Null), delta(1)].concat();
        writer.write(prefix.clone());
        let mut reply = submit_at(&f, &f.http, &server.url, operation)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        read_prefix(&mut reply, &prefix).await;
        (writer, request_id(&reply), reply)
    };
    let (a, id_a, first) = start(&f.a, "read-pressure-a").await;
    let (b, id_b, second) = start(&f.b, "read-pressure-b").await;
    payment::assert_wallet_with_holds(&f.admin, f.space, CREDIT - 7000, 7000, 3).await;

    // Neither stream should own a connection while waiting for its supplier.
    assert_pool_available(&pool).await;

    let mut barrier = f.admin.begin().await.unwrap();
    sqlx::query("LOCK TABLE relay_hosted._sqlx_migrations IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *barrier)
        .await
        .unwrap();
    let status = || {
        f.http
            .get(format!(
                "{}/api/hosted/v1/requests/{id_a}/status",
                server.url
            ))
            .bearer_auth(&f.bearer)
            .send()
    };
    let blocked = tokio::spawn(status());
    wait_for_worker(&f.admin, "key_text_status", Some("relation"), 0.0).await;
    assert_eq!(
        status().await.unwrap().status(),
        StatusCode::TOO_MANY_REQUESTS
    );

    // Both maintenance loops also check the schema. Poll them first, so
    // they would take the spare connection before either supplier finishes.
    let end = response_event("completed", 2, usage(1000, 100, 20));
    let (left, right) = tokio::select! {
        biased;
        result = reconcile_continuously(&f.origin, job) => panic!("{result:?}"),
        result = timeout(Duration::from_secs(2), async {
            a.write(end.clone());
            b.write(end.clone());
            tokio::join!(first.bytes(), second.bytes())
        }) => result.expect("maintenance and a blocked read starved settlement"),
    };
    assert_eq!(left.unwrap(), end);
    assert_eq!(right.unwrap(), end);
    verify_receipt(&f.admin, id_a, f.a.item, 2840, 2300, "1900").await;
    verify_receipt(&f.admin, id_b, f.b.item, 2840, 1600, "1115").await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 5680, 5).await;
    assert_eq!(f.sends(), (2, 2)); // One qualification and one execution each.
    assert!(!blocked.is_finished());
    barrier.rollback().await.unwrap();
    assert_eq!(blocked.await.unwrap().unwrap().status(), StatusCode::OK);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn blocked_recovery_and_status_cannot_exhaust_a_small_worker() {
    let f = Fixture::new().await;
    let (pool, server, mut job) = small_worker(&f, 2).await;
    let due = text_late_cases::expired(&f, "2024-02-29 23:59:30+00").await;
    let mut barrier = f.admin.begin().await.unwrap();
    // Hold the claim, not the wallet. The real finisher defers a locked
    // wallet after 200 ms, which would free its connection during the test.
    sqlx::query("LOCK TABLE relay_hosted.text_recovery_leases IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *barrier)
        .await
        .unwrap();
    let recovery = tokio::spawn(async move { job.run().await });
    wait_for_worker(&f.admin, "claim_text_recovery", Some("relation"), 0.0).await;
    sqlx::query("LOCK TABLE relay_hosted._sqlx_migrations IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *barrier)
        .await
        .unwrap();
    let mut readers = tokio::task::JoinSet::new();
    for _ in 0..2 {
        let status = f
            .http
            .get(format!(
                "{}/api/hosted/v1/requests/{}/status",
                server.url, due.request
            ))
            .bearer_auth(&f.bearer);
        readers.spawn(status.send());
    }
    let overflow = readers.join_next().await.unwrap().unwrap().unwrap();
    assert_eq!(overflow.status(), StatusCode::TOO_MANY_REQUESTS);
    let spare = timeout(Duration::from_millis(500), pool.acquire())
        .await
        .expect("status and recovery took both worker connections")
        .unwrap();
    assert!(!recovery.is_finished());
    drop(spare);
    barrier.rollback().await.unwrap();
    assert_eq!(recovery.await.unwrap().unwrap(), 1);
    let reply = readers.join_next().await.unwrap().unwrap().unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    payment::assert_wallet(&f.admin, f.space, CREDIT - 500, 3).await;
    assert_eq!(f.sends(), (0, 0));
    assert_pool_available(&pool).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn one_connection_serializes_reads_recovery_and_generation() {
    let mut f = Fixture::new().await;
    let (pool, server, mut job) = small_worker(&f, 1).await;
    f.server = server;
    let due = text_late_cases::expired(&f, "2024-02-29 23:59:30+00").await;
    timeout(Duration::from_secs(5), async {
        let (recovered, _) = tokio::join!(job.run(), f.key_catalog(&f.server.url));
        assert_eq!(recovered.unwrap(), 1);
        let receipt = text_late_cases::at_status(&f, due.request).await;
        assert_eq!(receipt["charge_micro_usd"], "500");
        let metrics = worker_metrics_cases::scrape(&f, &f.server.url).await;
        assert!(metrics.contains("relay_hosted_recovery_processed_total 1\n"));
        let response = f.submit("one-connection", 1000, 100).send().await.unwrap();
        f.verify_purchase(response, f.b.item, 3500, 1600, "1600")
            .await;
    })
    .await
    .expect("a worker held the only slot across database operations");
    payment::assert_wallet(&f.admin, f.space, CREDIT - 4000, 5).await;
    assert_eq!(f.sends(), (0, 1));
    assert_pool_available(&pool).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn mixed_key_checks_and_reads_leave_the_last_connection_for_writes() {
    let f = Fixture::new().await;
    let mut barrier = f.admin.begin().await.unwrap();
    sqlx::query("LOCK TABLE relay_hosted._sqlx_migrations IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *barrier)
        .await
        .unwrap();
    let connections = f.worker.options().get_max_connections();
    let checks: Vec<_> = (1..connections)
        .map(|_| {
            let request = f
                .http
                .post(format!("{}/v1/responses", f.server.url))
                .bearer_auth(&f.bearer)
                .header("content-type", "application/json")
                .body("{");
            tokio::spawn(request.send())
        })
        .collect();
    wait_for_workers(
        &f.admin,
        "qualified_key_workspace",
        Some("relation"),
        0.0,
        checks.len() as i64,
    )
    .await;
    // An overflow response proves the other GETs have entered the read
    // budget. None may take the final connection while the checks wait.
    let mut reads = tokio::task::JoinSet::new();
    for _ in 0..=connections / 2 {
        let request = f
            .http
            .get(format!("{}/v1/models", f.server.url))
            .bearer_auth(&f.bearer);
        reads.spawn(request.send());
    }
    let overflow = reads.join_next().await.unwrap().unwrap().unwrap();
    assert_eq!(overflow.status(), StatusCode::TOO_MANY_REQUESTS);
    let spare = tokio::time::timeout(Duration::from_millis(500), f.worker.acquire())
        .await
        .expect("reads and key checks exhausted the pool")
        .unwrap();
    barrier.rollback().await.unwrap();
    drop(spare);
    for check in checks {
        assert_eq!(
            check.await.unwrap().unwrap().status(),
            StatusCode::BAD_REQUEST
        );
    }
    while let Some(reply) = reads.join_next().await {
        assert_eq!(reply.unwrap().unwrap().status(), StatusCode::OK);
    }
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn saturated_status_reads_leave_inference_authentication_available() {
    let f = Fixture::new().await;
    let mut barrier = f.admin.begin().await.unwrap();
    sqlx::query("LOCK TABLE relay_hosted.text_requests IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *barrier)
        .await
        .unwrap();
    let status = |id: &str| {
        f.http
            .get(format!(
                "{}/api/hosted/v1/requests/{id}/status",
                f.server.url
            ))
            .bearer_auth(&f.bearer)
    };
    let models = || f.http.get(format!("{}/v1/models", f.server.url));
    let unknown = Uuid::new_v4().to_string();
    let first = tokio::spawn(status(&unknown).send());
    let second = tokio::spawn(status(&unknown).send());
    wait_for_workers(&f.admin, "key_text_status", Some("relation"), 0.0, 2).await;

    let gemini = |path: &str| {
        f.http
            .get(format!("{}/v1beta/cachedContents{path}", f.server.url))
            .header("x-goog-api-key", &f.bearer)
    };
    let openai_busy = json!({"error":{"type":"relay_error","code":"relay_capacity","message":"Relay is at capacity. Wait before making another request."}});
    let gemini_busy = json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"relay_capacity","relay_message":openai_busy["error"]["message"]}});
    for (request, expected) in [
        (
            models()
                .bearer_auth(&f.bearer)
                .header("x-forwarded-for", "192.0.2.10"),
            &openai_busy,
        ),
        (status(&unknown), &openai_busy),
        (gemini(""), &gemini_busy),
        (gemini(&format!("/{unknown}")), &gemini_busy),
    ] {
        let reader = request.send().await.unwrap();
        assert_eq!(reader.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(reader.headers()["retry-after"], "1");
        assert!(!reader.headers().contains_key("x-should-retry"));
        assert_eq!(&reader.json::<Value>().await.unwrap(), expected);
    }
    assert_eq!(
        models().send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    missing_status(status("not-an-id").send().await.unwrap()).await;
    let generator = f
        .http
        .post(format!("{}/v1/responses", f.server.url))
        .bearer_auth(&f.bearer)
        .header("content-type", "application/json")
        .body("{")
        .send()
        .await
        .unwrap();
    assert_eq!(generator.status(), StatusCode::BAD_REQUEST);
    assert!(!first.is_finished() && !second.is_finished());

    barrier.rollback().await.unwrap();
    for response in [first, second] {
        missing_status(response.await.unwrap().unwrap()).await;
    }
    let read_models = || models().bearer_auth(&f.bearer).send();
    assert_eq!(read_models().await.unwrap().status(), StatusCode::OK);
    f.worker.close().await;
    let unavailable = json!({"error":{"type":"relay_error","code":"relay_unavailable","message":"Relay is temporarily unavailable. Check the original operation before resending it."}});
    let gemini_unavailable = json!({"error":{"code":503,"status":"UNAVAILABLE","message":"relay_unavailable","relay_message":unavailable["error"]["message"]}});
    for (request, expected) in [
        (models().bearer_auth(&f.bearer), &unavailable),
        (status(&unknown), &unavailable),
        (gemini(""), &gemini_unavailable),
        (gemini(&format!("/{unknown}")), &gemini_unavailable),
    ] {
        let reader = request.send().await.unwrap();
        assert_eq!(reader.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(!reader.headers().contains_key("x-should-retry"));
        assert!(!reader.headers().contains_key("x-request-id"));
        assert_eq!(&reader.json::<Value>().await.unwrap(), expected);
    }
    assert_eq!(f.sends(), (0, 0));
}
