use super::*;
use serde_json::{Value, json};
use std::io::{self, Write};
use zenith_relay_core::{
    UsageTransport,
    protocol::{UsageRange, UsageWorkload},
    usage::{UpstreamErrorDetails, WebsocketStreamDetail, WebsocketStreamFailure},
};

const DAY_MS: u64 = 86_400_000;
const NOW_MS: u64 = 1_800_000_000_000;

mod cache;
mod conversation;

fn exported(database: &TelemetryDb, query: &UsageQuery) -> Value {
    let mut bytes = Vec::new();
    database.write_usage_export(query, &mut bytes).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn failed_send(id: &str) -> UsageEvent {
    let mut event = aggregate_test_event(id, 1, 100, 10, Some("30m".into()), 20);
    event.source_id = "PRIVATE_SOURCE".into();
    event.account_id = Some("PRIVATE_ACCOUNT".into());
    event.requested_model = Some("PRIVATE_MODEL".into());
    event.resolved_model = Some("PRIVATE_MODEL".into());
    event.transport = UsageTransport::Websocket;
    event.success = false;
    event.http_status = 503;
    event.error_category = Some("upstream_unavailable".into());
    event
}

fn record_at(database: &TelemetryDb, event: &UsageEvent, time_ms: u64) {
    database.record(event).unwrap();
    let connection = database.lock_connection().unwrap();
    for table in ["request_logs", "request_attempts"] {
        connection
            .execute(
                &format!(
                    "UPDATE {table} SET created_at = datetime(?1 / 1000, 'unixepoch')
                     WHERE request_id = ?2 AND attempt = ?3"
                ),
                params![sql_u64(time_ms), event.request_id, event.attempt],
            )
            .unwrap();
    }
}

#[test]
fn exports_every_matching_request_not_the_selected_page() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    let kept = 503;
    for index in 0..kept {
        record_at(
            &database,
            &failed_send(&format!("PRIVATE_REQ_{index}")),
            NOW_MS - DAY_MS,
        );
    }
    for index in 0..7 {
        let mut event = failed_send(&format!("PRIVATE_REQ_OTHER_{index}"));
        let mut age = DAY_MS;
        match index {
            0 => age = 8 * DAY_MS,
            1 => {
                event.success = true;
                event.http_status = 200;
            }
            2 => {
                event.requested_model = Some("another_model".into());
                event.resolved_model = None;
            }
            3 => event.account_id = None,
            4 => event.wire_api = WireApi::ChatCompletions,
            5 => event.transport = UsageTransport::Http,
            6 => event.error_category = Some("upstream_overloaded".into()),
            _ => unreachable!(),
        }
        record_at(&database, &event, NOW_MS - age);
    }
    record_at(&database, &failed_send("unrelated"), NOW_MS - DAY_MS);
    let mut query = UsageQuery {
        page: 2,
        range: Some(UsageRange::Weekly),
        model_query: Some("PRIVATE_MODEL".into()),
        source_or_account_query: Some("PRIVATE_ACCOUNT".into()),
        wire_api: Some(WireApi::Responses),
        transport: Some(UsageTransport::Websocket),
        success: Some(false),
        error_category: Some("upstream_unavailable".into()),
        request_id_query: Some("PRIVATE_REQ".into()),
        ..UsageQuery::default()
    };
    query.normalize_at(NOW_MS);
    let page = database.usage_page(&query).unwrap();
    assert_eq!(page.events.len(), 50);
    assert_eq!(page.total, kept as u64);
    query.include_events = Some(false);
    let export = exported(&database, &query);
    assert_eq!(export["schemaVersion"], 2);
    assert_eq!(export["diagnosticSchemaVersion"], 4);
    assert_eq!(export["appVersion"], env!("CARGO_PKG_VERSION"));
    assert!(chrono::DateTime::parse_from_rfc3339(export["exportedAt"].as_str().unwrap()).is_ok());
    assert!(export["privacy"].is_string());
    assert!(export["semantics"]["attempts"].is_string());
    let entries = export["requests"].as_array().unwrap();
    assert_eq!(entries.len(), kept);
    for entry in entries {
        assert_eq!(entry["matchedAttempts"], json!([1]));
        assert_eq!(entry["diagnostics"]["finalRequest"]["httpStatus"], 503);
        assert_eq!(
            entry["diagnostics"]["attempts"][0]["usage"]["cacheWriteTtl"],
            "30m"
        );
    }
    let text = export.to_string();
    assert!(!text.contains("PRIVATE_"));
    assert_eq!(text.matches("\"semantics\":").count(), 1);
    let empty = exported(
        &database,
        &UsageQuery {
            workload: Some(UsageWorkload::Memory),
            ..query
        },
    );
    assert_eq!(empty["requests"], json!([]));
    assert_eq!(empty["schemaVersion"], 2);
    assert_eq!(empty["semantics"], export["semantics"]);
    assert_eq!(empty["cacheBreakdown"]["matchedAttempts"], 0);
    assert!(empty["cacheBreakdown"]["siwc"]["cacheHitBps"].is_null());
}

fn standalone_shape(export: &Value, body: &Value) -> Value {
    let mut diagnostic = body.clone();
    assert!(diagnostic.get("schemaVersion").is_none());
    assert!(diagnostic.get("diagnosticSchemaVersion").is_none());
    diagnostic["schemaVersion"] = export["diagnosticSchemaVersion"].clone();
    for key in ["appVersion", "exportedAt", "privacy", "semantics"] {
        assert!(diagnostic.get(key).is_none());
        diagnostic[key] = export[key].clone();
    }
    diagnostic
}

fn stable_diagnostics(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.retain(|key, _| key != "exportedAt" && !key.ends_with("Ref"));
            for child in fields.values_mut() {
                stable_diagnostics(child);
            }
        }
        Value::Array(children) => children.iter_mut().for_each(stable_diagnostics),
        _ => {}
    }
}

#[test]
fn diagnostic_matches_single_export_and_keeps_retry_context() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    let mut event = failed_send("PRIVATE_RETRIED");
    event.routing = Some(
        serde_json::from_value(json!({
            "reason":"fallback_attempt", "eligibleCandidates":2,
            "inFlightBefore":0, "dispatchesBefore":4, "attemptOutcome":"retry_selection"
        }))
        .unwrap(),
    );
    database.record(&event).unwrap();
    event.attempt = 2;
    let routing = event.routing.as_mut().unwrap();
    routing.reason = zenith_relay_core::SelectionReason::OnlyEligible;
    routing.attempt_transition = Some(zenith_relay_core::AttemptTransition::RouteSwitch);
    routing.attempt_outcome = Some(zenith_relay_core::AttemptOutcome::Completed);
    event.success = true;
    event.http_status = 200;
    event.error_category = None;
    event.cache_write_ttl = Some("1h".into());
    database.record(&event).unwrap();
    let export = exported(
        &database,
        &UsageQuery {
            success: Some(false),
            ..UsageQuery::default()
        },
    );
    let entries = export["requests"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["matchedAttempts"], json!([1]));
    assert_eq!(
        exported(&database, &UsageQuery::default())["requests"][0]["matchedAttempts"],
        json!([1, 2])
    );
    let mut batch = standalone_shape(&export, &entries[0]["diagnostics"]);
    assert_eq!(batch["finalRequest"]["httpStatus"], 200);
    assert_eq!(batch["attempts"][0]["httpStatus"], 503);
    let old = &batch["attempts"][0]["routing"];
    assert_eq!(old["reason"], "fallback_attempt");
    assert!(old["attemptTransition"].is_null());
    assert_eq!(
        batch["attempts"][1]["routing"]["attemptTransition"],
        "route_switch"
    );
    assert_eq!(batch["attempts"][0]["usage"]["cacheWriteTtl"], "30m");
    assert_eq!(batch["attempts"][1]["usage"]["cacheWriteTtl"], "1h");
    assert_eq!(
        batch["attempts"][0]["requestRef"],
        batch["finalRequest"]["requestRef"]
    );
    let mut single = database.request_diagnostics(&event.request_id).unwrap();
    stable_diagnostics(&mut batch);
    stable_diagnostics(&mut single);
    assert_eq!(batch, single);
}

fn local_rejection(code: &str) -> UsageEvent {
    let mut event = failed_send("PRIVATE_REJECTION");
    event.source_id = "relay".into();
    event.account_id = None;
    event.candidate_id = None;
    event.attempt = 0;
    event.input_tokens = None;
    event.cache_write_input_tokens = None;
    event.cache_write_ttl = None;
    event.output_tokens = None;
    event.total_tokens = None;
    event.http_status = 400;
    event.error_category = Some(code.into());
    event.upstream_error = Some(UpstreamErrorDetails::from_value(
        Some(400),
        &json!({"error":{"type":"relay_adapter","code":code,
            "message":"PRIVATE_MESSAGE"}}),
    ));
    event
}

#[test]
fn local_reasoning_rejections_export_the_mode_separately_from_the_wire_effort() {
    use zenith_relay_core::usage::{ReasoningConstraint, ReasoningLevel, ReasoningRejection};
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    let mut event = local_rejection("adapter_reasoning_unsupported");
    event.upstream_error.as_mut().unwrap().reasoning_rejection = Some(ReasoningRejection {
        reason: ReasoningConstraint::CodexRoute,
        effort: Some(ReasoningLevel::Disabled),
        codex_mode: Some(ReasoningLevel::Persistent),
    });
    database.record(&event).unwrap();
    let single = database.request_diagnostics(&event.request_id).unwrap();
    let export = exported(&database, &UsageQuery::default());
    for report in [&export["requests"][0]["diagnostics"], &single] {
        assert_eq!(
            report["localObservation"]["reasoningRejection"],
            json!({"reason":"codex_route","effort":"disabled","codexMode":"persistent"})
        );
        assert_eq!(report["attempts"], json!([]));
        assert!(!report.to_string().contains("PRIVATE_"));
    }
}

#[test]
fn local_continuation_rejections_export_the_check_but_not_private_context() {
    use zenith_relay_core::usage::{ContinuationMismatch, ContinuationRejection};
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    let mut event = local_rejection("adapter_continuation_mismatch");
    event.upstream_error.as_mut().unwrap().continuation_mismatch = Some(ContinuationRejection {
        reason: ContinuationMismatch::ToolResultRoute,
        runtime_retired: true,
    });
    database.record(&event).unwrap();
    let single = database.request_diagnostics(&event.request_id).unwrap();
    let export = exported(&database, &UsageQuery::default());
    for report in [&export["requests"][0]["diagnostics"], &single] {
        assert_eq!(
            report["localObservation"]["continuationMismatch"],
            json!({"reason":"tool_result_route","runtimeRetired":true})
        );
        assert_eq!(report["attempts"], json!([]));
        assert!(!report.to_string().contains("PRIVATE_"));
    }
}

#[test]
fn missing_native_history_exports_only_scoped_local_evidence() {
    use zenith_relay_core::usage::NativeReplayMiss;
    for category in [
        "adapter_continuation_missing",
        "adapter_continuation_mismatch",
    ] {
        let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
        let mut event = local_rejection(category);
        event.upstream_error.as_mut().unwrap().native_replay_miss =
            Some(NativeReplayMiss::ByteBudget);
        database.record(&event).unwrap();
        let single = database.request_diagnostics(&event.request_id).unwrap();
        let export = exported(&database, &UsageQuery::default());
        for report in [&export["requests"][0]["diagnostics"], &single] {
            let observed = &report["localObservation"]["nativeReplayMiss"];
            if category == "adapter_continuation_missing" {
                assert_eq!(observed, "byte_budget");
            } else {
                assert!(observed.is_null());
            }
            assert_eq!(report["attempts"], json!([]));
            assert!(!report.to_string().contains("PRIVATE_"));
        }
    }
}

#[test]
fn stream_termination_exports_only_observed_typed_evidence() {
    for (code, status, phase, failure) in [
        ("client_cancelled", 499, Some("sse_after_first_yield"), None),
        (
            "upstream_stream",
            502,
            None,
            Some(WebsocketStreamFailure::CloseBeforeTerminal),
        ),
        ("upstream_stream", 502, None, None),
    ] {
        let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
        let mut event = failed_send("PRIVATE_STREAM");
        event.transport = UsageTransport::Http;
        event.http_status = status;
        event.error_category = Some(code.into());
        let mut transport = json!({"upstream":"websocket", "mode":"native"});
        if let Some(phase) = phase {
            transport["clientCancellationPhase"] = json!(phase);
            transport["clientFirstSseChunkMs"] = json!(12);
        }
        event.routing = Some(
            serde_json::from_value(json!({
                "reason":"only_eligible", "eligibleCandidates":1, "inFlightBefore":0,
                "dispatchesBefore":0, "transport":transport
            }))
            .unwrap(),
        );
        if code == "upstream_stream" {
            let mut details = UpstreamErrorDetails::from_value(
                None,
                &json!({"message":"PRIVATE_PROVIDER_MESSAGE; siwc=close_before_terminal"}),
            );
            details.websocket_stream_failure = failure;
            details.websocket_stream_detail =
                failure.map(|_| WebsocketStreamDetail::CloseGoingAway);
            event.upstream_error = Some(details);
        }
        database.record(&event).unwrap();
        let export = exported(&database, &UsageQuery::default());
        let single = database.request_diagnostics(&event.request_id).unwrap();
        assert!(export["semantics"]["streamTermination"].is_string());
        for report in [&export["requests"][0]["diagnostics"], &single] {
            let attempt = &report["attempts"][0];
            assert_eq!(attempt["httpStatus"], status);
            assert_eq!(
                attempt["routing"]["transport"]["clientCancellationPhase"],
                json!(phase)
            );
            assert_eq!(attempt["websocketStreamFailure"], json!(failure));
            assert_eq!(
                attempt["websocketStreamDetail"],
                json!(failure.map(|_| "close_going_away"))
            );
            assert_eq!(
                attempt.get("websocketStreamFailure").is_some(),
                failure.is_some()
            );
            assert!(!report.to_string().contains("PRIVATE_"));
            assert!(attempt.get("upstreamError").is_none());
        }
    }
}

#[test]
fn export_references_correlate_by_kind_only_within_the_same_file() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    let mut event = failed_send("PRIVATE_FIRST_REQUEST");
    event.candidate_id = Some(event.source_id.clone());
    event.routing = Some(
        serde_json::from_value(json!({
            "reason": "only_eligible", "eligibleCandidates": 1,
            "inFlightBefore": 0, "dispatchesBefore": 0,
            "providerBackoff": {"scope": "PRIVATE_MODEL", "notBeforeMs": NOW_MS}
        }))
        .unwrap(),
    );
    record_at(&database, &event, NOW_MS);
    event.request_id = "PRIVATE_SECOND_REQUEST".into();
    record_at(&database, &event, NOW_MS - 1_000);
    event.request_id = "PRIVATE_THIRD_REQUEST".into();
    event.source_id = "PRIVATE_OTHER_SOURCE".into();
    event.candidate_id = Some("PRIVATE_OTHER_CANDIDATE".into());
    event.account_id = Some("PRIVATE_OTHER_ACCOUNT".into());
    event.requested_model = Some("PRIVATE_OTHER_MODEL".into());
    event.resolved_model = None;
    event.routing = None;
    record_at(&database, &event, NOW_MS - 2_000);

    let query = UsageQuery::default();
    let export = exported(&database, &query);
    let next = exported(&database, &query);
    let next_first = &next["requests"][0]["diagnostics"]["attempts"][0];
    let single = database
        .request_diagnostics("PRIVATE_FIRST_REQUEST")
        .unwrap();
    let first = &export["requests"][0]["diagnostics"]["attempts"][0];
    let second = &export["requests"][1]["diagnostics"]["attempts"][0];
    let third = &export["requests"][2]["diagnostics"]["attempts"][0];
    for key in [
        "sourceRef",
        "candidateRef",
        "accountRef",
        "requestedModelRef",
    ] {
        assert!(first[key].as_str().unwrap().starts_with("ref_"));
        assert_eq!(first[key], second[key], "{key}");
        assert_ne!(first[key], third[key], "{key}");
        assert_ne!(first[key], next_first[key], "{key}");
        assert_ne!(first[key], single["attempts"][0][key], "{key}");
    }
    assert_ne!(first["requestRef"], second["requestRef"]);
    assert_ne!(first["sourceRef"], first["candidateRef"]);
    assert_eq!(first["requestedModelRef"], first["resolvedModelRef"]);
    assert_eq!(
        first["resolvedModelRef"],
        second["routing"]["providerBackoff"]["modelRef"]
    );
    assert!(third["resolvedModelRef"].is_null());
    assert!(!export.to_string().contains("PRIVATE_"));
}

#[test]
fn usage_export_keeps_the_single_report_byte_limit_and_marks_omitted_attempts() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    let mut event = failed_send("PRIVATE_LARGE_REPORT");
    event.routing = Some(
        serde_json::from_value(json!({
            "reason": "only_eligible", "eligibleCandidates": 1,
            "inFlightBefore": 0, "dispatchesBefore": 0,
            "cacheContext": {
                "baseline": "first_observation", "scope": "unavailable",
                "clientChanges": vec!["tools"; 240], "upstreamChanges": [], "relayChanges": [],
                "clientHistory": {"comparison": "not_compared"},
                "upstreamHistory": {"comparison": "not_compared"},
                "relayHistory": {"comparison": "not_compared"}
            }
        }))
        .unwrap(),
    );
    for attempt in 1..=70 {
        event.attempt = attempt;
        database.record(&event).unwrap();
    }
    let export = exported(&database, &UsageQuery::default());
    let entry = &export["requests"][0];
    assert_eq!(export["cacheBreakdown"]["matchedAttempts"], 70);
    assert_eq!(export["cacheBreakdown"]["omittedAttempts"], 6);
    assert_eq!(export["cacheBreakdown"]["unknownEndpoint"], 64);
    assert_eq!(
        entry["matchedAttempts"],
        json!((1..=70).collect::<Vec<_>>())
    );
    let mut diagnostic = standalone_shape(&export, &entry["diagnostics"]);
    assert_eq!(diagnostic["availability"]["attemptsTruncated"], true);
    assert_eq!(
        diagnostic["availability"]["summaryIncludesOmittedAttempts"],
        true
    );
    assert!(diagnostic["attempts"].as_array().unwrap().len() < 64);
    assert_eq!(diagnostic["finalRequest"]["latestAttempt"], 70);
    assert!(serde_json::to_vec_pretty(&diagnostic).unwrap().len() <= 256 * 1024);
    let mut single = database.request_diagnostics(&event.request_id).unwrap();
    stable_diagnostics(&mut diagnostic);
    stable_diagnostics(&mut single);
    assert_eq!(diagnostic, single);
}

#[test]
fn exports_legacy_requests_even_if_the_attempt_row_is_missing() {
    let database = TelemetryDb::open(Path::new(":memory:")).unwrap();
    database.record(&failed_send("legacy")).unwrap();
    database
        .lock_connection()
        .unwrap()
        .execute(
            "DELETE FROM request_attempts WHERE request_id = 'legacy'",
            [],
        )
        .unwrap();
    let export = exported(&database, &UsageQuery::default());
    let entries = export["requests"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    let diagnostics = &entries[0]["diagnostics"];
    assert_eq!(entries[0]["matchedAttempts"], json!([1]));
    assert_eq!(diagnostics["availability"]["attemptHistoryMissing"], true);
    assert_eq!(diagnostics["attempts"][0]["fromFinalProjection"], true);
    assert_eq!(diagnostics["attempts"][0]["usage"]["cacheWriteTtl"], "30m");
}

#[test]
fn export_reads_a_snapshot_without_holding_the_writer_or_report_reader() {
    struct AppendDuringExport<'a> {
        database: &'a TelemetryDb,
        bytes: Vec<u8>,
        appended: bool,
    }

    impl Write for AppendDuringExport<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes == b",\n" && !self.appended {
                assert!(self.database.connection.try_lock().is_ok());
                assert!(
                    self.database
                        .report_connection
                        .as_ref()
                        .unwrap()
                        .try_lock()
                        .is_ok()
                );
                self.database.record(&failed_send("during")).unwrap();
                self.appended = true;
            }
            self.bytes.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let root = crate::files::test_temp_root("relay-usage-export");
    let database = TelemetryDb::open(&root.join("usage.sqlite")).unwrap();
    database.record(&failed_send("before1")).unwrap();
    database.record(&failed_send("before2")).unwrap();
    let query = UsageQuery::default();
    let mut output = AppendDuringExport {
        database: &database,
        bytes: Vec::new(),
        appended: false,
    };
    database.write_usage_export(&query, &mut output).unwrap();
    assert!(output.appended);
    let export: Value = serde_json::from_slice(&output.bytes).unwrap();
    assert_eq!(export["requests"].as_array().unwrap().len(), 2);
    assert_eq!(export["cacheBreakdown"]["matchedAttempts"], 2);
    assert_eq!(database.usage_page(&query).unwrap().total, 3);
    drop(database);
    std::fs::remove_dir_all(root).unwrap();
}
