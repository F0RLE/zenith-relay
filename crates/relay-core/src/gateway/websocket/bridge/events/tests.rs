use super::*;
use crate::gateway::served_model::served_model_is_rejected;

#[test]
#[ignore = "manual synthetic WebSocket model-guard throughput measurement"]
fn measure_websocket_delta_model_guard() {
    use std::{hint::black_box, time::Instant};

    let text = json!({"type":"response.output_text.delta","output_index":0,"sequence_number":42,"delta":"synthetic \"quoted\"\ntext"}).to_string();
    let started = Instant::now();
    for _ in 0..100_000 {
        let payload: Value = serde_json::from_slice(black_box(text.as_bytes())).unwrap();
        assert!(!black_box(served_model_is_rejected(&payload, "gpt-test")));
    }
    let previous = started.elapsed();
    let started = Instant::now();
    for _ in 0..100_000 {
        let payload = UpstreamPayload::parse(black_box(text.as_bytes()));
        assert!(!black_box(payload.serves_rejected_model("gpt-test")));
    }
    eprintln!(
        "100000 quoted/multiline WebSocket deltas, debug_assertions={}: previous={previous:?}, current={:?}",
        cfg!(debug_assertions),
        started.elapsed()
    );
}

#[test]
fn ambiguous_failure_never_turns_into_an_overload_retry() {
    let bytes = br#"{"type":"error","status":503,"error":{"code":"relay_outcome_pending","code":"server_is_overloaded"}}"#;
    let mut payload = UpstreamPayload::parse_startup(bytes);
    let failure = payload.terminal().attempt_failure(false);
    assert_eq!(failure.category, error_codes::STREAM_INVALID);
    assert_eq!(
        failure.execution.certainty,
        crate::scheduler::rotation::ExecutionCertainty::Unknown
    );
    let terminal = payload.take_forward_terminal();
    let forwarded = prefix_websocket_error_payload(
        payload,
        &terminal,
        crate::ErrorOrigin::Provider,
        Some("request-test"),
        Some("lane-test"),
    )
    .unwrap();
    let value = crate::strict_json::parse_slice(&forwarded).unwrap();
    assert_eq!(value["stream_id"], "lane-test");
    assert_eq!(value["error"]["code"], "stream_invalid");
    assert_eq!(
        UpstreamPayload::parse_startup(&forwarded)
            .terminal()
            .attempt_failure(false)
            .execution
            .certainty,
        crate::scheduler::rotation::ExecutionCertainty::Unknown
    );
}

#[test]
fn websocket_retry_veto_survives_header_redaction() {
    let original = br#"{"type":"error","status":429,"headers":{"X-Should-Retry":"false","cookie":"private"},"error":{"code":"rate_limit_exceeded"}}"#;
    let mut payload = UpstreamPayload::parse_startup(original);
    let terminal = payload.take_forward_terminal();
    let forwarded = prefix_websocket_error_payload(
        payload,
        &terminal,
        crate::ErrorOrigin::Provider,
        None,
        None,
    )
    .unwrap();
    let value = crate::strict_json::parse_slice(&forwarded).unwrap();
    assert!(value.get("headers").is_none());
    assert!(!value.to_string().contains("private"));
    assert_eq!(value["retryable"], false);
    let next = UpstreamPayload::parse_startup(&forwarded);
    for event in [&terminal, next.terminal()] {
        let failure = event.attempt_failure(false);
        assert_eq!(failure.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            failure.execution.certainty,
            crate::scheduler::rotation::ExecutionCertainty::Unknown
        );
    }
}

#[test]
fn rate_messages_without_unique_codes_do_not_authorize_websocket_replay() {
    for json in [
        r#"{"type":"response.failed","response":{"error":{"message":"Too many requests"}}}"#,
        r#"{"type":"error","error":{"code":"unknown","code":"rate_limit_exceeded"}}"#,
    ] {
        let payload = UpstreamPayload::parse_startup(json.as_bytes());
        let failure = payload.terminal().attempt_failure(false);
        assert_eq!(failure.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            failure.execution.certainty,
            crate::scheduler::rotation::ExecutionCertainty::Unknown
        );
    }
}

#[test]
fn upstream_websocket_error_prefixes_the_selected_source() {
    let terminal = EventTerminal {
        outcome: Some(TerminalOutcome::Failure),
        error_category: Some(error_codes::UPSTREAM_TERMINAL),
        ..EventTerminal::default()
    };
    let original = br#"{"type":"response.failed","response":{"error":{"code":"server_error","message":"Provider: unavailable"}}}"#;
    let prefixed_payload = prefix_websocket_error_payload(
        UpstreamPayload::parse(original),
        &terminal,
        crate::ErrorOrigin::Account,
        None,
        None,
    )
    .unwrap();
    let error_response: Value = serde_json::from_slice(&prefixed_payload).unwrap();

    assert_eq!(
        error_response["response"]["error"]["message"],
        "Account: unavailable"
    );
    assert_eq!(error_response["response"]["error"]["code"], "server_error");
}

#[test]
fn ordinary_frames_do_not_build_replacement_payloads() {
    let original = br#"{ "type":"response.output_text.delta", "delta":"hello", "extension":123456789012345678901234567890 }"#;
    assert!(
        prefix_websocket_error_payload(
            UpstreamPayload::parse(original),
            &EventTerminal::default(),
            crate::ErrorOrigin::Account,
            None,
            None,
        )
        .is_none()
    );
}

#[test]
fn decoded_deltas_keep_the_full_model_and_terminal_guards() {
    for payload in [
        json!({"type":"response.output_text.delta","delta":"hello"}),
        json!({"type":"response.function_call_arguments.delta","delta":"{\"arg\":"}),
        json!({"type":"response.output_text.delta","delta":"hello","model":"gpt-other"}),
        json!({"type":"response.output_text.delta","delta":"hello","response":{"model":"gpt-other"}}),
        json!({"type":"response.output_text.delta","delta":"hello","model":"gpt-other","error":{"code":"permission_denied","type":"permission_error"},"status":403}),
        json!({"type":"response.output_text.delta","delta":"hello","usage":{"input_tokens":9,"output_tokens":2}}),
    ] {
        let bytes = serde_json::to_vec(&payload).unwrap();
        let needs_json = payload.get("model").is_some()
            || payload.get("response").is_some()
            || payload.get("usage").is_some();
        for startup in [false, true] {
            let decoded = UpstreamPayload::decode(&bytes, startup);
            assert!(decoded.is_response());
            assert_eq!(
                decoded.serves_rejected_model("gpt-test"),
                served_model_is_rejected(&payload, "gpt-test")
            );
            assert_eq!(
                decoded.json.as_ref(),
                (startup || needs_json).then_some(&payload)
            );
            assert_eq!(decoded.delta.is_none(), needs_json);
        }
    }
}

#[test]
fn websocket_model_guard_reuses_payload_failure_without_using_local_terminality() {
    for (payload, outcome, mismatch) in [
        (
            json!({"type":"response.failed","response":{"model":"gpt-other"}}),
            Some(TerminalOutcome::Failure),
            false,
        ),
        (
            json!({"type":"response.completed","response":{"model":"gpt-other","status":"completed"}}),
            Some(TerminalOutcome::Failure),
            true,
        ),
        (
            json!({"type":"responsesapi.websocket_timing","model":"gpt-other","error":{"code":"permission_denied"}}),
            None,
            false,
        ),
    ] {
        let bytes = serde_json::to_vec(&payload).unwrap();
        let decoded = UpstreamPayload::parse(&bytes);
        assert_eq!(decoded.terminal().outcome, outcome);
        assert_eq!(decoded.serves_rejected_model("gpt-test"), mismatch);
    }
}

#[test]
fn startup_recovery_requires_evidence_of_empty_output() {
    for (raw, generation, empty) in [
        (br#"{"type":"response.incomplete","response":{"output":[],"usage":{"output_tokens":0}}}"#.as_slice(), false, true),
        (br#"{"type":"response.incomplete","response":{"output":[],"usage":{"output_tokens":1}}}"#.as_slice(), true, false),
        (br#"{"type":"response.incomplete","response":{"output":[{"type":"reasoning"}],"usage":{"output_tokens":0}}}"#.as_slice(), true, false),
        (br#"{"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"output":[],"usage":{"output_tokens":0}}}"#.as_slice(), false, false),
        (br#"{"type":"response.reasoning_text.delta","delta":"synthetic"}"#.as_slice(), true, false),
        (br#"{"type":"response.output_item.done","item":{"type":"message"}}"#.as_slice(), true, false),
        (b"not-json".as_slice(), true, false),
    ] {
        let decoded = UpstreamPayload::parse_startup(raw);
        assert_eq!(decoded.terminal().generation_evidence, generation);
        assert_eq!(decoded.is_empty_incomplete(), empty);
    }
}

#[test]
fn websocket_output_timing_generation_and_visibility_are_independent() {
    for (payload, delta, semantic, generation, visible) in [
        (
            json!({"type":"response.created","response":{"usage":{"output_tokens":2}}}),
            false,
            false,
            true,
            false,
        ),
        (
            json!({"type":"response.output_text.delta","delta":"text","response":{"model":"gpt-test"}}),
            true,
            true,
            true,
            true,
        ),
        (
            json!({"type":"response.output_item.done","item":{"type":"reasoning","summary":[]}}),
            false,
            true,
            true,
            true,
        ),
        (
            json!({"type":"response.output_item.done","item":{"type":"compaction","encrypted_content":"opaque"}}),
            false,
            false,
            false,
            false,
        ),
        (
            json!({"type":"response.future_event"}),
            false,
            false,
            false,
            true,
        ),
    ] {
        let bytes = serde_json::to_vec(&payload).unwrap();
        for startup in [false, true] {
            let parsed = UpstreamPayload::decode(&bytes, startup);
            assert!(parsed.delta.is_none(), "{payload}");
            assert_eq!(parsed.output.delta, delta, "{payload}");
            assert_eq!(parsed.output.semantic, semantic, "{payload}");
            assert_eq!(
                parsed.terminal().generation_evidence,
                generation,
                "{payload}"
            );
            assert_eq!(parsed.visible_output(), visible, "{payload}");
        }
    }

    let fast = UpstreamPayload::parse(br#"{"type":"response.output_text.delta","delta":""}"#);
    assert!(fast.json.is_none());
    assert!(!fast.delta.as_ref().unwrap().nonempty_text);
    assert!(fast.visible_output());
}

#[test]
fn forwarding_moves_only_a_successful_response_into_native_replay() {
    let response = json!({
        "id":"response-replay",
        "status":"completed",
        "output":[{"type":"function_call","call_id":"call-synthetic","name":"fixture","arguments":"{}"}],
        "usage":{"input_tokens":4,"output_tokens":2}
    });
    let message = json!({"type":"response.completed","response":response}).to_string();
    let mut decoded = UpstreamPayload::parse_startup(message.as_bytes());
    assert!(decoded.terminal().response.is_none());
    let forwarded = decoded.take_forward_terminal();
    assert_eq!(forwarded.outcome, Some(TerminalOutcome::Success));
    assert_eq!(forwarded.response, Some(response));
    assert!(decoded.json.as_ref().unwrap().get("response").is_none());

    let mut failed = UpstreamPayload::parse_startup(
        br#"{"type":"response.failed","response":{"error":{"code":"server_error","message":"Synthetic failure"}}}"#,
    );
    let forwarded = failed.take_forward_terminal();
    assert_eq!(forwarded.outcome, Some(TerminalOutcome::Failure));
    assert!(forwarded.response.is_none());
    assert!(
        prefix_websocket_error_payload(failed, &forwarded, crate::ErrorOrigin::Account, None, None)
            .is_some()
    );
}

#[test]
fn late_frame_detection_distinguishes_responses_from_timing_and_invalid_json() {
    for (bytes, is_response) in [
        (
            br#"{"type":"response.output_text.delta","delta":"hi"}"#.as_slice(),
            true,
        ),
        (br#"{"type":"response.future_event"}"#.as_slice(), true),
        (
            br#"{"type":"responsesapi.websocket_timing","response_id":"old"}"#.as_slice(),
            false,
        ),
        (
            br#"{"type":"response.output_text.delta","delta":"\uD800"}"#.as_slice(),
            false,
        ),
        (b"not-json".as_slice(), false),
    ] {
        let decoded = UpstreamPayload::parse(bytes);
        assert_eq!(decoded.is_response(), is_response);
        assert!(!decoded.serves_rejected_model("gpt-test"));
        assert!(
            prefix_websocket_error_payload(
                decoded,
                &EventTerminal::default(),
                crate::ErrorOrigin::Account,
                None,
                None,
            )
            .is_none()
        );
    }
}
