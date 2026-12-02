use super::{partial_text::PartialText, *};
use tokio::time::{Instant, timeout};
use zenith_relay_hosted::{auth::Admin, http, operations::Reconciliation, transfers};

const READY: &str = "relay_hosted_storage_ready 1";
const UNREADY: &str = "relay_hosted_storage_ready 0";

async fn samples(f: &Fixture, server: &Listener) -> Vec<String> {
    let reply = f
        .http
        .get(format!("{}/metrics", server.url))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.headers()["cache-control"], "no-store");
    assert_eq!(
        reply.headers()["content-type"],
        "text/plain; version=0.0.4; charset=utf-8"
    );
    reply
        .text()
        .await
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

async fn settlement(f: &Fixture, state: &str, hold: u8, terminal: u8) {
    assert_eq!(
        samples(f, &f.server).await,
        [
            READY.to_owned(),
            format!(
                "relay_hosted_job_state{{task=\"request_reconciliation\",state=\"{state}\"}} 1"
            ),
            format!("relay_hosted_settlement_overdue{{stage=\"hold\"}} {hold}"),
            format!("relay_hosted_settlement_overdue{{stage=\"terminal\"}} {terminal}"),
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
    let active = Held::reserve(&f, f.key, &f.bearer).await;
    settlement(&f, "unobserved", 0, 0).await;
    let mut worker = Reconciliation::default();
    assert_eq!(worker.run(&f.worker).await.unwrap(), 0);

    let overdue = text_late_cases::expired(&f, "2024-02-29 23:59:30+00").await;
    let before = effects(&f).await;
    settlement(&f, "succeeded", 1, 0).await;
    assert_eq!(effects(&f).await, before);
    assert_eq!(worker.run(&f.worker).await.unwrap(), 1);
    settlement(&f, "succeeded", 0, 0).await;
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
    settlement(&f, "succeeded", 0, 1).await;

    let sql = |statement| sqlx::query(statement).execute(&f.admin);
    sql(
        "UPDATE relay_hosted.operation_jobs SET observed_at=now()-interval '21 seconds'
        WHERE job='request_reconciliation'",
    )
    .await
    .unwrap();
    settlement(&f, "stale", 0, 1).await;
    sql("REVOKE EXECUTE ON FUNCTION relay_hosted.monitor_text_settlement() FROM route_worker")
        .await
        .unwrap();
    inference::check_worker(&f.worker, ORIGIN).await.unwrap();
    assert_eq!(samples(&f, &f.server).await, [READY]);
    sql("GRANT EXECUTE ON FUNCTION relay_hosted.monitor_text_settlement() TO route_worker")
        .await
        .unwrap();
    settlement(&f, "stale", 0, 1).await;
    assert_eq!(effects(&f).await, before);
    assert_eq!(worker.run(&f.worker).await.unwrap(), 1);
    settlement(&f, "succeeded", 0, 0).await;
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
        [READY],
        "a blocked projection must not report a clear queue"
    );
    locked.rollback().await.unwrap();
    settlement(&f, "unobserved", 0, 0).await;

    let mut locked = f.admin.begin().await.unwrap();
    sqlx::query("LOCK TABLE relay_hosted._sqlx_migrations IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *locked)
        .await
        .unwrap();
    let started = Instant::now();
    assert_eq!(samples(&f, &f.server).await, [UNREADY]);
    assert!(started.elapsed() < Duration::from_millis(2500));
    locked.rollback().await.unwrap();
    settlement(&f, "unobserved", 0, 0).await;
}
