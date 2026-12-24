use super::{partial_text::PartialText, workspace_dispatch_cases::fund_workspace, *};
use zenith_relay_hosted::operations::Reconciliation;

mod continuous;
mod upgrade;

// Seed the same persisted cut as the late-usage tests, never increasing the
// number of open requests per workspace beyond the admission ceiling.
async fn backlog(f: &Fixture, mut count: i64) -> Vec<(Uuid, i64)> {
    let mut customers = Vec::new();
    while count > 0 {
        let size = count.min(20);
        let invoice = format!("recovery-{}", customers.len());
        let (space, _) = fund_workspace(f, &invoice).await;
        let key = sqlx::query_scalar(
            "SELECT id FROM relay_hosted.customer_keys WHERE workspace_id=$1 ORDER BY id LIMIT 1",
        )
        .bind(space)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        for _ in 0..size {
            PartialText {
                key,
                offer: f.offer,
                item: f.b.item,
                rate_revision: 1,
                claimed_at: "2024-01-01 12:00:00+00".into(),
                input_bound: 1000,
                output_bound: 100,
                observed_output: 100,
            }
            .seed(&f.admin)
            .await;
        }
        customers.push((space, size));
        count -= size;
    }
    customers
}

async fn small_customer(f: &Fixture) -> Uuid {
    text_late_cases::expired(f, "2024-02-29 23:59:30+00")
        .await
        .request
}

async fn pending(f: &Fixture) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_requests WHERE closed_at IS NULL")
        .fetch_one(&f.admin)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn thirty_two_failing_holds_cannot_starve_the_next_customer() {
    let f = Fixture::new().await;
    let customers = backlog(&f, 32).await;
    let quiet = small_customer(&f).await;
    sqlx::raw_sql(
        "CREATE FUNCTION stop_close() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'fixture accounting failure'; END $$;
         CREATE TRIGGER stop_close BEFORE UPDATE OF closed_at ON relay_hosted.text_requests
         FOR EACH ROW WHEN (OLD.claimed_at < '2024-02-01 00:00:00+00') EXECUTE FUNCTION stop_close()",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    let mut worker = Reconciliation::new(&f.worker);
    assert!(worker.run().await.is_err());
    assert!(worker.run().await.is_err());
    assert_eq!(pending(&f).await, 32, "the 33rd request must be closed");
    assert_eq!(
        text_late_cases::at_status(&f, quiet).await["charge_micro_usd"],
        "500"
    );
    payment::assert_wallet(&f.admin, f.space, CREDIT - 500, 3).await;
    for (space, count) in customers {
        let held = 3500 * count;
        payment::assert_wallet_with_holds(&f.admin, space, CREDIT - held, held, 1 + count).await;
    }
    let metrics = worker_metrics_cases::samples(&f, &f.server).await;
    assert!(metrics.contains(&"relay_hosted_recovery_outstanding 32".to_owned()));
    assert!(metrics.contains(&"relay_hosted_recovery_blocked 32".to_owned()));
    assert_eq!(worker.run().await.unwrap(), 0);
    // Advance the retry clock without changing the original financial dates.
    for (failures, seconds) in [(1_i16, 2), (2, 4), (3, 8), (4, 16), (5, 300)] {
        let matching: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM relay_hosted.text_recovery_leases
             WHERE failures=$1 AND token IS NULL AND next_at>statement_timestamp()
             AND next_at BETWEEN statement_timestamp()+($2-2)*interval '1 second'
                             AND statement_timestamp()+$2*interval '1 second'",
        )
        .bind(failures)
        .bind(seconds)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(matching, 32);
        if failures == 5 {
            let metrics = worker_metrics_cases::samples(&f, &f.server).await;
            assert!(metrics.contains(&"relay_hosted_recovery_quarantined 32".to_owned()));
            sqlx::query("DROP TRIGGER stop_close ON relay_hosted.text_requests")
                .execute(&f.admin)
                .await
                .unwrap();
        }
        sqlx::query(
            "UPDATE relay_hosted.text_recovery_leases SET next_at=now()-interval '1 second'",
        )
        .execute(&f.admin)
        .await
        .unwrap();
        if failures < 5 {
            assert!(worker.run().await.is_err());
        }
    }
    assert_eq!(worker.run().await.unwrap(), 32);
    assert_eq!(worker.run().await.unwrap(), 0);
    assert_eq!(pending(&f).await, 0);
    payment::assert_wallet(&f.admin, f.space, CREDIT - 500, 3).await;
    assert_eq!(f.sends(), (0, 0));
}

// Only expired partial observations are seeded here. Compare the monitor
// with the actual cutoffs at the same database instant, even on a second boundary.
async fn check_backlog(f: &Fixture, remaining: usize) -> i64 {
    let (open, age, outstanding, blocked, quarantined, oldest): (i64, i64, i64, i64, i64, i64) =
        sqlx::query_as(
            "SELECT q.*,m.* FROM (
                 SELECT count(*),coalesce(floor(extract(epoch FROM
                     statement_timestamp()-min(close_by)))::bigint,0)
                 FROM relay_hosted.text_requests WHERE closed_at IS NULL
             ) q CROSS JOIN relay_hosted.monitor_text_recovery() m",
        )
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(open, remaining as i64);
    assert_eq!(
        (outstanding, blocked, quarantined, oldest),
        (open, 0, 0, age)
    );
    assert_eq!(oldest > 0, remaining > 0);
    oldest
}

#[tokio::test]
#[ignore = "synthetic 1000-request backlog on disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn thousand_holds_with_one_and_two_recovery_workers() {
    for workers in [1, 2] {
        let f = Fixture::new().await;
        let customers = backlog(&f, 999).await;
        let quiet = small_customer(&f).await;
        let second = db::connect(&fixture_config(), &f._cluster.dsn("route_worker"))
            .await
            .unwrap();
        let mut rounds = 0;
        let mut quiet_round = None;
        let mut attempts = 0;
        let initial_age = check_backlog(&f, 1000).await;
        let mut oldest = initial_age;
        let started = std::time::Instant::now();
        while attempts < 1000 {
            rounds += 1;
            assert!(rounds <= 100, "reconciliation stopped making progress");
            let closed = if workers == 1 {
                inference::reconcile_due(&f.worker).await.unwrap()
            } else {
                let (a, b) = tokio::try_join!(
                    inference::reconcile_due(&f.worker),
                    inference::reconcile_due(&second)
                )
                .unwrap();
                a + b
            };
            assert!(closed > 0 && closed <= 1000 - attempts);
            attempts += closed;
            oldest = check_backlog(&f, 1000 - attempts).await;
            if quiet_round.is_none()
                && sqlx::query_scalar::<_, bool>(
                    "SELECT closed_at IS NOT NULL FROM relay_hosted.text_requests WHERE id=$1",
                )
                .bind(quiet)
                .fetch_one(&f.admin)
                .await
                .unwrap()
            {
                quiet_round = Some(rounds);
            }
        }
        let elapsed = started.elapsed();
        eprintln!(
            "recovery: workers={workers} elapsed={elapsed:?} rounds={rounds} attempts={attempts} \
             closed_per_second={:.2} synthetic_oldest_seconds={initial_age}->{oldest} \
             small_customer_round={quiet_round:?}",
            attempts as f64 / elapsed.as_secs_f64()
        );
        assert_eq!(attempts, 1000);
        assert!(matches!(quiet_round, Some(1 | 2)));
        assert!(rounds <= if workers == 1 { 32 } else { 18 });
        for (space, count) in customers {
            payment::assert_wallet(&f.admin, space, CREDIT - 500 * count, 1 + 2 * count).await;
        }
        payment::assert_wallet(&f.admin, f.space, CREDIT - 500, 3).await;
        assert_eq!(f.sends(), (0, 0));
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn stopped_reconciler_loses_its_claim_and_cannot_write_after_takeover() {
    let f = Fixture::new().await;
    let id = small_customer(&f).await;
    // Pause the actual CLI in its second transaction. The command's normal
    // statement timeout aborts this transaction even after the client exits.
    sqlx::raw_sql(
        "CREATE FUNCTION slow_close() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN PERFORM pg_sleep(10); RETURN NEW; END $$;
         CREATE TRIGGER slow_close BEFORE UPDATE OF closed_at ON relay_hosted.text_requests
            FOR EACH ROW EXECUTE FUNCTION slow_close()",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    let cfg = f._cluster.temp.path().join("recovery.toml");
    fs::write(&cfg, include_str!("../../config.example.toml")).unwrap();
    let mut process = support::Process(
        f._cluster
            .cli("route_worker", &cfg)
            .arg("reconcile-text")
            .spawn()
            .unwrap(),
    );
    let lost: Uuid = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            assert!(process.0.try_wait().unwrap().is_none());
            if let Some(token) = sqlx::query_scalar(
                "SELECT token FROM relay_hosted.text_recovery_leases WHERE request_id=$1
                 AND EXISTS (SELECT FROM pg_stat_activity WHERE usename='route_worker'
                     AND wait_event='PgSleep' AND query LIKE '%finish_text_recovery%')",
            )
            .bind(id)
            .fetch_optional(&f.admin)
            .await
            .unwrap()
            {
                break token;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("background recovery transaction reached the settlement barrier");
    process.0.kill().unwrap();
    assert!(!process.0.wait().unwrap().success());
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 0);
    sqlx::query("DROP TRIGGER slow_close ON relay_hosted.text_requests")
        .execute(&f.admin)
        .await
        .unwrap();
    payment::assert_wallet_with_holds(&f.admin, f.space, CREDIT - 3500, 3500, 2).await;
    let second = db::connect(&fixture_config(), &f._cluster.dsn("route_worker"))
        .await
        .unwrap();
    let (request, current): (Uuid, Uuid) = tokio::time::timeout(Duration::from_secs(18), async {
        loop {
            if let Some(lease) = sqlx::query_as("SELECT * FROM relay_hosted.claim_text_recovery()")
                .fetch_optional(&second)
                .await
                .unwrap()
            {
                break lease;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("expired recovery lease");
    assert_eq!(id, request);
    assert_ne!(lost, current);
    let finish = |version: Uuid| {
        sqlx::query_scalar::<_, String>("SELECT relay_hosted.finish_text_recovery($1,$2)")
            .bind(id)
            .bind(version)
            .fetch_one(&second)
    };
    assert_eq!(finish(lost).await.unwrap(), "stale");
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT relay_hosted.defer_text_recovery($1,$2)")
            .bind(id)
            .bind(lost)
            .fetch_one(&f.worker)
            .await
            .unwrap()
    );
    assert_eq!(pending(&f).await, 1);
    assert_eq!(finish(current).await.unwrap(), "settled");
    assert_eq!(finish(lost).await.unwrap(), "stale");
    assert_eq!(finish(current).await.unwrap(), "stale");
    payment::assert_wallet(&f.admin, f.space, CREDIT - 500, 3).await;
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn purge_failure_does_not_hide_settlement_or_duplicate_a_late_credit() {
    let f = Fixture::new().await;
    let attempt = text_late_cases::expired(&f, "2024-02-29 23:59:30+00").await;
    sqlx::query(
        "REVOKE EXECUTE ON FUNCTION relay_hosted.purge_text_route_hints() FROM route_worker",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 1);
    let original = text_late_cases::at_status(&f, attempt.request).await;
    assert_eq!(original["charge_micro_usd"], "500");
    for _ in 0..2 {
        assert!(
            attempt
                .capture(&f.worker, "incomplete", [Some(0), None, Some(80)])
                .await
        );
    }
    let (a, b) = tokio::try_join!(
        inference::reconcile_due(&f.worker),
        inference::reconcile_due(&f.worker)
    )
    .unwrap();
    assert_eq!(a + b, 1);
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 0);
    let receipt = text_late_cases::at_status(&f, attempt.request).await;
    assert_eq!(receipt["charge_micro_usd"], "500");
    assert_eq!(receipt["credit"]["amount_micro_usd"], "100");
    payment::assert_wallet(&f.admin, f.space, CREDIT - 400, 4).await;
    assert_eq!(f.sends(), (0, 0));
}
