use super::{partial_text::Attempt, *};

async fn pending_id(response: reqwest::Response) -> Uuid {
    assert_eq!(response.status(), 503);
    let id = request_id(&response);
    assert_eq!(
        response.json::<Value>().await.unwrap()["error"]["code"],
        "relay_outcome_pending"
    );
    id
}

async fn reconcile_once(f: &Fixture) {
    let (one, two) = tokio::try_join!(
        inference::reconcile_due(&f.worker),
        inference::reconcile_due(&f.worker)
    )
    .unwrap();
    assert_eq!(one + two, 1);
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 0);
}

async fn assert_pending_capture(f: &Fixture, id: Uuid) {
    let captured: (i64, i64, bool) = sqlx::query_as(
        "SELECT e.input_tokens,e.output_tokens,e.applied_at IS NULL AND r.charged IS NULL
         FROM relay_hosted.text_requests r JOIN relay_hosted.text_terminal_evidence e ON e.request_id=r.id
         WHERE r.id=$1",
    )
    .bind(id)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(captured, (1000, 100, true));
    payment::assert_wallet_with_holds(&f.admin, f.space, CREDIT - 3500, 3500, 2).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn journal_disk_full_rolls_back_holds_and_recovers_captured_usage_once() {
    let f = Fixture::new().await;
    // Fail only the journal writes, not the independent terminal record.
    // Sequence increments survive the rollback and prove the fault was hit.
    sqlx::raw_sql(
        "CREATE SEQUENCE public.journal_faults;
         CREATE FUNCTION public.no_journal_space() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             PERFORM nextval('public.journal_faults');
             RAISE EXCEPTION 'fixture disk full' USING ERRCODE='53100';
         END $$;
         CREATE TRIGGER no_hold_space AFTER INSERT ON relay_hosted.journal_transactions
             FOR EACH ROW WHEN (NEW.operation_kind='request_hold') EXECUTE FUNCTION public.no_journal_space();
         CREATE TRIGGER no_close_space AFTER INSERT ON relay_hosted.journal_transactions
             FOR EACH ROW WHEN (NEW.operation_kind='request_close') EXECUTE FUNCTION public.no_journal_space()",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    let faults = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT CASE WHEN is_called THEN last_value ELSE 0 END FROM public.journal_faults",
        )
        .fetch_one(&f.admin)
    };
    let submit = || f.submit("journal-space", 1000, 100).send();
    let denied = submit().await.unwrap();
    assert_eq!(denied.status(), 503);
    assert_eq!(
        denied.json::<Value>().await.unwrap()["error"]["code"],
        "relay_unavailable"
    );
    let before = faults().await.unwrap();
    assert!(before > 0);
    let requests: i64 = sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_requests")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!((requests, f.sends()), (0, (0, 0)));
    payment::assert_wallet(&f.admin, f.space, CREDIT, 1).await;

    sqlx::query("DROP TRIGGER no_hold_space ON relay_hosted.journal_transactions")
        .execute(&f.admin)
        .await
        .unwrap();
    let id = pending_id(submit().await.unwrap()).await;
    assert!(faults().await.unwrap() > before);
    assert_eq!(f.sends(), (0, 1));
    assert_pending_capture(&f, id).await;
    let replay = submit().await.unwrap();
    assert_eq!(replay.status(), 409);
    assert_eq!(request_id(&replay), id);

    sqlx::query("DROP TRIGGER no_close_space ON relay_hosted.journal_transactions")
        .execute(&f.admin)
        .await
        .unwrap();
    reconcile_once(&f).await;
    verify_receipt(&f.admin, id, f.b.item, 3500, 1600, "1600").await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500, 3).await;
    assert_eq!(f.sends(), (0, 1));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; waits for the original 65-second deadline"]
async fn postgres_loss_before_terminal_commit_never_replays_or_invents_usage() {
    let f = Fixture::new().await;
    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let submit = || f.submit("db-loss-at-reply", 1000, 100).send();
    let first = tokio::spawn(submit());
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    assert_eq!(f.sends(), (0, 1));
    payment::assert_wallet_with_holds(&f.admin, f.space, CREDIT - 3500, 3500, 2).await;

    // Keep the worker and supplier running. The reply arrives after the
    // send is durable but while its terminal evidence cannot be committed.
    f._cluster.stop();
    gate.release.notify_one();
    let id = pending_id(first.await.unwrap().unwrap()).await;
    f._cluster.start();
    let replay = submit().await.unwrap();
    assert_eq!(replay.status(), 409);
    assert_eq!(request_id(&replay), id);
    assert_eq!(
        replay.json::<Value>().await.unwrap()["error"]["code"],
        "relay_request_in_progress"
    );
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 0);
    assert!(source_busy(&f, f.b.id).await);
    let pending = text_late_cases::at_status(&f, id).await;
    assert!(pending["input_tokens"].is_null() && pending["charge_micro_usd"].is_null());
    payment::assert_wallet_with_holds(&f.admin, f.space, CREDIT - 3500, 3500, 2).await;

    // A different operation can use the other slot before the cutoff.
    f.verify_purchase(
        f.submit("after-db-loss", 1000, 100).send().await.unwrap(),
        f.a.item,
        3500,
        2300,
        "2300",
    )
    .await;
    assert_eq!(f.sends(), (1, 1));
    payment::assert_wallet_with_holds(&f.admin, f.space, CREDIT - 7000, 3500, 4).await;
    wait_for_close_deadline(&f, &[id]).await;
    reconcile_once(&f).await;
    assert!(!source_busy(&f, f.b.id).await);
    let closed = text_late_cases::at_status(&f, id).await;
    assert_eq!(closed["basis"], "policy_waiver");
    assert_eq!(closed["charge_micro_usd"], "0");
    assert!(closed["input_tokens"].is_null() && closed["output_tokens"].is_null());
    let replay = submit().await.unwrap();
    assert_eq!(replay.status(), 409);
    assert_eq!(request_id(&replay), id);
    assert_eq!(
        replay.json::<Value>().await.unwrap()["error"]["code"],
        "relay_request_result_unavailable"
    );
    // Releasing the customer's hold cannot erase the supplier exposure.
    let exposure: (i64, i64, i64) = sqlx::query_as(
        "SELECT accounted_micro_usd::bigint,outstanding_micro_usd::bigint,
                (SELECT count(*) FROM relay_hosted.text_terminal_evidence WHERE request_id=$2)
         FROM relay_hosted.text_purchase_periods WHERE source_id=$1",
    )
    .bind(f.b.id)
    .bind(id)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(exposure, (0, 1600, 0));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500, 5).await;
    assert_eq!(f.sends(), (1, 1));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn killed_worker_between_capture_and_settlement_never_resends_or_charges_twice() {
    use workspace_dispatch_cases::{submit_text, text_worker, wait_for_accounting};

    let f = Fixture::new().await;
    let (mut child, url) = text_worker(&f).await;
    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let submit = |url: &str| submit_text(&f.http, url, &f.bearer, "kill-at-close", false).send();
    let response = tokio::spawn(submit(&url));
    tokio::time::timeout(Duration::from_secs(3), gate.entered.notified())
        .await
        .unwrap();

    // Stop the second transaction on the wallet. Another session must already
    // see the committed evidence, even though the HTTP response hasn't arrived.
    let mut wallet = f.admin.begin().await.unwrap();
    let blocker: i32 = sqlx::query_scalar(
        "SELECT pg_backend_pid() FROM relay_hosted.wallets WHERE workspace_id=$1 FOR NO KEY UPDATE",
    )
    .bind(f.space)
    .fetch_one(&mut *wallet)
    .await
    .unwrap();
    gate.release.notify_one();
    wait_for_worker(
        &f.admin,
        "reconcile_text_attempt",
        Some("transactionid"),
        0.0,
    )
    .await;
    let id: Uuid = sqlx::query_scalar(
        "SELECT request_id FROM relay_hosted.text_terminal_evidence
         WHERE EXISTS (SELECT FROM pg_stat_activity WHERE usename='route_worker'
             AND query LIKE '%reconcile_text_attempt%' AND $1=ANY(pg_blocking_pids(pid)))",
    )
    .bind(blocker)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(!response.is_finished());
    child.0.kill().unwrap();
    assert!(!child.0.wait().unwrap().success());
    assert!(response.await.unwrap().is_err());

    // A disconnected PostgreSQL client does not necessarily cancel a blocked
    // statement. Keep the barrier until no old transaction can apply the charge.
    tokio::time::timeout(Duration::from_secs(8), async {
        while sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM pg_stat_activity WHERE usename='route_worker'
             AND $1=ANY(pg_blocking_pids(pid)))",
        )
        .bind(blocker)
        .fetch_one(&f.admin)
        .await
        .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the disconnected executor still has a blocked transaction");
    wallet.rollback().await.unwrap();
    assert_pending_capture(&f, id).await;
    let (_restarted, url) = text_worker(&f).await;
    wait_for_accounting(&f, id).await;
    let duplicate = submit(&url).await.unwrap();
    assert_eq!(duplicate.status(), 409);
    assert_eq!(request_id(&duplicate), id);
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 0);
    verify_receipt(&f.admin, id, f.b.item, 3500, 1600, "1600").await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500, 3).await;
    assert_eq!(f.sends(), (0, 1));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn terminal_receipt_survives_wallet_lock_timeout_and_worker_restart() {
    let mut f = Fixture::new().await;
    let gate = Arc::new(ReplyGate::default());
    *f.b.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let response = tokio::spawn(f.submit("terminal-before-accounting", 1000, 100).send());
    tokio::time::timeout(Duration::from_secs(3), gate.entered.notified())
        .await
        .unwrap();
    let mut wallet = f.admin.begin().await.unwrap();
    sqlx::query("SELECT FROM relay_hosted.wallets WHERE workspace_id=$1 FOR NO KEY UPDATE")
        .bind(f.space)
        .execute(&mut *wallet)
        .await
        .unwrap();
    gate.release.notify_one();
    let id = pending_id(response.await.unwrap().unwrap()).await;
    let (offer, attempt, tokens, captured, charge): (Uuid, Uuid, i64, bool, Option<i64>) =
        sqlx::query_as(
            "SELECT r.offer_id,r.attempt_id,e.output_tokens,e.applied_at IS NULL,r.charged
             FROM relay_hosted.text_requests r JOIN relay_hosted.text_terminal_evidence e ON e.request_id=r.id
             WHERE r.id=$1",
        )
        .bind(id)
        .fetch_one(&mut *wallet)
        .await
        .unwrap();
    assert_eq!((tokens, captured, charge), (100, true, None));
    let held: i64 = sqlx::query_scalar(
        "SELECT reserved_micro_usd FROM relay_hosted.wallets WHERE workspace_id=$1",
    )
    .bind(f.space)
    .fetch_one(&mut *wallet)
    .await
    .unwrap();
    assert_eq!(held, 3500);
    wallet.rollback().await.unwrap();

    f.restart().await;
    let observed = Attempt {
        offer,
        request: id,
        id: attempt,
    };
    let mismatched = Attempt {
        id: Uuid::new_v4(),
        ..observed
    };
    let usage = [Some(1000), Some(0), Some(100)];
    assert!(!mismatched.capture(&f.worker, "completed", usage).await);
    assert!(observed.capture(&f.worker, "completed", usage).await);
    assert!(
        !observed
            .capture(&f.worker, "completed", [Some(99), Some(0), Some(1)])
            .await
    );
    assert_eq!(observed.reconcile(&f.worker, "completed").await, "invalid");
    reconcile_once(&f).await;
    verify_receipt(&f.admin, id, f.b.item, 3500, 1600, "1600").await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 3500, 3).await;

    let duplicate = f
        .submit("terminal-before-accounting", 1000, 100)
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), 409);
    assert_eq!(request_id(&duplicate), id);
    assert_eq!(f.sends(), (0, 1));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn accounting_after_the_deadline_uses_the_durable_observation_time() {
    let f = Fixture::new().await;
    let old = text_late_cases::expired(&f, "2024-02-29 23:59:30+00").await;
    // Seed the persisted cut point before the old deadline without sleeping through it.
    sqlx::query(
        "INSERT INTO relay_hosted.text_terminal_evidence(request_id,outcome,input_tokens,cached_tokens,output_tokens,observed_at)
         SELECT id,'incomplete',100,0,20,close_by-interval '1 second'
         FROM relay_hosted.text_requests WHERE id=$1",
    )
    .bind(old.request)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 1);
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 0);
    verify_receipt(&f.admin, old.request, f.b.item, 400, 1600, "210").await;
    let closed: (String, String, bool) = sqlx::query_as(
        "SELECT r.basis,r.execution,e.applied_at>r.close_by FROM relay_hosted.text_requests r
         JOIN relay_hosted.text_terminal_evidence e ON e.request_id=r.id WHERE r.id=$1",
    )
    .bind(old.request)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(closed, ("provider_final".into(), "incomplete".into(), true));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 400, 3).await;
    assert_eq!(f.sends(), (0, 0));
}
