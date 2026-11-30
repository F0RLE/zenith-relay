use super::*;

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
        ["2", ".50", "3"],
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

    let f = Fixture::new().await;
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
    verify_receipt(&f.admin, quiet_id, spare.item, 3500, 4900, "4900").await;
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
        ["2", ".50", "3"],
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
    let wait_for_accounting = async |request: Uuid| {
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
    };
    wait_for_accounting(ready.request).await;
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
    wait_for_accounting(blocked.request).await;
    assert_eq!(
        text_late_cases::at_status(&f, blocked.request).await["basis"],
        "provider_partial"
    );
    assert_eq!(f.sends(), (0, 1));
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
    use text_stream_fixture::{StreamWriter, delta, qualifier, qualify, response_event, usage};
    use tokio::{task::JoinSet, time::Instant};

    const LANES: usize = 12;
    const ROUNDS: usize = 6;
    const PROBE_INTERVAL: Duration = Duration::from_secs(2);
    let f = Fixture::new().await;
    sqlx::query("ALTER DATABASE postgres SET track_functions='all'")
        .execute(&f.admin)
        .await
        .unwrap();
    let workers = text_workers(&f).await;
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

    // A stays with the stream. All other traffic on both workers contends for B.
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
        let url = workers[lane % 2].1.clone();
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
                load_response(&f.http, &f.admin, &workers[round % 2].1, &quiet[0], &a),
                load_response(
                    &f.http,
                    &f.admin,
                    &workers[(round + 1) % 2].1,
                    &quiet[1],
                    &b
                ),
            );
            eprintln!("shared-supplier probe {round}: {:?}, {:?}", left.1, right.1);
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

    // The two workers leave one receipt per send, with no open hold or attempt.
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
    delays.sort_unstable();
    eprintln!(
        "shared-supplier fixture: {} ms, {noisy} continuous and {} quiet requests; quiet median {} ms, max {} ms",
        start.elapsed().as_millis(),
        delays.len(),
        delays[delays.len() / 2].as_millis(),
        delays.last().unwrap().as_millis()
    );
    report_dispatch_profile(&f.admin).await;
}

async fn report_dispatch_profile(db: &PgPool) {
    let stats = sqlx::query_as::<_, (String, i64, i64, i64)>(
        "SELECT funcname,calls,total_time::bigint,self_time::bigint
         FROM pg_stat_user_functions WHERE schemaname='relay_hosted' AND calls>0
         ORDER BY self_time DESC LIMIT 20",
    )
    .fetch_all(db);
    let timing = sqlx::query_as::<_, (i64, Option<i64>, Option<i64>)>(
        "SELECT count(*), avg(extract(epoch FROM claimed_at-started_at)*1000)::bigint,
            avg(extract(epoch FROM closed_at-claimed_at)*1000)::bigint
         FROM relay_hosted.text_requests WHERE NOT streaming AND closed_at IS NOT NULL",
    )
    .fetch_one(db);
    if let Ok((stats, timing)) = tokio::time::timeout(Duration::from_millis(500), async {
        tokio::join!(stats, timing)
    })
    .await
    {
        eprintln!(
            "fixture DB (function, calls, total ms, self ms): {:?}",
            stats.ok()
        );
        eprintln!(
            "fixture JSON (completed, queue ms, active ms): {:?}",
            timing.ok()
        );
    }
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
            static PROFILE_REPORTED: AtomicBool = AtomicBool::new(false);
            if !PROFILE_REPORTED.swap(true, SeqCst) {
                report_dispatch_profile(db).await;
            }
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

fn submit_text(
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

async fn text_worker(f: &Fixture) -> (support::Process, String) {
    start_text_worker(f, include_str!("../../config.example.toml")).await
}

pub(super) async fn start_text_worker(f: &Fixture, config: &str) -> (support::Process, String) {
    let c = &f._cluster;
    let cfg = c.temp.path().join("text-worker.toml");
    fs::write(&cfg, config).unwrap();
    let bind = format!("127.0.0.1:{}", support::port());
    let url = format!("http://{bind}/v1/responses");
    let mut child = support::Process(
        c.cli("route_worker", &cfg)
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
    let (workspace, _) = customer_reader::add_workspace(f).await;
    let (_, bearer) = issue(&f.admin, f.scope, workspace).await;
    payment::invoice(&f.admin, workspace, f.merchant.binding, invoice, CREDIT).await;
    reconcile_paid(&f.pay, &f.merchant, &f.merchant.paid(invoice, invoice))
        .await
        .unwrap();
    (workspace, bearer)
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
        ["4", "1", "9"],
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
