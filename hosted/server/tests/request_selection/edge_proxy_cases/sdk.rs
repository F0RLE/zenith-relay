use super::*;

async fn run_sdk(f: &Fixture, edge: &Edge, mode: &str) -> Uuid {
    python_sdk::run(
        "RELAY_TEST_OPENAI_PYTHON",
        "responses_sdk_smoke.py",
        edge,
        &f.bearer,
        &[mode],
    )
    .await
    .trim()
    .parse()
    .unwrap()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL, Caddy, and RELAY_TEST_OPENAI_PYTHON with openai installed"]
async fn sdk_responses_over_https_preserves_receipt_and_deduplicates_after_abort() {
    let port = reserve();
    let f = Fixture::setup_at(&origin(&port), false).await;
    let (control, control_hits) = count("control").await;
    let edge = Edge::start(port, backend(&control), Some(backend(&f.server)), None).await;
    qualify(&f, &qualifier(&f).await, &f.a).await;

    let completed = StreamWriter::arm(&f.a, "text/event-stream");
    completed.write(response_event("in_progress", 0, Value::Null));
    completed.write(delta(1));
    completed.write(response_event("completed", 2, usage(1000, 100, 20)));
    let settled = run_sdk(&f, &edge, "complete").await;
    verify_receipt(&f.admin, settled, f.a.item, 2840, 2300, "1910").await;
    payment::assert_wallet(&f.admin, f.space, CREDIT - 2840, 3).await;
    assert_eq!(f.sends(), (2, 0));

    let interrupted = StreamWriter::arm(&f.a, "text/event-stream");
    interrupted.write(response_event("in_progress", 0, Value::Null));
    interrupted.write(delta(1));
    let pending = run_sdk(&f, &edge, "abort").await;
    interrupted.cancelled().await;
    wait_for_diagnostic(&f, pending, "hosted_delivery_closed").await;
    payment::assert_wallet_with_holds(&f.admin, f.space, CREDIT - 2840 - 3500, 3500, 4).await;
    assert_ne!(settled, pending);
    assert_eq!(f.sends(), (3, 0), "one model check and two generations");
    assert_eq!(control_hits.load(SeqCst), 0);
}
