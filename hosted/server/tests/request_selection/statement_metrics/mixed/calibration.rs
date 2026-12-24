//! Exercise the same reader and accounting as a paced run, with known outcomes.
use super::*;
use client::{ExpectedStream, Failure, Outcomes, receive};
use text_stream_fixture::{StreamWriter, delta, response_event, submit_at};
use tokio::time::{Instant, sleep, timeout};

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; run alone"]
async fn refusal_queue_keepalive_and_lost_terminal() {
    const PREAMBLE: &[u8] = b": keepalive\r\n\r\n";
    let f = measured_fixture(1000).await;
    let (pool, server, _) = read_capacity_cases::small_worker(&f, 2).await;
    let expected = ExpectedStream::new(MODEL, 1000, PREAMBLE);
    let send = |op, start| {
        let request = submit_at(&f, &f.http, &server.url, op);
        receive(request, start, 1000, Some(expected.clone()))
    };
    let mut outcomes = Outcomes::default();

    // No stream route yet: a real start, but no hold, output or send.
    let denied = send("control-denied", Instant::now()).await;
    outcomes.observe(&denied);
    assert_eq!(denied.result, Err(Failure::Status(403)));
    assert_eq!((denied.request_id, denied.useful), (None, None));
    assert_eq!(f.sends(), (0, 0));
    payment::assert_wallet(&f.admin, f.space, CREDIT, 1).await;

    // Occupy the only stream-qualified source. The blocking claim is a
    // database fixture outside the client sample, not a second HTTP send.
    qualify(&f, &qualifier(&f).await, &f.a).await;
    let blocker = Held::reserve(&f, f.key, &f.bearer).await;
    assert!(blocker.claim(&f, f.a.id, f.a.item, 1).await);
    let upstream = StreamWriter::arm(&f.a, "text/event-stream");
    let gate = Arc::new(ReplyGate::default());
    *f.a.provider.reply_gate.lock().unwrap() = Some(gate.clone());
    let before = Instant::now();
    let queued = tokio::spawn(send("control-queued", before));
    timeout(Duration::from_secs(3), async {
        loop {
            let text = worker_metrics_cases::scrape(&f, &server.url).await;
            if text.lines().any(|s| s == "relay_hosted_text_waiting 1") {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("control request did not park");
    read_capacity_cases::assert_pool_available(&pool).await;
    sleep(Duration::from_millis(80)).await;
    let parked = worker_metrics_cases::scrape(&f, &server.url).await;
    assert!(parked.lines().any(|s| s == "relay_hosted_text_waiting 1"));
    assert_eq!(f.sends(), (1, 0), "qualification only");
    assert_eq!(blocker.finish(&f.worker, "completed").await, "settled");
    timeout(Duration::from_secs(3), gate.entered.notified())
        .await
        .expect("queued request did not acquire the released slot");
    gate.release.notify_one();
    upstream.write(PREAMBLE);
    upstream.write(response_event("in_progress", 0, Value::Null));
    sleep(Duration::from_millis(50)).await;
    let not_before = before.elapsed();
    upstream.write(delta(1));
    upstream.write(response_event("completed", 2, usage(1000, 100, 100)));
    let completed = queued.await.unwrap();
    outcomes.observe(&completed);
    completed.result.unwrap();
    let first = completed.useful.unwrap();
    assert!(first >= not_before && first <= completed.elapsed);
    verify_receipt(
        &f.admin,
        completed.request_id.unwrap(),
        f.a.item,
        3240,
        2300,
        "2140",
    )
    .await;
    let metrics = worker_metrics_cases::scrape(&f, &server.url).await;
    let seconds = |stage| {
        let (n, value) = routing_histograms::totals(&metrics, stage).unwrap();
        assert_eq!(n, 1, "{stage}");
        value
    };
    let (full, active, wait) = (
        seconds("http_admission"),
        seconds("http_admission_active"),
        seconds("queue"),
    );
    assert!(wait >= 0.08 && (full - active - wait).abs() < 2e-6);

    // A useful delta followed by EOF is not a completed response. Relay
    // emits an error event instead of the expected terminal and keeps the hold.
    let partial = StreamWriter::arm(&f.a, "text/event-stream");
    partial.write(PREAMBLE);
    partial.write(response_event("in_progress", 0, Value::Null));
    partial.write(delta(1));
    drop(partial);
    let lost = send("control-lost", Instant::now()).await;
    outcomes.observe(&lost);
    assert_eq!(lost.result, Err(Failure::Invalid));
    assert!(lost.useful.is_some());
    let receipt = text_late_cases::at_status(&f, lost.request_id.unwrap()).await;
    assert_eq!(receipt["execution"], "uncertain");
    assert!(receipt["charge_micro_usd"].is_null());
    assert_eq!(f.sends(), (3, 0), "one check and two sends");
    assert_eq!((outcomes.successes(), outcomes.starts()), (1, 3));
    payment::assert_wallet_with_holds(&f.admin, f.space, CREDIT - 3500 - 3240 - 3500, 3500, 6)
        .await;
    println!(
        "control admission_ms={:.3} active_ms={:.3} queue_ms={:.3} useful_us={} \
         first_delta_sent_after_us={} delivered_us={}",
        full * 1000.0,
        active * 1000.0,
        wait * 1000.0,
        first.as_micros(),
        not_before.as_micros(),
        completed.elapsed.as_micros()
    );
    outcomes.report("sse");
}
