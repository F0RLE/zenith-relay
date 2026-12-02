use super::*;

#[test]
#[ignore = "manual synthetic WebSocket model-guard throughput measurement"]
fn measure_websocket_delta_model_guard() {
    use std::{hint::black_box, time::Instant};

    let text = json!({"type":"response.output_text.delta","output_index":0,"sequence_number":42,"delta":"synthetic \"quoted\"\ntext"}).to_string();
    let started = Instant::now();
    for _ in 0..100_000 {
        let payload: Value = serde_json::from_slice(black_box(text.as_bytes())).unwrap();
        assert!(!black_box(
            crate::gateway::streaming::served_model_is_rejected(&payload, "gpt-test")
        ));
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
                crate::gateway::streaming::served_model_is_rejected(&payload, "gpt-test")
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
        prefix_websocket_error_payload(failed, &forwarded, crate::ErrorOrigin::Account).is_some()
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
            )
            .is_none()
        );
    }
}
