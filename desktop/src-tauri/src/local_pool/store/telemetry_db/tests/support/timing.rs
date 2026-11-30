use super::super::super::support::document;
use super::{TelemetryDb, UsageLog, aggregate_test_event, diagnostic_rows};
use serde_json::json;

#[test]
fn basic_timing_uses_saved_request_and_send_clocks_after_a_retry() {
    let root = crate::files::test_temp_root("relay-basic-timing");
    let db = TelemetryDb::open(&root.join("usage.sqlite")).unwrap();
    let mut event = aggregate_test_event("basic", 1, 0, 0, None, 0);
    event.http_status = 429;
    event.success = false;
    event.latency_ms = 4_600;
    event.routing = Some(
        serde_json::from_value(json!({
            "reason": "manual_priority", "eligibleCandidates": 2,
            "inFlightBefore": 0, "dispatchesBefore": 0, "attemptOutcome": "retry_selection"
        }))
        .unwrap(),
    );
    db.record(&event).unwrap();

    event.attempt = 2;
    event.success = true;
    event.http_status = 200;
    event.latency_ms = 32_000;
    event.ttft_ms = Some(18_000);
    let routing = event.routing.as_mut().unwrap();
    routing.attempt_outcome = Some(zenith_relay_core::AttemptOutcome::Completed);
    routing.request_timing = Some(
        serde_json::from_value(json!({
            "durationMs": 42000, "ttftMs": 27600, "projectionOnly": false
        }))
        .unwrap(),
    );
    db.record(&event).unwrap();

    let report = db.request_diagnostics("basic").unwrap();
    assert_eq!(report["summary"]["steps"]["retrying"], 1);
    assert!(report["attempts"][1]["routing"]["transport"].is_null());
    let timing = &report["summary"]["reportedTiming"];
    assert_eq!(timing["coverage"], "basic");
    assert_eq!(timing["durationMs"], 42_000);
    assert_eq!(timing["recordedTtftMs"], 27_600);
    assert_eq!(timing["latestAttemptLatencyMs"], 32_000);
    assert_eq!(timing["latestAttemptTtftMs"], 18_000);
    assert_eq!(timing["outsideLatestAttemptMs"], 10_000);
    for field in [
        "upstreamTtftMs",
        "upstreamToolFirstCompleteMs",
        "clientFirstOutputMs",
        "preAttemptMs",
        "priorAttemptsMs",
        "postAttemptMs",
    ] {
        assert!(timing[field].is_null(), "{field}");
    }

    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn time_outside_the_latest_send_rejects_inconsistent_totals_but_keeps_zero() {
    let send = diagnostic_rows().pop().unwrap();
    let mut final_request = send.clone();
    let export = |row: &UsageLog| document(Some(row), std::slice::from_ref(&send), false);
    let report = export(&final_request);
    assert_eq!(
        report["summary"]["reportedTiming"]["outsideLatestAttemptMs"],
        0
    );
    final_request.latency_ms -= 1;
    let report = export(&final_request);
    assert!(report["summary"]["reportedTiming"]["outsideLatestAttemptMs"].is_null());
}
