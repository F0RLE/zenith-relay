use super::*;

mod adaptive;
mod windows;
#[cfg(feature = "statement-metrics-tests")]
pub(super) use windows::preset_api_width;

mod operation_scope;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn busy_heartbeat_keeps_the_hold_but_never_grants_or_reuses_a_route() {
    let f = Fixture::new().await;
    let mut releases = sqlx::postgres::PgListener::connect_with(&f.admin)
        .await
        .unwrap();
    releases.listen("relay_text_capacity").await.unwrap();
    let first = Held::reserve(&f, f.key, &f.bearer).await;
    let second = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(first.claim(&f, f.a.id, f.a.item, 1).await);
    assert!(second.claim(&f, f.b.id, f.b.item, 1).await);
    let waiter = Held::reserve(&f, f.key, &f.bearer).await;
    let read = || {
        sqlx::query_scalar::<_, Option<Value>>(
            "SELECT relay_hosted.request_text_candidates($1,$2,$3,$4,$5)",
        )
        .bind(ORIGIN)
        .bind(waiter.id)
        .bind(waiter.attempt)
        .bind(waiter.key)
        .bind(SEAL)
        .fetch_one(&f.worker)
    };
    let initial = read().await.unwrap().unwrap();
    assert_eq!(initial["deferred"], false);
    assert!(initial["started_us"].as_i64().unwrap() > 0);
    assert_eq!(initial["live_ms"], 1_000);
    assert_eq!(initial["items"].as_array().unwrap().len(), 2);
    let heartbeat = read().await.unwrap().unwrap();
    assert_eq!(heartbeat["started_us"], initial["started_us"]);
    assert!((1..=1_000).contains(&heartbeat["live_ms"].as_u64().unwrap()));
    assert_eq!(heartbeat["workspace_busy"], true);
    assert_eq!(heartbeat["deferred"], true);
    assert_eq!(heartbeat["items"], json!([]));
    assert!(!waiter.claim(&f, f.a.id, f.a.item, 1).await);
    assert_eq!(first.finish(&f.worker, "completed").await, "settled");
    let signal = tokio::time::timeout(Duration::from_secs(1), releases.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(signal.payload().is_empty());
    let fresh = read().await.unwrap().unwrap();
    assert_eq!(fresh["deferred"], false);
    let item = f.a.item.to_string();
    let routes = fresh["items"].as_array().unwrap();
    assert!(
        routes
            .iter()
            .any(|r| r["item"] == item && r["busy"] == false)
    );
    assert!(waiter.claim(&f, f.a.id, f.a.item, 1).await);
    assert!(read().await.unwrap().is_none());
    assert_eq!(waiter.finish(&f.worker, "completed").await, "settled");
    assert_eq!(second.finish(&f.worker, "completed").await, "settled");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn workspace_dispatch_cap_is_shared_across_keys_and_independent_of_supply() {
    let f = Fixture::new().await;
    let c = Source::new().await;
    f.vault
        .put(c.id, Purpose::Provider, 0, b"fixture-supplier")
        .await
        .unwrap();
    stock(
        &f.admin,
        f.scope,
        &c,
        c.item,
        MODEL,
        1000,
        ["2", ".40", "3"],
    )
    .await;
    let (key_b, bearer_b) = issue(&f.admin, f.scope, f.space).await;
    let (key_c, bearer_c) = issue(&f.admin, f.scope, f.space).await;
    let a = Held::reserve(&f, f.key, &f.bearer).await;
    let b = Held::reserve(&f, key_b, &bearer_b).await;
    let third = Held::reserve(&f, key_c, &bearer_c).await;

    let mut barrier = f.admin.begin().await.unwrap();
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('text-workspace-dispatch:'||$1::text,0))",
    )
    .bind(f.space.to_string())
    .execute(&mut *barrier)
    .await
    .unwrap();
    let (ar, br, cr, ()) = tokio::join!(
        a.claim_on(&f.worker, f.space, f.a.id, f.a.item, 1),
        b.claim_on(&f.worker, f.space, f.b.id, f.b.item, 1),
        third.claim_on(&f.worker, f.space, c.id, c.item, 1),
        async {
            wait_for_workers(&f.admin, "claim_text_candidate", Some("advisory"), 0.0, 3).await;
            barrier.commit().await.unwrap();
        }
    );
    let mut active = Vec::new();
    let mut waiting = None;
    for (result, request, source, expense) in [
        (ar, &a, &f.a, 2300),
        (br, &b, &f.b, 1600),
        (cr, &third, &c, 2300),
    ] {
        match result.as_str() {
            "claimed" => active.push(request),
            "busy" => assert!(waiting.replace((request, source, expense)).is_none()),
            _ => panic!("unexpected dispatch result: {result}"),
        }
    }
    assert_eq!(active.len(), 2);
    let (queued, free, expense) = waiting.unwrap();
    assert_eq!(active[0].finish(&f.worker, "unknown").await, "pending");
    assert_eq!(
        queued
            .claim_on(&f.worker, f.space, free.id, free.item, 1)
            .await,
        "busy"
    );

    // This workspace's ceiling cannot monopolize a free supplier.
    let (other, _) = customer_reader::add_workspace(&f).await;
    let (_, other_bearer) = issue(&f.admin, f.scope, other).await;
    let invoice = "workspace-cap-other";
    payment::invoice(&f.admin, other, f.merchant.binding, invoice, CREDIT).await;
    reconcile_paid(
        &f.pay,
        &f.merchant,
        &f.merchant.paid("workspace-cap-paid", invoice),
    )
    .await
    .unwrap();
    let response = f
        .submit_model(&other_bearer, MODEL, "other-workspace", 1000, 100)
        .send()
        .await
        .unwrap();
    let received = request_id(&response);
    assert_eq!(response.status(), 200);
    verify_receipt(
        &f.admin,
        received,
        free.item,
        3500,
        expense,
        &expense.to_string(),
    )
    .await;

    let next = tokio::spawn(f.submit("workspace-cap-wait", 1000, 100).send());
    let started = tokio::time::Instant::now();
    loop {
        let reserved: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM relay_hosted.text_requests WHERE workspace_id=$1 AND execution='reserved'",
        ).bind(f.space).fetch_one(&f.admin).await.unwrap();
        if reserved == 2 {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(3));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!next.is_finished());
    let all_sends = || {
        let (a, b) = f.sends();
        a + b + c.provider.sends.load(SeqCst)
    };
    assert_eq!(all_sends(), 1);
    assert_eq!(active[1].finish(&f.worker, "completed").await, "settled");
    assert_eq!(next.await.unwrap().unwrap().status(), 200);
    assert_eq!(all_sends(), 2);
    assert_eq!(queued.finish(&f.worker, "not_sent").await, "released");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn workspace_queue_serves_a_quiet_customer_during_stream_and_key_burst() {
    use text_stream_fixture::{StreamWriter, delta, qualifier, qualify, response_event, usage};

    let mut f = Fixture::new().await;
    adaptive::configure(&mut f, "max_concurrent_per_workspace = 20").await;
    let quiet_bearer = fund_quiet_workspace(&f, "workspace-fairness-quiet").await;
    let spare = stock_spare_source(&f).await;
    let mut burst_keys = vec![f.bearer.clone()];
    for _ in 0..3 {
        burst_keys.push(issue(&f.admin, f.scope, f.space).await.1);
    }
    qualify(&f, &qualifier(&f).await, &f.a).await;
    let stream = StreamWriter::arm(&f.a, "text/event-stream");
    stream.write(response_event("in_progress", 0, Value::Null));
    stream.write(delta(1));
    let stream_response = text_stream_fixture::submit(&f, "fairness-long-stream")
        .send()
        .await
        .unwrap();
    assert_eq!(stream_response.status(), 200);
    let stream_id = request_id(&stream_response);

    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let occupying = tokio::spawn(f.submit("fairness-occupied", 1000, 100).send());
    tokio::time::timeout(Duration::from_secs(3), gate.entered.notified())
        .await
        .unwrap();

    const BURST: usize = 18;
    let burst: Vec<_> = (0..BURST)
        .map(|n| {
            let key = &burst_keys[n % burst_keys.len()];
            tokio::spawn(
                f.submit_model(key, MODEL, &format!("fairness-burst-{n}"), 1000, 100)
                    .send(),
            )
        })
        .collect();
    wait_for_reserved(&f.admin, BURST as i64).await;
    let malformed = |key: &str, forwarded: &str| {
        f.http
            .post(format!("{}/v1/responses", f.server.url))
            .bearer_auth(key)
            .header("x-forwarded-for", forwarded)
            .header("content-type", "application/json")
            .body("{")
            .send()
    };
    // The saturated workspace is rejected before parsing a body or reserving funds.
    // Changing the forwarded address cannot buy another slot.
    for (n, key) in burst_keys.iter().cycle().take(12).enumerate() {
        let response = malformed(key, &format!("192.0.2.{}", n + 1)).await.unwrap();
        assert_eq!(response.status(), 429);
        assert_eq!(response.headers()["retry-after"], "1");
        assert_eq!(response.headers()["x-should-retry"], "false");
        assert!(!response.headers().contains_key("x-request-id"));
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"]["code"],
            "relay_capacity"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        malformed(&quiet_bearer, "192.0.2.1")
            .await
            .unwrap()
            .status(),
        400
    );
    // The independent workspace can use the spare supplier without waiting for
    // either occupied slot or the saturated workspace's backlog to drain.
    let response = f
        .submit_model(&quiet_bearer, MODEL, "fairness-quiet", 1000, 100)
        .send()
        .await
        .unwrap();
    let quiet_id = request_id(&response);
    assert_eq!(response.status(), 200);
    verify_receipt(&f.admin, quiet_id, spare.item, 3500, 3500, "3500").await;
    assert_eq!(f.sends(), (2, 1));
    assert_eq!(spare.provider.sends.load(SeqCst), 1);
    assert!(!occupying.is_finished());
    assert!(burst.iter().all(|job| !job.is_finished()));
    assert_eq!(
        text_late_cases::at_status(&f, stream_id).await["execution"],
        "dispatched"
    );

    gate.release.notify_one();
    assert_eq!(occupying.await.unwrap().unwrap().status(), 200);
    for job in burst {
        assert_eq!(job.await.unwrap().unwrap().status(), 200);
    }
    let (a, b) = f.sends();
    assert_eq!(a + b + spare.provider.sends.load(SeqCst), BURST + 4);

    stream.write(response_event("completed", 2, usage(1000, 100, 20)));
    stream_response.bytes().await.unwrap();
    assert_eq!(
        text_late_cases::at_status(&f, stream_id).await["execution"],
        "completed"
    );
    assert_eq!(
        malformed(&f.bearer, "192.0.2.1").await.unwrap().status(),
        400
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn inference_auth_distinguishes_a_denied_key_from_an_unavailable_installation() {
    let f = Fixture::new().await;
    let mut invalid = f.bearer.clone();
    let last = invalid.pop().unwrap();
    invalid.push(if last == '0' { '1' } else { '0' });
    let invalid = f
        .submit_model(&invalid, MODEL, "invalid-key", 1000, 100)
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), 401);
    assert_eq!(
        invalid.json::<Value>().await.unwrap()["error"]["code"],
        "relay_invalid_key"
    );
    sqlx::query(
        "UPDATE relay_hosted.service_control SET mode='maintenance',
         qualification_scope_ref=NULL,restore_operation=gen_random_uuid()",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    let fenced = f.submit("fenced-ingress", 1000, 100).send().await.unwrap();
    assert_eq!(fenced.status(), 503);
    assert_eq!(
        fenced.json::<Value>().await.unwrap()["error"]["code"],
        "relay_unavailable"
    );
    let requests: i64 = sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_requests")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!((requests, f.sends()), (0, (0, 0)));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn migration_drift_after_reservation_fences_the_next_physical_claim() {
    let f = Fixture::new().await;
    let first = Held::reserve(&f, f.key, &f.bearer).await;
    let second = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(first.claim(&f, f.a.id, f.a.item, 1).await);
    assert!(second.claim(&f, f.b.id, f.b.item, 1).await);
    let waiting = tokio::spawn(f.submit("migration-fence", 1000, 100).send());
    wait_for_reserved(&f.admin, 1).await;
    // This disposable installation was valid at ingress. A later claim
    // must not rely on the check that admitted the request.
    let changed = sqlx::query(
        "UPDATE relay_hosted._sqlx_migrations SET checksum=checksum || decode('00','hex')
         WHERE version=1",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1);
    assert_eq!(first.finish(&f.worker, "completed").await, "settled");
    let response = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(response.status().is_server_error(), "{}", response.status());
    let claims: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM relay_hosted.text_requests WHERE claimed_at IS NOT NULL",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!((claims, f.sends()), (2, (0, 0)));
    assert_eq!(second.finish(&f.worker, "completed").await, "settled");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn blocked_claim_does_not_delay_another_workspace_on_independent_supply() {
    let f = Fixture::new().await;
    let quiet_bearer = fund_quiet_workspace(&f, "blocked-claim-quiet").await;
    let independent = Uuid::new_v4();
    stock(
        &f.admin,
        f.scope,
        &f.a,
        independent,
        OTHER_MODEL,
        1000,
        ["2", ".40", "3"],
    )
    .await;
    publish(&f.admin, independent, 1, None).await;

    let mut barrier = f.admin.begin().await.unwrap();
    lock_source(&mut *barrier, f.b.id).await;
    let blocked = tokio::spawn(f.submit("blocked-claim", 1000, 100).send());
    wait_for_worker(&f.admin, "claim_text_candidate", Some("advisory"), 0.0).await;

    let response = f
        .submit_model(&quiet_bearer, OTHER_MODEL, "independent-claim", 1000, 100)
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .expect("an unrelated source must not wait for the first claim");
    f.verify_purchase(response, independent, 3500, 2300, "2300")
        .await;
    assert_eq!(f.sends(), (1, 0));
    assert!(!blocked.is_finished());

    barrier.rollback().await.unwrap();
    f.verify_purchase(
        blocked.await.unwrap().unwrap(),
        f.b.item,
        3500,
        1600,
        "1600",
    )
    .await;
    assert_eq!(f.sends(), (1, 1));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_locked_wallet_does_not_stop_recovery_or_the_text_worker() {
    let f = Fixture::new().await;
    let (quiet, _) = customer_reader::add_workspace(&f).await;
    let (quiet_key, quiet_bearer) = issue(&f.admin, f.scope, quiet).await;
    let invoice = "recovery-quiet";
    payment::invoice(&f.admin, quiet, f.merchant.binding, invoice, CREDIT).await;
    reconcile_paid(&f.pay, &f.merchant, &f.merchant.paid(invoice, invoice))
        .await
        .unwrap();
    let blocked = text_late_cases::expired(&f, "2024-02-29 23:59:30+00").await;
    let ready = partial_text::PartialText {
        key: quiet_key,
        offer: f.offer,
        item: f.b.item,
        rate_revision: 1,
        claimed_at: "2024-03-01 00:00:00+00".into(),
        input_bound: 1000,
        output_bound: 100,
        observed_output: 100,
    }
    .seed(&f.admin)
    .await;
    let mut barrier = f.admin.begin().await.unwrap();
    sqlx::query("SELECT FROM relay_hosted.wallets WHERE workspace_id=$1 FOR NO KEY UPDATE")
        .bind(f.space)
        .execute(&mut *barrier)
        .await
        .unwrap();

    let (_worker, url) = text_worker(&f).await;
    wait_for_accounting(&f, ready.request).await;
    assert_eq!(
        text_late_cases::at_status(&f, blocked.request).await["accounting"],
        "pending"
    );
    let reply = submit_text(&f.http, &url, &quiet_bearer, "recovery-live-request", false)
        .send()
        .await
        .unwrap();
    f.verify_purchase(reply, f.b.item, 3500, 1600, "1600").await;
    assert_eq!(f.sends(), (0, 1));

    barrier.rollback().await.unwrap();
    wait_for_accounting(&f, blocked.request).await;
    assert_eq!(
        text_late_cases::at_status(&f, blocked.request).await["basis"],
        "provider_partial"
    );
    assert_eq!(f.sends(), (0, 1));
}

pub(super) async fn wait_for_accounting(f: &Fixture, request: Uuid) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let closed: bool = sqlx::query_scalar(
                "SELECT closed_at IS NOT NULL FROM relay_hosted.text_requests WHERE id=$1",
            )
            .bind(request)
            .fetch_one(&f.admin)
            .await
            .unwrap();
            if closed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the recovery worker must close the due hold");
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_live_text_worker_recovers_after_postgres_restarts() {
    let f = Fixture::new().await;
    let (mut child, url) = text_worker(&f).await;
    let root = url.strip_suffix("/v1/responses").unwrap();
    let ready = format!("{root}/health/ready");
    support::ready(&mut child, &f.http, &ready).await;

    f._cluster.stop();
    // Outlast one background reconciliation cycle including a pool timeout.
    tokio::time::sleep(Duration::from_secs(6)).await;
    for (endpoint, expected) in [("live", 200), ("ready", 503)] {
        assert_eq!(
            f.http
                .get(format!("{root}/health/{endpoint}"))
                .send()
                .await
                .unwrap()
                .status(),
            expected
        );
    }
    let unavailable = submit_text(&f.http, &url, &f.bearer, "during-db-outage", false)
        .send()
        .await
        .unwrap();
    assert_eq!(unavailable.status(), 503);
    assert_eq!(f.sends(), (0, 0));

    f._cluster.start();
    support::ready(&mut child, &f.http, &ready).await;
    let reply = submit_text(&f.http, &url, &f.bearer, "after-db-restart", false)
        .send()
        .await
        .unwrap();
    f.verify_purchase(reply, f.b.item, 3500, 1600, "1600").await;
    assert_eq!(f.sends(), (0, 1));

    let installation = sqlx::query_scalar("SELECT id FROM relay_hosted.installations")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    db::fence_restore(&f.admin, &f.origin, installation, Uuid::new_v4())
        .await
        .unwrap();
    assert!(!support::exited(&mut child).await.success());
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn executor_loss_after_send_never_authorizes_another_send_or_a_second_debit() {
    let f = Fixture::new().await;
    let (_right, b) = text_worker(&f).await;
    lose_executor(&f, &b, "worker-crash", async {}).await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500, 3).await;
    assert_eq!(f.sends(), (0, 1));
}

async fn lose_executor(f: &Fixture, peer: &str, op: &str, under_load: impl Future<Output = ()>) {
    use partial_text::Attempt;

    let (left, a) = text_worker(f).await;
    let before = f.sends().1;
    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let submit = |url: &str| submit_text(&f.http, url, &f.bearer, op, false).send();
    let first = tokio::spawn(submit(&a));
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    under_load.await;
    // The synthetic supplier has the request. Lose the originating process
    // before it can observe any response, then reconnect to its peer.
    drop(left);
    gate.release.notify_one();
    assert!(first.await.unwrap().is_err());
    let replay = submit(peer).await.unwrap();
    assert_eq!(replay.status(), 409);
    let request = request_id(&replay);
    let (offer, id, held): (Uuid, Uuid, i64) = sqlx::query_as(
        "SELECT offer_id,attempt_id,held FROM relay_hosted.text_requests
         WHERE id=$1 AND closed_at IS NULL AND claimed_at IS NOT NULL",
    )
    .bind(request)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(held, 3500);
    let attempt = Attempt { offer, request, id };
    assert_ne!(attempt.reconcile(&f.worker, "not_sent").await, "released");
    assert_eq!(f.sends().1, before + 1, "uncertain send still holds B");
    // Deliver the same synthetic terminal receipt twice; independent
    // reconciliation must still produce exactly one wallet debit.
    for _ in 0..2 {
        assert!(
            attempt
                .capture(&f.worker, "completed", [Some(1000), Some(0), Some(100)])
                .await
        );
    }
    let settle = || attempt.reconcile(&f.worker, "deadline");
    let (one, two) = tokio::join!(settle(), settle());
    assert_eq!((one.as_str(), two.as_str()), ("settled", "settled"));
    let replay = submit(peer).await.unwrap();
    assert_eq!(replay.status(), 409);
    assert_eq!(request_id(&replay), request);
}

#[tokio::test]
#[ignore = "multi-minute loopback load and process loss; set RELAY_TEST_PG_BIN"]
async fn repeated_executor_loss_during_shared_supply_load() {
    const LANES: usize = 6;
    const WAVES: usize = 8;
    const PER_LANE: usize = 20;
    let f = Fixture::new().await;
    let workers = [
        text_worker(&f).await,
        text_worker(&f).await,
        text_worker(&f).await,
    ];
    let mut tenants = Vec::new();
    for lane in 0..LANES {
        tenants.push(fund_workspace(&f, &format!("loss-tenant-{lane}")).await);
    }
    let start = tokio::time::Instant::now();
    for wave in 0..WAVES {
        // Vary which path is slower. Lose a fourth process when the other
        // three have a live backlog competing for the same physical routes.
        let (a, b) = if wave % 2 == 0 {
            (200, 350)
        } else {
            (350, 200)
        };
        f.a.provider.reply_delay_ms.store(a, SeqCst);
        f.b.provider.reply_delay_ms.store(b, SeqCst);
        let mut traffic = tokio::task::JoinSet::new();
        let fill = async {
            for (lane, (_, key)) in tenants.iter().enumerate() {
                let http = f.http.clone();
                let admin = f.admin.clone();
                let url = workers[(wave + lane) % workers.len()].1.clone();
                let key = key.clone();
                traffic.spawn(async move {
                    for n in 0..PER_LANE {
                        let op = format!("loss-load-{wave}-{lane}-{n}");
                        load_response(&http, &admin, &url, &key, &op).await;
                    }
                });
            }
            wait_for_reserved(&f.admin, (LANES - 1) as i64).await;
        };
        let peer = &workers[wave % workers.len()].1;
        lose_executor(&f, peer, &format!("loss-{wave}"), fill).await;
        while let Some(done) = traffic.join_next().await {
            done.unwrap();
        }
        let expected = (wave + 1) * (LANES * PER_LANE + 1);
        let (a, b) = f.sends();
        assert_eq!(a + b, expected);
        let closed: (i64, i64, i64) = sqlx::query_as(
            "SELECT count(*),count(*) FILTER (WHERE accounting='settled' AND closed_at IS NOT NULL),
             (SELECT count(*) FROM relay_hosted.text_purchase_attempts) FROM relay_hosted.text_requests",
        )
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(closed, (expected as i64, expected as i64, expected as i64));
        eprintln!(
            "{expected} sends, attempts and settlements in {:?}",
            start.elapsed()
        );
    }
    for (space, count) in tenants
        .iter()
        .map(|(id, _)| (*id, (WAVES * PER_LANE) as i64))
        .chain([(f.space, WAVES as i64)])
    {
        payment::assert_wallet(&f.admin, space, CREDIT - 3500 * count, 1 + 2 * count).await;
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn two_text_workers_share_workspace_limits_and_idempotency() {
    let f = Fixture::new().await;
    let [(_left, left_url), (_right, right_url)] = text_workers(&f).await;

    let quiet_bearer = fund_quiet_workspace(&f, "workers-quiet").await;
    let spare = stock_spare_source(&f).await;
    let bearer_b = issue(&f.admin, f.scope, f.space).await.1;
    let bearer_c = issue(&f.admin, f.scope, f.space).await.1;
    let submit = |url: &str, key: &str, op: &str| submit_text(&f.http, url, key, op, false).send();
    let first = Arc::new(ReplyGate::default());
    let second = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(first.clone());
    *f.a.provider.reply_gate.lock().unwrap() = Some(second.clone());
    let one = tokio::spawn(submit(&left_url, &f.bearer, "workers-first"));
    tokio::time::timeout(Duration::from_secs(3), first.entered.notified())
        .await
        .unwrap();
    let two = tokio::spawn(submit(&right_url, &bearer_b, "workers-second"));
    tokio::time::timeout(Duration::from_secs(3), second.entered.notified())
        .await
        .unwrap();
    let replay = submit(&right_url, &f.bearer, "workers-first")
        .await
        .unwrap();
    assert_eq!(replay.status(), 409);
    let original = request_id(&replay);
    const QUEUED: usize = 18;
    let queued: Vec<_> = (0..QUEUED)
        .map(|n| {
            let url = if n % 2 == 0 { &left_url } else { &right_url };
            tokio::spawn(submit(url, &bearer_c, &format!("workers-queued-{n}")))
        })
        .collect();
    wait_for_reserved(&f.admin, QUEUED as i64).await;
    // Neither process has 20 HTTP requests, but both share the same reserve ceiling.
    let overflow = submit(&right_url, &f.bearer, "workers-overflow")
        .await
        .unwrap();
    assert_eq!(overflow.status(), 429);
    assert!(!overflow.headers().contains_key("x-request-id"));
    let independent = submit(&right_url, &quiet_bearer, "workers-quiet")
        .await
        .unwrap();
    assert_eq!(independent.status(), 200);
    assert_eq!(f.sends(), (1, 1));
    assert_eq!(spare.provider.sends.load(SeqCst), 1);
    assert!(queued.iter().all(|job| !job.is_finished()));

    first.release.notify_one();
    let response = one.await.unwrap().unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(request_id(&response), original);
    for job in queued {
        assert_eq!(job.await.unwrap().unwrap().status(), 200);
    }
    second.release.notify_one();
    assert_eq!(two.await.unwrap().unwrap().status(), 200);
    let (a, b) = f.sends();
    assert_eq!(a + b + spare.provider.sends.load(SeqCst), QUEUED + 3);
    let requests: i64 = sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_requests")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(requests, QUEUED as i64 + 3);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn a_recheck_yields_the_only_free_route_but_never_grants_a_permit() {
    let f = Fixture::new().await;
    let active = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(active.claim(&f, f.a.id, f.a.item, 1).await);
    let first = Held::reserve(&f, f.key, &f.bearer).await;
    let second = Held::reserve(&f, f.key, &f.bearer).await;
    let preceded = |hold: &Held| {
        sqlx::query_scalar::<_, bool>(
            "SELECT (relay_hosted.request_text_candidates($1,$2,$3,$4,$5)->>'preceded')::boolean",
        )
        .bind(ORIGIN)
        .bind(hold.id)
        .bind(hold.attempt)
        .bind(hold.key)
        .bind(SEAL)
        .fetch_one(&f.worker)
    };
    assert!(!preceded(&first).await.unwrap());
    assert!(!preceded(&second).await.unwrap(), "always quote a new hold");
    assert!(!second.claim(&f, f.b.id, f.b.item, 1).await);
    assert!(preceded(&second).await.unwrap());
    assert!(!preceded(&first).await.unwrap());
    assert_eq!(first.finish(&f.worker, "not_sent").await, "released");
    assert!(!preceded(&second).await.unwrap());
    assert!(second.claim(&f, f.b.id, f.b.item, 1).await);
    assert_eq!(second.finish(&f.worker, "completed").await, "settled");
    assert_eq!(active.finish(&f.worker, "completed").await, "settled");
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn only_live_authorized_waiters_can_precede_a_claim() {
    let f = Fixture::new().await;
    let (old_key, old_bearer) = issue(&f.admin, f.scope, f.space).await;
    let abandoned = Held::reserve(&f, f.key, &f.bearer).await;
    let earlier = Held::reserve(&f, old_key, &old_bearer).await;
    let later = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(!abandoned.quotes(&f.worker).await.is_empty());
    // Isolate heartbeat expiry from the reservation's later accounting deadline.
    let result = sqlx::query(
        "UPDATE relay_hosted.text_requests SET dispatch_wait_until=clock_timestamp()
         WHERE id=$1 AND dispatch_wait_until IS NOT NULL AND claim_by>clock_timestamp()",
    )
    .bind(abandoned.id)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(result.rows_affected(), 1);
    assert!(!earlier.quotes(&f.worker).await.is_empty());
    assert_eq!(
        later
            .claim_on(&f.worker, f.space, f.b.id, f.b.item, 1)
            .await,
        "busy"
    );
    sqlx::query("UPDATE relay_hosted.customer_keys SET revoked_at=clock_timestamp() WHERE id=$1")
        .bind(old_key)
        .execute(&f.admin)
        .await
        .unwrap();
    assert!(earlier.quotes(&f.worker).await.is_empty());
    assert_eq!(
        earlier
            .claim_on(&f.worker, f.space, f.b.id, f.b.item, 1)
            .await,
        "denied"
    );
    assert!(later.claim(&f, f.b.id, f.b.item, 1).await);
    assert_eq!(later.finish(&f.worker, "completed").await, "settled");
    assert_eq!(abandoned.finish(&f.worker, "not_sent").await, "released");
    assert_eq!(earlier.finish(&f.worker, "not_sent").await, "released");
    let attempts: i64 =
        sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_purchase_attempts")
            .fetch_one(&f.admin)
            .await
            .unwrap();
    assert_eq!(attempts, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn two_text_workers_serve_small_workspaces_under_continuous_shared_supply_load() {
    shared_supplier_load(2).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn one_text_worker_can_serve_small_workspaces_under_continuous_shared_supply_load() {
    shared_supplier_load(1).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn four_text_workers_serve_small_workspaces_under_continuous_shared_supply_load() {
    shared_supplier_load(4).await;
}

async fn shared_supplier_load(worker_count: usize) {
    use text_stream_fixture::{StreamWriter, delta, qualifier, qualify, response_event, usage};
    use tokio::{task::JoinSet, time::Instant};

    const LANES: usize = 12;
    const ROUNDS: usize = 6;
    const PROBE_INTERVAL: Duration = Duration::from_secs(2);
    let f = Fixture::new().await;
    let mut workers = Vec::new();
    let mut initial_limits = Vec::new();
    for _ in 0..worker_count {
        let worker = text_worker(&f).await;
        let origin = worker.1.strip_suffix("/v1/responses").unwrap();
        let metrics = worker_metrics_cases::scrape(&f, origin).await;
        initial_limits.push(worker_metrics_cases::request_limit(&metrics));
        workers.push(worker);
    }
    let quiet = [
        fund_quiet_workspace(&f, "load-quiet-a").await,
        fund_quiet_workspace(&f, "load-quiet-b").await,
    ];
    let mut keys = vec![f.bearer.clone()];
    for _ in 0..3 {
        keys.push(issue(&f.admin, f.scope, f.space).await.1);
    }

    qualify(&f, &qualifier(&f).await, &f.a).await;
    let (probe_sends, 0) = f.sends() else {
        panic!("fixture sent to the wrong supplier during qualification");
    };
    let stream = StreamWriter::arm(&f.a, "text/event-stream");
    stream.write(response_event("in_progress", 0, Value::Null));
    stream.write(delta(1));
    let live = submit_text(&f.http, &workers[0].1, &f.bearer, "load-stream", true)
        .timeout(Duration::from_secs(40))
        .send()
        .await
        .unwrap();
    assert_eq!(live.status(), 200);
    let stream_id = request_id(&live);

    // A stays with the stream. All other traffic contends for B.
    f.b.provider.reply_delay_ms.store(150, SeqCst);
    let warmup = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(warmup.clone());
    let first =
        tokio::spawn(submit_text(&f.http, &workers[0].1, &keys[0], "load-warmup", false).send());
    tokio::time::timeout(Duration::from_secs(3), warmup.entered.notified())
        .await
        .unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let mut traffic = JoinSet::new();
    for lane in 0..LANES {
        let http = f.http.clone();
        let db = f.admin.clone();
        let url = workers[lane % worker_count].1.clone();
        let key = keys[lane % keys.len()].clone();
        let stop = stop.clone();
        traffic.spawn(async move {
            let mut completed = 0;
            while !stop.load(SeqCst) {
                let op = format!("load-lane-{lane}-{completed}");
                load_response(&http, &db, &url, &key, &op).await;
                completed += 1;
            }
            completed
        });
    }
    wait_for_reserved(&f.admin, LANES as i64).await;
    warmup.release.notify_one();
    assert_eq!(first.await.unwrap().unwrap().status(), 200);

    let start = Instant::now();
    let mut delays = Vec::new();
    let mut sequence = 2;
    // An active long stream emits progress; an idle one has a separate deadline.
    stream.write(response_event("in_progress", sequence, Value::Null));
    tokio::time::timeout(Duration::from_secs(22), async {
        for round in 0..ROUNDS {
            tokio::time::sleep_until(start + PROBE_INTERVAL * (round as u32 + 1)).await;
            sequence += 1;
            stream.write(response_event("in_progress", sequence, Value::Null));
            let a = format!("load-quiet-a-{round}");
            let b = format!("load-quiet-b-{round}");
            let (left, right) = tokio::join!(
                load_response(
                    &f.http,
                    &f.admin,
                    &workers[round % worker_count].1,
                    &quiet[0],
                    &a
                ),
                load_response(
                    &f.http,
                    &f.admin,
                    &workers[(round + 1) % worker_count].1,
                    &quiet[1],
                    &b
                ),
            );
            delays.extend([left.1, right.1]);
            for receipt in [left.0, right.0] {
                verify_receipt(&f.admin, receipt, f.b.item, 3500, 1600, "1600").await;
            }
            assert_eq!(f.sends().0, probe_sends + 1, "the stream retains A");
            assert_eq!(
                text_late_cases::at_status(&f, stream_id).await["execution"],
                "dispatched"
            );
        }
    })
    .await
    .expect("quiet workspaces must finish while the background lanes keep submitting");

    stop.store(true, SeqCst);
    sequence += 1;
    stream.write(response_event("in_progress", sequence, Value::Null));
    let mut noisy = 0;
    while let Some(count) = traffic.join_next().await {
        let count = count.unwrap();
        assert!(count > 0, "a background lane made no progress");
        noisy += count;
    }
    stream.write(response_event(
        "completed",
        sequence + 1,
        usage(1000, 100, 20),
    ));
    assert!(
        String::from_utf8_lossy(&live.bytes().await.unwrap()).contains("event: response.completed")
    );

    // One receipt per send, with no open hold or attempt.
    let expected = noisy + ROUNDS * 2 + 2;
    let (requests, settled, attempts): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*),count(*) FILTER (WHERE closed_at IS NOT NULL
            AND execution='completed' AND accounting='settled'),
            (SELECT count(*) FROM relay_hosted.text_purchase_attempts)
         FROM relay_hosted.text_requests",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(
        (requests, settled, attempts),
        (expected as i64, expected as i64, expected as i64)
    );
    assert_eq!(f.sends(), (probe_sends + 1, expected - 1));
    let (active_ms, idle_ms, tail_ms): (i64, i64, i64) = sqlx::query_as(
        "SELECT (1000*avg(extract(epoch FROM closed_at-claimed_at)))::bigint,
                (1000*avg(extract(epoch FROM claimed_at-prev)))::bigint,
                (1000*max(extract(epoch FROM claimed_at-started_at)))::bigint
         FROM (SELECT started_at,claimed_at,closed_at,lag(closed_at) OVER (ORDER BY claimed_at) prev
               FROM relay_hosted.text_requests WHERE NOT streaming) q",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    delays.sort_unstable();
    eprintln!(
        "shared-supplier fixture ({worker_count} workers): {} ms, {noisy} continuous and {} quiet requests; mean active {active_ms} ms, idle {idle_ms} ms, max queue {tail_ms} ms; quiet median {} ms, max {} ms",
        start.elapsed().as_millis(),
        delays.len(),
        delays[delays.len() / 2].as_millis(),
        delays.last().unwrap().as_millis()
    );
    let mut reports = Vec::with_capacity(worker_count);
    let mut deferred = 0usize;
    let mut preceded = 0usize;
    let mut busy = 0usize;
    for ((_, endpoint), initial) in workers.iter().zip(initial_limits) {
        let origin = endpoint.strip_suffix("/v1/responses").unwrap();
        let metrics = worker_metrics_cases::scrape(&f, origin).await;
        assert_eq!(worker_metrics_cases::request_limit(&metrics), initial);
        for (name, value) in [
            ("deferred_quotes", &mut deferred),
            ("preceded_quotes", &mut preceded),
            ("busy_claims", &mut busy),
        ] {
            let prefix = format!("relay_hosted_text_{name}_total ");
            *value += metrics
                .lines()
                .find_map(|l| l.strip_prefix(&prefix))
                .unwrap()
                .parse::<usize>()
                .unwrap();
        }
        reports.push(metrics);
    }
    eprintln!("heartbeat-only checks: {deferred}; yielded: {preceded}; busy claims: {busy}");
    let queue_seconds = routing_histograms::check(&reports, expected);
    assert!(queue_seconds > 0.0);
}

async fn load_response(
    http: &reqwest::Client,
    db: &PgPool,
    url: &str,
    bearer: &str,
    op: &str,
) -> (Uuid, Duration) {
    let start = tokio::time::Instant::now();
    let response = match submit_text(http, url, bearer, op, false).send().await {
        Ok(response) => response,
        Err(error) => {
            let elapsed = start.elapsed();
            let counts = sqlx::query_as::<_, (String, i64, i64)>(
                "SELECT execution, count(*), count(*) FILTER (WHERE dispatch_wait_until>now())
                 FROM relay_hosted.text_requests WHERE closed_at IS NULL GROUP BY execution",
            )
            .fetch_all(db);
            let open = tokio::time::timeout(Duration::from_millis(250), counts)
                .await
                .ok()
                .and_then(Result::ok);
            panic!(
                "{op} after {elapsed:?}: {error:?}; open requests (state, total, waiting): {open:?}"
            );
        }
    };
    assert_eq!(response.status(), 200, "{op}");
    let id = request_id(&response);
    assert_eq!(
        response.json::<Value>().await.unwrap()["status"],
        "completed"
    );
    (id, start.elapsed())
}

pub(super) fn submit_text(
    http: &reqwest::Client,
    url: &str,
    bearer: &str,
    op: &str,
    stream: bool,
) -> reqwest::RequestBuilder {
    http.post(url).bearer_auth(bearer).header("idempotency-key", op).json(
        &json!({"model":MODEL,"input":"x".repeat(1000),"max_output_tokens":100,"stream":stream}),
    )
}

async fn text_workers(f: &Fixture) -> [(support::Process, String); 2] {
    [text_worker(f).await, text_worker(f).await]
}

pub(super) async fn text_worker(f: &Fixture) -> (support::Process, String) {
    start_text_worker(f, include_str!("../../config.example.toml")).await
}

pub(super) async fn start_text_worker(f: &Fixture, config: &str) -> (support::Process, String) {
    start_worker_with_link(f, config, None).await
}

pub(super) async fn start_worker_with_link(
    f: &Fixture,
    config: &str,
    link: Option<&std::path::Path>,
) -> (support::Process, String) {
    let c = &f._cluster;
    let cfg = c.temp.path().join("text-worker.toml");
    fs::write(&cfg, config).unwrap();
    let bind = format!("127.0.0.1:{}", support::port());
    let url = format!("http://{bind}/v1/responses");
    let mut command = c.cli("route_worker", &cfg);
    command.env_remove("ZENITH_RELAY_HOSTED_ACCOUNT_LINK_DIR");
    if let Some(path) = link {
        command.env("ZENITH_RELAY_HOSTED_ACCOUNT_LINK_DIR", path);
    }
    let mut child = support::Process(
        command
            .args(["serve-text", "--bind", &bind, "--vault-dir"])
            .arg(c.temp.path().join("vault"))
            .env(
                "ZENITH_RELAY_HOSTED_VAULT_KEY_FILE",
                c.temp.path().join("vault-key"),
            )
            .env(
                "ZENITH_RELAY_HOSTED_VAULT_DATABASE_URL_FILE",
                c.role_file("route_vault"),
            )
            .spawn()
            .unwrap(),
    );
    ready_text(&f.http, &mut child, &url).await;
    (child, url)
}

async fn ready_text(http: &reqwest::Client, child: &mut support::Process, url: &str) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "text worker exited before readiness"
            );
            if http.post(url).send().await.is_ok_and(|r| r.status() == 401) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("text worker readiness");
}

pub(super) async fn fund_workspace(f: &Fixture, invoice: &str) -> (Uuid, String) {
    let (workspace, _, bearer) = fund_workspace_with_key(f, invoice).await;
    (workspace, bearer)
}

pub(super) async fn fund_workspace_with_key(f: &Fixture, invoice: &str) -> (Uuid, Uuid, String) {
    let (workspace, _) = customer_reader::add_workspace(f).await;
    let (key, bearer) = issue(&f.admin, f.scope, workspace).await;
    payment::invoice(&f.admin, workspace, f.merchant.binding, invoice, CREDIT).await;
    reconcile_paid(&f.pay, &f.merchant, &f.merchant.paid(invoice, invoice))
        .await
        .unwrap();
    (workspace, key, bearer)
}

async fn fund_quiet_workspace(f: &Fixture, invoice: &str) -> String {
    fund_workspace(f, invoice).await.1
}

async fn stock_spare_source(f: &Fixture) -> Source {
    let spare = Source::new().await;
    f.vault
        .put(spare.id, Purpose::Provider, 0, b"fixture-supplier")
        .await
        .unwrap();
    stock(
        &f.admin,
        f.scope,
        &spare,
        spare.item,
        MODEL,
        1000,
        ["3", ".4", "5"],
    )
    .await;
    spare
}

async fn wait_for_reserved(db: &PgPool, expected: i64) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM relay_hosted.text_requests WHERE execution='reserved'",
            )
            .fetch_one(db)
            .await
            .unwrap();
            if count == expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("all requests entered the reserved queue");
}
