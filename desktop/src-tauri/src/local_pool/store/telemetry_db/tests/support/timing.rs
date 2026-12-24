use super::super::super::support::document;
use super::{TelemetryDb, UsageLog, aggregate_test_event, diagnostic_rows};
use serde_json::{Value, json};

#[test]
fn quota_wait_proposals_do_not_add_elapsed_time_or_duplicate_attempts() {
    let mut row = diagnostic_rows().pop().unwrap();
    row.latency_ms = 3_100;
    row.routing.as_mut().unwrap().request_timing = Some(
        serde_json::from_value(json!({
            "durationMs": 3100, "projectionOnly": false,
            "waiting": {"totalMs": 0, "skippedQuotaDelayMs": 580000, "route": "private-route"}
        }))
        .unwrap(),
    );
    let report = document(Some(&row), std::slice::from_ref(&row), false);
    let timing = &report["summary"]["reportedTiming"];
    assert_eq!(timing["durationMs"], 3_100);
    assert_eq!(
        timing["waiting"],
        json!({"totalMs":0,"skippedQuotaDelayMs":580000})
    );
    let partial = document(None, std::slice::from_ref(&row), false);
    assert!(partial["summary"]["reportedTiming"]["waiting"].is_null());
}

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
        "clientFirstSseChunkMs",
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

#[test]
fn tool_intervals_use_only_bounded_milestones_from_the_final_send() {
    let send = diagnostic_rows().pop().unwrap();
    for (ready, complete, expected) in [
        (Some(250_u64), 250_u64, json!(0)),
        (Some(249), 250, Value::Null),
        (None, 250, Value::Null),
        (Some(250), 281, Value::Null),
        (Some(250), u64::MAX, Value::Null),
    ] {
        let mut projection = send.clone();
        let routing = projection.routing.as_mut().unwrap();
        routing.request_timing = Some(
            serde_json::from_value(json!({
                "durationMs":500,"ttftMs":230,"projectionOnly":true,
                "phases":{"preAttemptMs":20,"priorAttemptsMs":200,"postAttemptMs":10,
                    "afterClientReadyMs":15,"clientFirstOutputMs":470}
            }))
            .unwrap(),
        );
        routing.transport = Some(
            serde_json::from_value(json!({
                "mode":"native","upstream":"websocket",
                "streamResponse":{"upstreamToolFirstMs":10,"upstreamToolFirstCompleteMs":complete}
            }))
            .unwrap(),
        );
        projection.tool_use = Some(zenith_relay_core::ToolUseDiagnostics {
            tool_call_count: 1,
            tool_calls_ready_ms: ready,
            ..Default::default()
        });
        let report = document(Some(&projection), std::slice::from_ref(&send), false);
        let timing = &report["summary"]["reportedTiming"];
        assert_eq!(timing["upstreamToolFirstMs"], 230);
        assert_eq!(
            timing["upstreamToolFirstCompleteMs"],
            if complete == 250 {
                json!(470)
            } else {
                Value::Null
            }
        );
        assert_eq!(
            timing["clientToolCallsReadyMs"],
            json!(ready.map(|ms| 220 + ms))
        );
        assert_eq!(timing["firstToolCompleteToClientReadyMs"], expected);
        assert!(timing["postAttemptBeforeClientReadyMs"].is_null());
    }
}

#[test]
fn first_sse_chunk_uses_the_executor_clock_without_becoming_client_output() {
    for (first_chunk, ingress_chunk) in [
        (Some(0_u64), Some(220_u64)),
        (Some(10), Some(230)),
        (Some(281), None),
        (Some(u64::MAX), None),
        (None, None),
    ] {
        let mut send = diagnostic_rows().pop().unwrap();
        let routing = send.routing.as_mut().unwrap();
        routing.request_timing = Some(
            serde_json::from_value(json!({
                "durationMs":500,"ttftMs":470,"projectionOnly":false,
                "phases":{"preAttemptMs":20,"priorAttemptsMs":200,"clientFirstOutputMs":470}
            }))
            .unwrap(),
        );
        routing.transport = Some(
            serde_json::from_value(json!({
                "mode":"native","upstream":"websocket","clientFirstSseChunkMs":first_chunk
            }))
            .unwrap(),
        );
        let report = document(Some(&send), std::slice::from_ref(&send), false);
        let timing = &report["summary"]["reportedTiming"];
        assert_eq!(
            timing.get("clientFirstSseChunkMs"),
            Some(&json!(ingress_chunk))
        );
        assert_eq!(timing["clientFirstOutputMs"], 470);
        let transport = &report["attempts"][0]["routing"]["transport"];
        assert_eq!(
            transport.get("clientFirstSseChunkMs"),
            first_chunk.map(|ms| json!(ms)).as_ref()
        );
    }
}
