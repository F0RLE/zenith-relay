use super::{partial_text::PartialText, *};
use tokio::time::{Instant, timeout};
use zenith_relay_hosted::{auth::Admin, http, operations::Reconciliation, transfers};

#[cfg(all(feature = "storage-fixture-tests", any(target_os = "linux", windows)))]
mod disk;

const READY: &str = "relay_hosted_storage_ready 1";
const UNREADY: &str = "relay_hosted_storage_ready 0";
const IDLE: &str = "relay_hosted_text_requests_active 0";
const LIMIT: &str = "relay_hosted_text_request_limit ";

pub(super) fn request_limit(metrics: &str) -> usize {
    let value = metrics
        .lines()
        .find_map(|line| line.strip_prefix(LIMIT))
        .unwrap()
        .parse::<usize>()
        .unwrap();
    assert!(value <= 1024);
    value
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn http_admission_ends_at_the_claim_not_the_reply_or_replay() {
    let f = Fixture::new().await;
    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let send = || f.submit("observe-admission", 1000, 100).send();
    let pending = tokio::spawn(send());
    timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    let observed = async || {
        samples(&f, &f.server)
            .await
            .into_iter()
            .filter(|line| {
                line.contains("stage=\"http_admission") || line.contains("stage=\"terminal_")
            })
            .collect::<Vec<_>>()
    };
    let before_reply = observed().await;
    assert!(!pending.is_finished());
    for stage in ["http_admission", "http_admission_active"] {
        let count = format!("relay_hosted_text_routing_seconds_count{{stage=\"{stage}\"}} 1");
        assert!(before_reply.contains(&count), "{count}");
    }
    gate.release.notify_one();
    let response = pending.await.unwrap().unwrap();
    f.verify_purchase(response, f.b.item, 3500, 1600, "1600")
        .await;
    let after_reply = observed().await;
    for stage in [
        "terminal_capture",
        "terminal_checkout",
        "terminal_reconcile",
    ] {
        let key = format!("relay_hosted_text_routing_seconds_count{{stage=\"{stage}\"}}");
        assert!(before_reply.contains(&format!("{key} 0")));
        assert!(after_reply.contains(&format!("{key} 1")));
    }
    let admission = |lines: &[String]| {
        lines
            .iter()
            .filter(|line| line.contains("stage=\"http_admission"))
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(admission(&after_reply), admission(&before_reply));
    assert_eq!(send().await.unwrap().status(), 409);
    assert_eq!(observed().await, after_reply);
    assert_eq!(f.sends(), (0, 1));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn live_admission_backs_off_and_recovers_without_a_provider_probe() {
    let f = Fixture::new().await;
    let limit = async || request_limit(&scrape(&f, &f.server.url).await);
    let initial = limit().await;
    assert!(initial > 1);
    let mut connections = Vec::new();
    for _ in 0..f.worker.options().get_max_connections() {
        connections.push(f.worker.acquire().await.unwrap());
    }
    tokio::time::sleep(Duration::from_millis(4400)).await;
    drop(connections);
    let low = limit().await;
    assert!(
        low <= initial.div_ceil(2),
        "full database pool: {initial} -> {low}"
    );
    timeout(Duration::from_secs(12), async {
        while limit().await <= low {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(f.sends(), (0, 0));
}

pub(super) async fn samples(f: &Fixture, server: &Listener) -> Vec<String> {
    let mut lines: Vec<String> = scrape(f, &server.url)
        .await
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(str::to_owned)
        .collect();
    // Only the text listener samples its vault filesystem. The optional
    // gauge must not change the layout of the settlement series below.
    const SPACE: &str = "relay_hosted_disk_used_percent ";
    #[cfg(not(any(target_os = "linux", windows)))]
    assert!(!lines.iter().any(|line| line.starts_with(SPACE)));
    #[cfg(any(target_os = "linux", windows))]
    if let Some(index) = lines.iter().position(|line| line.starts_with(SPACE)) {
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("relay_hosted_text_request_limit "))
        );
        let pct: u8 = lines.remove(index)[SPACE.len()..].parse().unwrap();
        assert!(pct <= 100);
    }
    if lines
        .iter()
        .any(|line| line.starts_with("relay_hosted_text_requests_active "))
    {
        let take = |lines: &mut Vec<String>, name: &str| -> usize {
            let prefix = format!("relay_hosted_text_{name} ");
            let index = lines
                .iter()
                .position(|line| line.starts_with(&prefix))
                .unwrap();
            lines.remove(index)[prefix.len()..].parse().unwrap()
        };
        let working = take(&mut lines, "working");
        let waiting = take(&mut lines, "waiting");
        assert!(take(&mut lines, "optional_writes_paused") <= 1);
        for reason in ["paused", "queue", "unconfirmed"] {
            take(
                &mut lines,
                &format!("optional_incomplete_total{{reason=\"{reason}\"}}"),
            );
        }
        let window = request_limit(&lines.join("\n"));
        assert!(take(&mut lines, "auth_pending") <= 1024);
        assert!(lines.contains(&format!(
            "relay_hosted_text_requests_active {}",
            working + waiting
        )));
        let queue = take(&mut lines, "queue_limit");
        assert!(take(&mut lines, "queue_credit") <= queue && queue <= (2 * window).min(1024));
        assert!((1..=1024 << 20).contains(&take(&mut lines, "queue_limit_bytes")));
        for name in [
            "workspace_limit",
            "image_limit",
            "count_limit",
            "auth_limit",
        ] {
            assert!(take(&mut lines, name) <= window);
        }
    }
    lines
}

pub(super) async fn get_metrics(f: &Fixture, origin: &str) -> reqwest::Result<reqwest::Response> {
    f.http.get(format!("{origin}/metrics")).send().await
}

pub(super) async fn scrape(f: &Fixture, origin: &str) -> String {
    let reply = get_metrics(f, origin).await.unwrap();
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.headers()["cache-control"], "no-store");
    assert_eq!(
        reply.headers()["content-type"],
        "text/plain; version=0.0.4; charset=utf-8"
    );
    reply.text().await.unwrap()
}

pub(super) fn writes_paused(metrics: &str) -> bool {
    match metrics
        .lines()
        .find_map(|line| line.strip_prefix("relay_hosted_text_optional_writes_paused "))
    {
        Some("1") => true,
        Some("0") => false,
        _ => panic!("missing or invalid optional-write gauge"),
    }
}

fn incomplete(metrics: &str, reason: &str) -> u64 {
    let prefix = format!("relay_hosted_text_optional_incomplete_total{{reason=\"{reason}\"}} ");
    metrics
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .unwrap()
        .parse()
        .unwrap()
}

pub(super) async fn wait_incomplete(f: &Fixture, origin: &str, reason: &str, minimum: u64) {
    timeout(Duration::from_secs(3), async {
        loop {
            let metrics = scrape(f, origin).await;
            if incomplete(&metrics, reason) >= minimum {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing optional-write observation: {reason}"));
}

// Inspect the worker which handled the turn, not the fixture's status reader.
// Percent alone cannot tell us about low free bytes or a stale watch.
pub(super) async fn check_diagnostic(
    f: &Fixture,
    origin: &str,
    id: Uuid,
    code: &str,
    claimed: bool,
) {
    if writes_paused(&scrape(f, origin).await) {
        wait_incomplete(f, origin, "paused", 1).await;
        let recorded: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM relay_hosted.request_diagnostics WHERE request_id=$1)",
        )
        .bind(id)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert!(!recorded);
    } else {
        text_claim_fixture::wait_for_diagnostic_link(&f.admin, id, code, claimed).await;
    }
}

async fn settlement(f: &Fixture, limit: &str, state: &str, hold: u8, terminal: u8) {
    let metrics = samples(f, &f.server).await;
    let oldest: u64 = metrics[9]
        .strip_prefix("relay_hosted_recovery_oldest_seconds ")
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(oldest >= 20, hold + terminal > 0);
    if hold + terminal == 0 {
        assert_eq!(oldest, 0);
    }
    assert_eq!(
        metrics,
        [
            READY.to_owned(),
            IDLE.to_owned(),
            limit.to_owned(),
            format!(
                "relay_hosted_job_state{{task=\"request_reconciliation\",state=\"{state}\"}} 1"
            ),
            format!("relay_hosted_settlement_overdue{{stage=\"hold\"}} {hold}"),
            format!("relay_hosted_settlement_overdue{{stage=\"terminal\"}} {terminal}"),
            format!("relay_hosted_recovery_outstanding {}", hold + terminal),
            "relay_hosted_recovery_blocked 0".to_owned(),
            "relay_hosted_recovery_quarantined 0".to_owned(),
            format!("relay_hosted_recovery_oldest_seconds {oldest}"),
            "relay_hosted_recovery_processed_total 0".to_owned(),
            "relay_hosted_recovery_retries_total 0".to_owned(),
        ]
    );
}

async fn effects(f: &Fixture) -> (i64, i64, i64, i64, i64) {
    sqlx::query_as(
        "SELECT revision,reserved_micro_usd,
            (SELECT count(*) FROM relay_hosted.journal_transactions),
            (SELECT count(*) FROM relay_hosted.text_requests WHERE closed_at IS NOT NULL),
            (SELECT count(*) FROM relay_hosted.text_terminal_evidence WHERE applied_at IS NOT NULL)
         FROM relay_hosted.wallets WHERE workspace_id=$1",
    )
    .bind(f.space)
    .fetch_one(&f.admin)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn settled_work_and_worker_status_are_observed_independently() {
    let f = Fixture::new().await;
    let limit = format!("{LIMIT}{}", request_limit(&scrape(&f, &f.server.url).await));
    let active = Held::reserve(&f, f.key, &f.bearer).await;
    settlement(&f, &limit, "unobserved", 0, 0).await;
    let mut worker = Reconciliation::new(&f.worker);
    assert_eq!(worker.run().await.unwrap(), 0);

    let overdue = text_late_cases::expired(&f, "2024-02-29 23:59:30+00").await;
    let before = effects(&f).await;
    settlement(&f, &limit, "succeeded", 1, 0).await;
    assert_eq!(effects(&f).await, before);
    assert_eq!(worker.run().await.unwrap(), 1);
    settlement(&f, &limit, "succeeded", 0, 0).await;
    let receipt = text_late_cases::at_status(&f, overdue.request).await;
    assert_eq!(receipt["basis"], "provider_partial");
    assert_eq!(
        text_late_cases::at_status(&f, active.id).await["accounting"],
        "held"
    );

    // An old terminal observation can need work before its hold deadline.
    let stamp: String = sqlx::query_scalar("SELECT (now()-interval '40 seconds')::text")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    let terminal = PartialText {
        key: f.key,
        offer: f.offer,
        item: f.b.item,
        rate_revision: 1,
        claimed_at: stamp,
        input_bound: 1000,
        output_bound: 100,
        observed_output: 20,
    }
    .seed(&f.admin)
    .await;
    sqlx::query(
        "INSERT INTO relay_hosted.text_terminal_evidence(request_id,outcome,input_tokens,cached_tokens,output_tokens,observed_at)
         SELECT id,'incomplete',100,0,20,claimed_at+interval '1 second'
         FROM relay_hosted.text_requests WHERE id=$1",
    )
    .bind(terminal.request)
    .execute(&f.admin)
    .await
    .unwrap();
    let before = effects(&f).await;
    settlement(&f, &limit, "succeeded", 0, 1).await;

    let sql = |statement| sqlx::query(statement).execute(&f.admin);
    sql(
        "UPDATE relay_hosted.operation_jobs SET observed_at=now()-interval '21 seconds'
        WHERE job='request_reconciliation'",
    )
    .await
    .unwrap();
    settlement(&f, &limit, "stale", 0, 1).await;
    sql("REVOKE EXECUTE ON FUNCTION relay_hosted.monitor_text_settlement() FROM route_worker")
        .await
        .unwrap();
    inference::check_worker(&f.worker, ORIGIN).await.unwrap();
    assert_eq!(samples(&f, &f.server).await, [READY, IDLE, &limit]);
    sql("GRANT EXECUTE ON FUNCTION relay_hosted.monitor_text_settlement() TO route_worker")
        .await
        .unwrap();
    settlement(&f, &limit, "stale", 0, 1).await;
    assert_eq!(effects(&f).await, before);
    assert_eq!(worker.run().await.unwrap(), 1);
    settlement(&f, &limit, "succeeded", 0, 0).await;
    assert_eq!(
        text_late_cases::at_status(&f, terminal.request).await["basis"],
        "provider_final"
    );
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn private_metrics_are_scoped_and_bounded_during_store_failures() {
    let f = Fixture::setup_at("https://localhost:1440", false).await;
    let limit = format!("{LIMIT}{}", request_limit(&scrape(&f, &f.server.url).await));
    let runtime = owner_usage_cases::owner(&f).await;
    let mut config = fixture_config();
    config.server.public_origin = f.origin.clone();
    let control = Listener::start(
        http::router(
            http::StateData {
                pool: runtime.clone(),
                origin: f.origin.clone(),
                display_name: config.branding.name.clone(),
                logo: None,
                landing_activity: false,
                policies: config.policies.clone(),
                public_pricing: Default::default(),
                capture: None,
                auth: Admin::configured(&config).unwrap(),
                customer: None,
            },
            None,
        )
        .unwrap(),
    )
    .await;
    let transfers =
        Listener::start(transfers::router(&f.origin, f.vault.clone()).await.unwrap()).await;
    sqlx::query("SELECT relay_hosted.observe_projection_cleanup(true,true,false,true,true,false)")
        .execute(&runtime)
        .await
        .unwrap();
    assert_eq!(
        samples(&f, &control).await,
        [
            READY,
            "relay_hosted_job_state{task=\"checkout_quote_cleanup\",state=\"failed\"} 1",
            "relay_hosted_job_state{task=\"checkout_resume_cleanup\",state=\"succeeded\"} 1",
            "relay_hosted_job_state{task=\"request_diagnostic_cleanup\",state=\"succeeded\"} 1",
            "relay_hosted_job_state{task=\"service_notice_cleanup\",state=\"succeeded\"} 1",
            "relay_hosted_job_state{task=\"usage_report_cleanup\",state=\"succeeded\"} 1",
        ]
    );
    assert_eq!(samples(&f, &transfers).await, [READY]);
    for (pool, query) in [
        (&runtime, "SELECT relay_hosted.monitor_text_settlement()"),
        (&runtime, "SELECT relay_hosted.monitor_text_recovery()"),
        (&runtime, "SELECT relay_hosted.claim_text_recovery()"),
        (&f.worker, "SELECT * FROM relay_hosted.text_recovery_leases"),
        (&f.worker, "SELECT * FROM relay_hosted.text_recovery_due"),
        (&f.worker, "SELECT * FROM relay_hosted.due_text()"),
        (&f.worker, "SELECT relay_hosted.monitor_cleanup_jobs()"),
        (
            &f.worker,
            "SELECT * FROM relay_hosted.text_terminal_evidence",
        ),
    ] {
        let error = sqlx::query(query).execute(pool).await.unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("42501")
        );
    }
    assert_eq!(
        f.http
            .get(format!("{}/metrics", f.server.url))
            .header("host", "outside.example.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        404
    );

    let mut locked = f.admin.begin().await.unwrap();
    sqlx::query("LOCK TABLE relay_hosted.text_terminal_evidence IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *locked)
        .await
        .unwrap();
    assert_eq!(
        timeout(Duration::from_millis(1500), samples(&f, &f.server))
            .await
            .unwrap(),
        [READY, IDLE, &limit],
        "a blocked projection must not report a clear queue"
    );
    locked.rollback().await.unwrap();
    settlement(&f, &limit, "unobserved", 0, 0).await;

    let mut locked = f.admin.begin().await.unwrap();
    sqlx::query("LOCK TABLE relay_hosted._sqlx_migrations IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *locked)
        .await
        .unwrap();
    let started = Instant::now();
    assert_eq!(samples(&f, &f.server).await, [UNREADY, IDLE, &limit]);
    assert!(started.elapsed() < Duration::from_millis(2500));
    locked.rollback().await.unwrap();
    settlement(&f, &limit, "unobserved", 0, 0).await;
}
