use super::*;

async fn configure(f: &Fixture, source: Uuid, ceiling: i32) {
    sqlx::query("SELECT relay_hosted.configure_text_api_window($1,$2)")
        .bind(source)
        .bind(ceiling)
        .execute(&f.admin)
        .await
        .unwrap();
}

// For boundary tests only. The ramp test below uses real, funded completions.
async fn warm(f: &Fixture, source: Uuid) {
    sqlx::query("UPDATE relay_hosted.text_api_windows SET slots=ceiling WHERE source_id=$1")
        .bind(source)
        .execute(&f.admin)
        .await
        .unwrap();
}

async fn slots(f: &Fixture) -> i32 {
    sqlx::query_scalar("SELECT relay_hosted.text_api_slots($1)")
        .bind(f.b.id)
        .fetch_one(&f.admin)
        .await
        .unwrap()
}

#[cfg(feature = "statement-metrics-tests")]
pub(crate) async fn preset_api_width(f: &Fixture, width: i32) {
    configure(f, f.b.id, width).await;
    if width > 1 {
        warm(f, f.b.id).await;
    }
    assert_eq!(slots(f).await, width);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn only_current_api_credentials_can_widen_and_a_cooldown_reduces_the_window() {
    let f = Fixture::new().await;
    routing_cases::seed_account_binding(&f).await;
    for (source, limit) in [(f.a.id, 2), (f.b.id, 0), (f.b.id, 33)] {
        assert!(
            sqlx::query("SELECT relay_hosted.configure_text_api_window($1,$2)")
                .bind(source)
                .bind(limit)
                .execute(&f.admin)
                .await
                .is_err()
        );
    }
    configure(&f, f.b.id, 8).await;
    warm(&f, f.b.id).await;
    assert_eq!(slots(&f).await, 8);
    sqlx::query(
        "INSERT INTO relay_hosted.text_route_waits VALUES($1,$2,now()+interval '1 minute')",
    )
    .bind(f.b.id)
    .bind(MODEL)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(slots(&f).await, 4);
    for change in [
        "UPDATE relay_hosted.text_api_windows SET provider_revision=provider_revision+1 WHERE source_id=$1",
        "UPDATE relay_hosted.text_api_windows SET proxy_revision=proxy_revision+1 WHERE source_id=$1",
    ] {
        sqlx::query(change)
            .bind(f.b.id)
            .execute(&f.admin)
            .await
            .unwrap();
        assert_eq!(slots(&f).await, 1);
        configure(&f, f.b.id, 8).await;
        assert_eq!(slots(&f).await, 1);
        warm(&f, f.b.id).await;
        assert_eq!(slots(&f).await, 8);
    }
    configure(&f, f.b.id, 1).await;
    assert_eq!(slots(&f).await, 1);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn window_grows_on_funded_demand_and_old_success_cannot_undo_backoff() {
    let f = Fixture::new().await;
    assert!(
        sqlx::query("SELECT relay_hosted.configure_text_api_window($1,4)")
            .bind(f.b.id)
            .execute(&f.worker)
            .await
            .is_err()
    );
    configure(&f, f.b.id, 4).await;
    for n in 0..5 {
        let running = Held::reserve(&f, f.key, &f.bearer).await;
        assert!(running.claim(&f, f.b.id, f.b.item, 1).await);
        let queued = Held::reserve(&f, f.key, &f.bearer).await;
        if n != 0 {
            assert_eq!(queued.quotes(&f.worker).await.len(), 2);
        }
        running.finish(&f.worker, "completed").await;
        verify_receipt(&f.admin, running.id, f.b.item, 3500, 1600, "1600").await;
        assert_eq!(queued.finish(&f.worker, "not_sent").await, "released");
        assert_eq!(slots(&f).await, if n == 4 { 2 } else { 1 });
    }
    let first = Held::reserve(&f, f.key, &f.bearer).await;
    let sibling = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(first.claim(&f, f.b.id, f.b.item, 1).await);
    assert!(source_busy(&f, f.b.id).await);
    assert!(sibling.claim(&f, f.b.id, f.b.item, 1).await);
    sqlx::query("SELECT relay_hosted.record_supplier_failure($1,$2,$3,503)")
        .bind(first.offer)
        .bind(first.id)
        .bind(first.attempt)
        .execute(&f.worker)
        .await
        .unwrap();
    sibling.finish(&f.worker, "completed").await;
    assert_eq!(routing_cases::supplier_failures(&f, f.b.item).await, 1);
    assert_eq!(slots(&f).await, 1);
    assert_eq!(first.finish(&f.worker, "unknown").await, "pending");
    let trial = Held::reserve(&f, f.key, &f.bearer).await;
    assert_eq!(
        trial
            .claim_on(&f.worker, f.space, f.b.id, f.b.item, 1)
            .await,
        "busy"
    );
    first.finish(&f.worker, "completed").await;
    assert!(trial.claim(&f, f.b.id, f.b.item, 1).await);
    trial.finish(&f.worker, "completed").await;
    assert_eq!(routing_cases::supplier_failures(&f, f.b.item).await, 0);
    assert_eq!(slots(&f).await, 1);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn comparable_slow_completions_pause_growth_without_blocking_or_refunding() {
    let f = Fixture::new().await;
    configure(&f, f.b.id, 4).await;
    let state = || {
        sqlx::query_as::<_, (i32, i32, bool)>(
            "SELECT successes::int,cardinality(samples),coalesce(growth_after>now(),false)
             FROM relay_hosted.text_api_windows WHERE source_id=$1",
        )
        .bind(f.b.id)
        .fetch_one(&f.admin)
    };
    for (slow, output, expected) in [
        (false, 100, (1, 1, false)),
        (false, 100, (2, 2, false)),
        (true, 20, (3, 3, false)),  // different output band
        (true, 100, (0, 3, true)),  // would otherwise open the second slot
        (false, 100, (0, 3, true)), // a fast reply cannot override the pause
    ] {
        let running = Held::reserve(&f, f.key, &f.bearer).await;
        assert!(running.claim(&f, f.b.id, f.b.item, 1).await);
        if slow {
            // Delay only the synthetic supplier. Start the competing
            // heartbeat afterwards so it cannot expire during the delay.
            let ms: i64 = sqlx::query_scalar(
                "SELECT ceil(2000*extract(epoch FROM min(s.elapsed)))::bigint
                 FROM relay_hosted.text_api_windows w,unnest(w.samples) s WHERE w.source_id=$1",
            )
            .bind(f.b.id)
            .fetch_one(&f.admin)
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(ms as u64 + 50)).await;
        }
        let queued = Held::reserve(&f, f.key, &f.bearer).await;
        assert_eq!(queued.quotes(&f.worker).await.len(), 2);
        let attempt = running.attempt();
        assert!(
            attempt
                .capture(&f.worker, "completed", [Some(1000), Some(0), Some(output)])
                .await
        );
        assert_eq!(attempt.reconcile(&f.worker, "deadline").await, "settled");
        assert_eq!(queued.finish(&f.worker, "not_sent").await, "released");
        assert_eq!(slots(&f).await, 1);
        assert_eq!(state().await.unwrap(), expected);
    }
    assert_eq!(routing_cases::supplier_failures(&f, f.b.item).await, 0);
    payment::assert_wallet(&f.admin, f.space, CREDIT - 4 * 3500 - 3100, 21).await;
    configure(&f, f.b.id, 4).await;
    assert_eq!(state().await.unwrap(), (0, 0, false));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn workspace_policy_is_shared_across_workers_and_lowering_drains() {
    let f = Fixture::new().await;
    let peer = db::connect(&fixture_config(), &f._cluster.dsn("route_worker"))
        .await
        .unwrap();
    let (key, bearer) = issue(&f.admin, f.scope, f.space).await;
    let a = Held::reserve(&f, f.key, &f.bearer).await;
    let b = Held::reserve(&f, key, &bearer).await;
    let c = Held::reserve(&f, key, &bearer).await;
    assert!(a.claim(&f, f.a.id, f.a.item, 1).await);
    assert_eq!(
        b.claim_on(&peer, f.space, f.b.id, f.b.item, 1).await,
        "claimed"
    );
    sqlx::query("INSERT INTO relay_hosted.text_workspace_dispatch_limits VALUES ($1,1)")
        .bind(f.space)
        .execute(&f.admin)
        .await
        .unwrap();
    a.finish(&f.worker, "completed").await;
    assert_eq!(
        c.claim_on(&f.worker, f.space, f.a.id, f.a.item, 1).await,
        "busy"
    );
    b.finish(&peer, "completed").await;
    assert!(c.claim(&f, f.a.id, f.a.item, 1).await);
    c.finish(&f.worker, "completed").await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3 * 3500, 7).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "local two-worker concurrency matrix, not an RPS benchmark"]
async fn funded_api_width_matrix() {
    let f = Fixture::new().await;
    let [(_left, left), (_right, right)] = text_workers(&f).await;
    let mut customers = vec![(f.space, f.bearer.clone())];
    for n in 1..34 {
        customers.push(fund_workspace(&f, &format!("width-{n}")).await);
    }
    let mut counts = [0_i64; 34];
    for width in [2_usize, 4, 8, 16, 32] {
        let barrier = Arc::new(tokio::sync::Semaphore::new(0));
        let before = f.sends();
        for source in [&f.a, &f.b] {
            configure(&f, source.id, (width / 2) as i32).await;
            warm(&f, source.id).await;
            *source.provider.reply_barrier.lock().unwrap() = Some(barrier.clone());
        }
        let mut jobs = Vec::new();
        for (n, (_, bearer)) in customers.iter().take(width + 2).enumerate() {
            counts[n] += 1;
            let url = if n % 2 == 0 { &left } else { &right };
            let req = submit_text(&f.http, url, bearer, &format!("matrix-{width}-{n}"), false)
                .timeout(Duration::from_secs(28));
            jobs.push(tokio::spawn(req.send()));
        }
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let (a, b) = f.sends();
                assert!(a - before.0 <= width / 2 && b - before.1 <= width / 2);
                if a + b - before.0 - before.1 == width {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("two executors must fill the approved slots");
        wait_for_reserved(&f.admin, 2).await;
        let active: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM relay_hosted.text_requests WHERE closed_at IS NULL AND execution='dispatched'"
        )
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(active, width as i64);
        barrier.add_permits(width + 2);
        for job in jobs {
            let response = job.await.unwrap().unwrap();
            assert_eq!(response.status(), 200);
            let id = request_id(&response);
            let item: Uuid = sqlx::query_scalar(
                "SELECT item FROM relay_hosted.text_purchase_attempts
                JOIN relay_hosted.text_requests USING(attempt_id) WHERE id=$1",
            )
            .bind(id)
            .fetch_one(&f.admin)
            .await
            .unwrap();
            assert!(item == f.a.item || item == f.b.item);
            let cost = if item == f.a.item { 2300 } else { 1600 };
            verify_receipt(&f.admin, id, item, 3500, cost, &cost.to_string()).await;
        }
        let (a, b) = f.sends();
        assert_eq!(a + b - before.0 - before.1, width + 2);
        println!(
            "matrix workers=2 running={width} queued=2 settled={}",
            width + 2
        );
    }
    for ((space, _), n) in customers.into_iter().zip(counts) {
        payment::assert_wallet(&f.admin, space, CREDIT - 3500 * n, 1 + 2 * n).await;
    }
}
