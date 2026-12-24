use super::*;
use crate::gateway::served_model::served_model_is_rejected;

#[test]
fn sse_event_name_classifies_failures_without_changing_json_preservation() {
    for (json_type, preserved_category) in [
        (None, None),
        (
            Some(("type", "response.failed")),
            Some(error_codes::UPSTREAM_UNAVAILABLE),
        ),
        (
            Some(("event_type", "response.cancelled")),
            Some(error_codes::UPSTREAM_CANCELLED),
        ),
    ] {
        let mut payload = json!({"status":503,"message":"Synthetic refusal"});
        if let Some((field, kind)) = json_type {
            payload[field] = json!(kind);
        }
        let frame = format!("event: response.failed\ndata: {payload}\n\n");
        let event = parse_sse_event(frame.as_bytes());
        assert_eq!(event.outcome, Some(TerminalOutcome::Failure));
        assert_eq!(
            event.error_category,
            Some(error_codes::UPSTREAM_UNAVAILABLE)
        );
        assert_eq!(event.error_status, Some(StatusCode::SERVICE_UNAVAILABLE));
        assert_eq!(
            event.upstream_error.unwrap().message.as_deref(),
            Some("Synthetic refusal")
        );
        assert_eq!(
            event.preserved_error.as_ref().map(|error| error.category),
            preserved_category
        );
        assert_eq!(event.preserved_error, preserved_stream_error(&payload));
    }
}

#[test]
fn google_stream_errors_keep_status_from_native_error_codes() {
    for payload in [
        json!({"error":{"code":504,"status":"DEADLINE_EXCEEDED","message":"Synthetic timeout"}}),
        json!({"event_type":"error","error":{"code":"deadline_exceeded","message":"Synthetic timeout"}}),
    ] {
        let frame = format!("data: {payload}\n\n");
        let event = parse_sse_event(frame.as_bytes());
        assert_eq!(event.outcome, Some(TerminalOutcome::Failure));
        assert_eq!(
            event.error_category,
            Some(error_codes::UPSTREAM_GATEWAY_TIMEOUT)
        );
        assert_eq!(event.error_status, Some(StatusCode::GATEWAY_TIMEOUT));
        assert_eq!(
            event.preserved_error.unwrap().status,
            StatusCode::GATEWAY_TIMEOUT
        );
    }
}

#[test]
fn messages_tool_starts_and_thinking_signatures_prove_execution() {
    for (payload, output, generated) in [
        (
            json!({"type":"content_block_start","content_block":{"type":"tool_use","id":"call","name":"lookup","input":{}}}),
            true,
            true,
        ),
        (
            json!({"type":"content_block_start","content_block":{"type":"redacted_thinking","data":"opaque"}}),
            true,
            true,
        ),
        (
            json!({"type":"content_block_start","content_block":{"type":"thinking","thinking":""}}),
            false,
            false,
        ),
        (
            json!({"type":"content_block_delta","delta":{"type":"signature_delta","signature":"opaque"}}),
            false,
            true,
        ),
        (
            json!({"type":"content_block_start","content_block":{"type":"fallback","to":{"model":"synthetic"}}}),
            false,
            true,
        ),
        (
            json!({"type":"message_delta","usage":{"output_tokens":1}}),
            false,
            true,
        ),
    ] {
        let event = parse_sse_event(format!("data: {payload}\n\n").as_bytes());
        assert_eq!(event.semantic_output(), output);
        assert_eq!(event.has_generation_evidence(), generated);
    }
}

#[test]
fn sse_envelope_does_not_supply_a_json_output_type() {
    for (name, payload, delta, semantic, outcome) in [
        (
            "response.output_text.delta",
            json!({"delta":"synthetic"}),
            false,
            false,
            None,
        ),
        (
            "response.completed",
            json!({"event_type":"response.output_text.delta","delta":"synthetic",
                "response":{"status":"completed","output":[]}}),
            false,
            false,
            Some(TerminalOutcome::Success),
        ),
        (
            "response.completed",
            json!({"type":"response.output_text.delta","delta":"synthetic"}),
            true,
            true,
            None,
        ),
        (
            "response.completed",
            json!({"response":{"status":"completed","output":[{"type":"message"}]}}),
            false,
            true,
            Some(TerminalOutcome::Success),
        ),
    ] {
        let event = parse_sse_event(format!("event: {name}\ndata: {payload}\n\n").as_bytes());
        assert_eq!(event.outcome, outcome, "{payload}");
        assert_eq!(event.has_output_delta(), delta, "{payload}");
        assert_eq!(event.semantic_output(), semantic, "{payload}");
        assert_eq!(event.has_generation_evidence(), semantic, "{payload}");
    }
}

#[test]
fn interactions_deltas_snapshots_and_signatures_keep_separate_signals() {
    for (payload, delta, semantic, generated) in [
        (
            json!({"event_type":"step.delta","delta":{"type":"text","text":"synthetic"}}),
            true,
            true,
            true,
        ),
        (
            json!({"event_type":"step.delta","delta":{"type":"thought_signature","signature":"opaque"}}),
            false,
            false,
            true,
        ),
        (
            json!({"event_type":"interaction.completed","interaction":{
                "status":"completed","steps":[{"type":"model_output","content":[{"text":"synthetic"}]}]
            }}),
            false,
            true,
            true,
        ),
        (
            json!({"event_type":"interaction.status_update","status":"in_progress",
                "steps":[{"type":"model_output","content":[{"text":"synthetic"}]}]}),
            false,
            false,
            true,
        ),
        (
            json!({"event_type":"interaction.status_update","status":"in_progress"}),
            false,
            false,
            false,
        ),
    ] {
        let event = parse_sse_event(format!("data: {payload}\n\n").as_bytes());
        assert!(event.json_output().is_none(), "{payload}");
        assert_eq!(event.has_output_delta(), delta, "{payload}");
        assert_eq!(event.semantic_output(), semantic, "{payload}");
        assert_eq!(event.has_generation_evidence(), generated, "{payload}");
    }
}

#[test]
fn interactions_snapshot_is_determined_by_the_wire_event() {
    let mut event = parse_sse_event(
        b"data: {\"event_type\":\"interaction.status_update\",\"status\":\"in_progress\",\"steps\":[{\"type\":\"function_call\",\"id\":\"call\",\"name\":\"lookup\"}]}\n\n",
    );
    event.outcome = Some(TerminalOutcome::Success);
    assert!(event.has_generation_evidence());
    assert!(event.take_response().is_none());
}

#[test]
fn messages_thinking_counts_as_output_without_counting_an_opaque_signature() {
    for (delta, expected) in [
        (
            serde_json::json!({"type":"thinking_delta","thinking":"Synthetic reasoning"}),
            true,
        ),
        (
            serde_json::json!({"type":"thinking_delta","thinking":""}),
            false,
        ),
        (
            serde_json::json!({"type":"signature_delta","signature":"synthetic-signature"}),
            false,
        ),
    ] {
        let payload = serde_json::json!({"type":"content_block_delta","index":0,"delta":delta});
        let parsed = parse_sse_event(format!("data: {payload}\n\n").as_bytes());
        assert_eq!(parsed.has_output_delta(), expected);
        assert_eq!(parsed.semantic_output(), expected);
    }
}

#[test]
fn multiline_json_keeps_data_lines_with_all_sse_line_endings() {
    for ending in ["\n", "\r\n", "\r"] {
        let frame = format!(
            "event: response.output_text.delta{ending}data: {{\"type\":{ending}data: \"response.output_text.delta\",{ending}data: \"delta\":\"synthetic\"}}{ending}{ending}"
        );
        let event = parse_sse_event(frame.as_bytes());
        assert!(event.has_data && event.valid && event.semantic_output());
        assert_eq!(event.event_payload.unwrap()["delta"], "synthetic");
    }
}

#[test]
fn repeated_events_with_mixed_cr_separators_are_not_one_json_payload() {
    let mut bytes = Vec::new();
    for index in 0..5 {
        let ending = if index == 4 { "\n\n" } else { "\n\r" };
        bytes.extend_from_slice(format!("event: response.created\ndata: {{\"type\":\"response.created\",\"sequence_number\":{index}}}{ending}").as_bytes());
    }
    let mut count = 0;
    while let Some(frame) = crate::protocol::take_sse_event(&mut bytes) {
        let event = parse_sse_event(&frame);
        assert!(event.valid);
        assert_eq!(event.event_payload.unwrap()["sequence_number"], count);
        count += 1;
    }
    assert_eq!(count, 5);
    assert!(bytes.is_empty());
}

#[test]
fn raw_responses_compaction_delta_is_forwarded_without_stream_invalid() {
    let raw = b"encrypted-compaction-fragment";
    let event = parse_sse_event(
        b"event: response.compaction.delta\ndata: encrypted-compaction-fragment\n\n",
    );

    assert!(event.has_data);
    assert!(event.valid);
    assert_eq!(event.outcome, None);
    assert_eq!(event.raw_data.as_deref(), Some(raw.as_slice()));
}

#[test]
fn json_responses_compaction_data_keeps_the_original_bytes() {
    let event = parse_sse_event(
        b"event: response.compaction.delta\ndata: { \"type\": \"response.compaction.delta\", \"opaque\": true }\n\n",
    );

    assert!(event.valid);
    assert_eq!(
        event.raw_data.as_deref(),
        Some(b"{ \"type\": \"response.compaction.delta\", \"opaque\": true }".as_slice())
    );
    assert_eq!(
        event
            .event_payload
            .as_ref()
            .and_then(|value| value.get("opaque")),
        Some(&Value::Bool(true))
    );
}

#[test]
fn sse_only_compaction_marker_does_not_change_json_replay_classification() {
    let data = br#"{"type":"response.created","response":{"id":"resp_synthetic"}}"#;
    let frame = [
        b"event: response.compaction.delta\ndata: ",
        data.as_slice(),
        b"\n\n",
    ]
    .concat();
    let event = parse_sse_event(&frame);
    assert!(event.is_compaction);
    assert_eq!(event.raw_data.as_deref(), Some(data.as_slice()));
    assert!(!event.semantic_output());
    assert!(!event.has_generation_evidence());

    let mut capture = NativeReplayCapture::default();
    capture.observe_event(event.event_payload.as_ref().unwrap(), event.json_output());
    let snapshot = json!({"id":"resp_synthetic","output":[]});
    assert_eq!(capture.finish(Some(snapshot.clone()), None), Some(snapshot));
}

#[test]
fn compaction_output_items_are_opaque_non_output_events() {
    for item_type in ["compaction", "compaction_summary"] {
        let event = parse_sse_event(
            format!(
                "event: response.output_item.done\ndata: {{\"type\":\"response.output_item.done\",\"item\":{{\"type\":\"{item_type}\",\"encrypted_content\":\"opaque\"}}}}\n\n"
            )
            .as_bytes(),
        );

        assert!(event.valid);
        assert!(event.is_compaction);
        assert!(!event.semantic_output());
        assert!(event.completed_output_item().is_some());
        assert!(event.raw_data.is_some());
    }
}

#[test]
fn completed_non_compaction_output_item_commits_generation() {
    let event = parse_sse_event(
        b"data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"message\",\"content\":[]}}\n\n",
    );

    assert!(event.valid);
    assert!(!event.is_compaction);
    assert!(event.semantic_output());
}

#[test]
fn response_snapshots_preserve_their_protocol_envelope_after_usage_observation() {
    for (payload, snapshot_path, usage_path) in [
        (
            json!({"type":"response.completed","response":{
                "id":"resp_test","status":"completed","output":[],"usage":{"input_tokens":4},
                "extension":{"opaque":"synthetic"}
            }}),
            "/response",
            "/response/usage",
        ),
        (
            json!({"event_type":"interaction.completed","interaction":{
                "id":"inter_test","status":"completed","usage":{"total_input_tokens":4}
            },"extension":{"opaque":"synthetic"}}),
            "",
            "/interaction/usage",
        ),
    ] {
        let mut event = parse_sse_event(format!("data: {payload}\n\n").as_bytes());
        assert_eq!(event.outcome, Some(TerminalOutcome::Success));
        assert_eq!(event.reported_usage(), payload.pointer(usage_path));
        assert_eq!(
            event.take_response().as_ref(),
            payload.pointer(snapshot_path)
        );
        assert!(event.take_response().is_none());
    }
}

#[test]
fn malformed_non_compaction_event_remains_invalid() {
    let event = parse_sse_event(b"event: response.output_text.delta\ndata: {broken\n\n");

    assert!(event.has_data);
    assert!(!event.valid);
}

#[test]
fn completed_event_cannot_override_an_explicit_noncompleted_response_status() {
    for (status, expected) in [
        ("failed", TerminalOutcome::Failure),
        ("incomplete", TerminalOutcome::Incomplete),
        ("in_progress", TerminalOutcome::Failure),
    ] {
        let data = serde_json::json!({
            "type": "response.completed",
            "response": {"status": status}
        });
        let event = parse_sse_event(format!("data: {data}\n\n").as_bytes());
        assert_eq!(event.outcome, Some(expected), "{status}");
        assert!(event.error_category.is_some(), "{status}");
    }
}

#[test]
fn gemini_filter_and_token_limit_are_incomplete_but_unknown_terminal_is_not() {
    for data in [
        r#"{"promptFeedback":{"blockReason":"SAFETY"},"candidates":[]}"#,
        r#"{"candidates":[{"finishReason":"SAFETY"}]}"#,
        r#"{"candidates":[{"finishReason":"MAX_TOKENS"}]}"#,
    ] {
        let event = parse_sse_event(format!("data: {data}\n\n").as_bytes());
        assert_eq!(event.outcome, Some(TerminalOutcome::Incomplete), "{data}");
        assert_eq!(event.error_category, Some(error_codes::RESPONSE_INCOMPLETE));
    }
    for data in [
        r#"{"candidates":[]}"#,
        r#"{"candidates":[{"finishReason":"NEW_REASON"}]}"#,
        r#"{"promptFeedback":{"blockReason":"NEW_REASON"}}"#,
        r#"{"promptFeedback":{"blockReason":"NEW_REASON"},"candidates":[{"finishReason":"SAFETY"}]}"#,
    ] {
        let event = parse_sse_event(format!("data: {data}\n\n").as_bytes());
        assert_eq!(event.outcome, None, "{data}");
    }
    let with_error = parse_sse_event(
        br#"data: {"error":{"code":500},"candidates":[{"finishReason":"SAFETY"}]}

"#,
    );
    assert_eq!(with_error.outcome, Some(TerminalOutcome::Failure));
}

#[test]
fn native_gemini_media_and_code_parts_are_semantic_output() {
    for part in [
        serde_json::json!({"inlineData":{"mimeType":"image/png","data":"YQ=="}}),
        serde_json::json!({"fileData":{"mimeType":"image/png","fileUri":"gs://example/image"}}),
        serde_json::json!({"executableCode":{"language":"PYTHON","code":"print(1)"}}),
        serde_json::json!({"codeExecutionResult":{"outcome":"OUTCOME_OK","output":"1"}}),
    ] {
        let frame = format!(
            "data: {}\n\n",
            serde_json::json!({"candidates":[{"content":{"parts":[part]}}]})
        );
        assert!(parse_sse_event(frame.as_bytes()).semantic_output());
    }
    let metadata = serde_json::json!({
        "candidates":[{"content":{"parts":[{"thoughtSignature":"opaque"}]},"finishReason":"STOP"}]
    });
    let metadata_only = parse_sse_event(format!("data: {metadata}\n\n").as_bytes());
    assert!(!metadata_only.semantic_output());
}

#[test]
fn empty_incomplete_requires_explicit_zero_tokens_and_no_output() {
    let empty = serde_json::json!({
        "type": "response.incomplete",
        "response": {"output": [], "usage": {"output_tokens": 0}}
    });
    assert!(is_empty_responses_terminal(&empty, false, 0));

    let decimal_zero = serde_json::json!({
        "type": "response.incomplete",
        "response": {"output": [], "usage": {"output_tokens": 0.0}}
    });
    assert!(!is_empty_responses_terminal(&decimal_zero, false, 0));
    assert!(!is_empty_responses_terminal(&empty, true, 0));
    assert!(!is_empty_responses_terminal(&empty, false, 1));
}

#[test]
fn empty_completed_also_detected_as_silent_failure() {
    let empty_completed = serde_json::json!({
        "type": "response.completed",
        "response": {"output": [], "usage": {"output_tokens": 0}}
    });
    assert!(is_empty_responses_terminal(&empty_completed, false, 0));
    // If output was seen during streaming, it is not a silent failure.
    assert!(!is_empty_responses_terminal(&empty_completed, true, 0));
    // If output items were completed, it is not a silent failure.
    assert!(!is_empty_responses_terminal(&empty_completed, false, 1));
    // Non-zero tokens mean the model did generate something.
    let nonzero = serde_json::json!({
        "type": "response.completed",
        "response": {"output": [], "usage": {"output_tokens": 5}}
    });
    assert!(!is_empty_responses_terminal(&nonzero, false, 0));
}

#[test]
fn only_the_served_model_field_marks_a_degraded_route() {
    for (payload, rejected) in [
        (
            json!({"type":"response.created","response":{"model":"gpt-6-astra-degrade2-luna"}}),
            true,
        ),
        (json!({"model":"DEGRADE1"}), true),
        (
            json!({"type":"response.created","response":{"model":"gpt-6-astra","instructions":"mention degrade2"}}),
            false,
        ),
        (json!({"model":"degrade"}), false),
    ] {
        assert_eq!(served_model_is_rejected(&payload, ""), rejected);
    }
}

#[test]
fn served_model_identity_keeps_distinct_models_and_accepts_snapshots() {
    for (served, expected, rejected) in [
        ("gpt-5.6-luna", "gpt-6-astra", true),
        ("gpt-5.6-sol-max", "gpt-5.6-sol", true),
        ("gpt-6-astra-2026-09-04", "gpt-6-astra", false),
        ("gpt-6-astra", "gpt-6-astra-20260904", false),
        (" OPENAI/GPT-6-ASTRA ", "gpt-6-astra", false),
        (" vendor / модель-2026-09-04 ", "модель", false),
        ("gpt-6-astra-2026-0904", "gpt-6-astra", true),
        ("gpt-6-astra-2026-9-04", "gpt-6-astra", true),
        ("gpt-6-astra-preview", "gpt-6-astra", true),
        ("", "gpt-6-astra", false),
        ("gpt-6-astra", "", false),
        ("degrade2", "", true),
    ] {
        for value in [
            json!({"model": served}),
            json!({"response": {"model": served}}),
            json!({"event_type":"interaction.created", "interaction": {"model": served}}),
        ] {
            assert_eq!(
                served_model_is_rejected(&value, expected),
                rejected,
                "{served} vs {expected}"
            );
        }
    }
    assert!(!served_model_is_rejected(
        &json!({"model": null}),
        "gpt-6-astra"
    ));
    assert!(!served_model_is_rejected(
        &json!({"delta": "gpt-5.6-luna degrade2"}),
        "gpt-6-astra"
    ));
}
#[test]
fn provider_policy_rejection_is_not_reclassified_as_model_mismatch() {
    let payload = serde_json::json!({
        "type": "response.failed",
        "response": {"model": "gpt-5.6-luna", "error": {
            "code": "insufficient_quota", "message": "This request was blocked by our usage policy."
        }}
    });
    assert!(!served_model_is_rejected(&payload, "gpt-6-astra"));
}

#[test]
fn sse_model_guard_distinguishes_payload_refusals_from_local_terminals() {
    let mut payload = json!({"model":"synthetic-other","status":403});
    for rejected in [true, false] {
        let frame = format!("event: error\ndata: {payload}\n\n");
        let terminal = parse_sse_event(frame.as_bytes());
        assert_eq!(terminal.outcome, Some(TerminalOutcome::Failure));
        assert_eq!(
            terminal.rejects_served_model(Some("synthetic-model")),
            rejected
        );
        payload["type"] = json!("error");
    }

    let frame = br#"data: {"type":"response.completed","response":{"model":"synthetic-other","status":"completed"}}

"#;
    let terminal = parse_sse_event(frame);
    assert_eq!(terminal.error_category, Some(error_codes::STREAM_INVALID));
    assert!(terminal.rejects_served_model(Some("synthetic-model")));
}

#[test]
fn interactions_model_guard_uses_embedded_error_without_reclassifying_it() {
    let frame = br#"data: {"event_type":"error","interaction":{"model":"synthetic-other"},"error":{"code":"permission_denied"}}

"#;
    let terminal = parse_sse_event(frame);
    assert_eq!(terminal.outcome, Some(TerminalOutcome::Failure));
    assert_eq!(terminal.error_status, Some(StatusCode::FORBIDDEN));
    assert!(!terminal.rejects_served_model(Some("synthetic-model")));
}

#[test]
fn messages_fallback_metadata_cannot_silently_substitute_the_requested_model() {
    for payload in [
        json!({"type":"message_start","message":{"model":"claude-other"}}),
        json!({"type":"content_block_start","index":0,"content_block":{
            "type":"fallback","from":{"model":"claude-requested"},"to":{"model":"claude-other"}}}),
        json!({"type":"message_delta","usage":{"iterations":[
            {"type":"message","model":"claude-requested"},
            {"type":"fallback_message","model":"claude-other"}]}}),
        json!({"type":"message","model":"claude-requested","content":[
            {"type":"fallback","from":{"model":"claude-requested"},"to":{"model":"claude-other"}}]}),
    ] {
        assert!(
            served_model_is_rejected(&payload, "claude-requested"),
            "{payload}"
        );
    }
    for payload in [
        json!({"type":"message_start","message":{"model":"claude-requested"}}),
        json!({"type":"content_block_start","content_block":{
            "type":"text","text":"claude-other","to":{"model":"claude-other"}}}),
        json!({"type":"message_delta","delta":{"to":{"model":"claude-other"}}}),
        json!({"type":"response.completed","response":{"model":"claude-requested","output":[
            {"type":"message","content":[{"type":"fallback","to":{"model":"claude-other"}}]}]}}),
    ] {
        assert!(
            !served_model_is_rejected(&payload, "claude-requested"),
            "{payload}"
        );
    }
}

#[test]
fn translated_errors_use_client_envelopes_and_settle_with_original_diagnostics() {
    for code in [
        crate::error_codes::UPSTREAM_ROUTE_DEGRADED,
        crate::error_codes::STREAM_EVENT_TOO_LARGE,
    ] {
        let rejection = json!({"error": {"type":"stream_error", "code":code, "message":"Synthetic stream rejection"}});
        let preserved = super::preserved_stream_error(&rejection).unwrap();
        for (wire, payload, path, expected_code) in [
            (
                WireApi::Responses,
                json!({"type":"response.failed","response":{"error":{}}}),
                "/response/error/code",
                json!(code),
            ),
            (
                WireApi::Messages,
                json!({"type":"error","error":{}}),
                "/error/details/error_code",
                json!(code),
            ),
            (
                WireApi::ChatCompletions,
                json!({"error":{}}),
                "/error/code",
                json!(code),
            ),
            (
                WireApi::Gemini,
                json!({"error":{}}),
                "/error/code",
                json!(preserved.status.as_u16()),
            ),
            (
                WireApi::GeminiInteractions,
                json!({"event_type":"error","error":{}}),
                "/error/code",
                json!(if preserved.status == StatusCode::NOT_FOUND {
                    "not_found"
                } else {
                    "bad_gateway"
                }),
            ),
        ] {
            let bytes = format!("data: {payload}\n\n").into_bytes();
            let result = super::rewrite_bridge_failure(wire, bytes, Some(&preserved));
            assert_eq!(
                result.starts_with(b"event: "),
                payload.get("type").is_some() || payload.get("event_type").is_some()
            );
            let terminal = super::parse_sse_event(&result);
            assert_eq!(terminal.outcome, Some(TerminalOutcome::Failure));
            assert_eq!(
                terminal.event_payload.unwrap().pointer(path),
                Some(&expected_code)
            );

            let mut event = crate::gateway::test_support::test_usage_event();
            event.http_status = 200;
            event.success = false;
            let mut capture = super::super::upstream_usage::UpstreamUsage::new(event.clone(), None);
            assert!(capture.observe(format!("data: {rejection}\n\n").as_bytes()));
            capture.apply_failure(&mut event, &mut RateLimitBodyHint::default());
            assert_eq!(event.error_category.as_deref(), Some(code));
            assert_eq!(event.http_status, preserved.status.as_u16());
            let details = event.upstream_error.unwrap();
            assert_eq!(details.code.as_deref(), Some(code));
            assert_eq!(details.http_status, Some(200));
        }
    }
}

#[test]
fn bridge_adapts_errors_to_the_clients_wire_shape() {
    let upstream =
        json!({"type":"error","error":{"type":"overloaded_error","message":"Synthetic overload"}});
    let preserved = super::preserved_stream_error(&upstream).unwrap();
    for (wire, original, expected, prefix) in [
        (
            WireApi::Messages,
            json!({"type":"error","error":{"type":"api_error"}}),
            json!({"type":"error","error":{"type":"overloaded_error","message":"Synthetic overload",
                "details":{"error_code":"server_is_overloaded"}}}),
            "event: error\n",
        ),
        (
            WireApi::Gemini,
            json!({"error":{"code":502,"status":"UNAVAILABLE"}}),
            json!({"error":{"code":503,"status":"UNAVAILABLE","message":"Synthetic overload"}}),
            "data: ",
        ),
        (
            WireApi::GeminiInteractions,
            json!({"event_type":"error","error":{"code":"bad_gateway"}}),
            json!({"event_type":"error","error":{"code":"service_unavailable","message":"Synthetic overload"}}),
            "event: error\n",
        ),
    ] {
        let bytes = format!("data: {original}\n\n").into_bytes();
        let result = super::rewrite_bridge_failure(wire, bytes, Some(&preserved));
        assert!(result.starts_with(prefix.as_bytes()));
        let decoded: Value = serde_json::from_slice(&crate::protocol::sse_data(&result)).unwrap();
        assert_eq!(decoded, expected);
        assert_eq!(
            super::parse_sse_event(&result).outcome,
            Some(TerminalOutcome::Failure)
        );
    }
}
