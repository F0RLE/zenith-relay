use super::*;
use axum::http::header::RETRY_AFTER;
use serde_json::json;

fn event_terminal(payload: &Value) -> super::super::EventTerminal {
    super::super::events::inspect_event(payload).1
}

#[test]
fn only_upstream_incomplete_failures_cool_the_candidate() {
    assert!(incomplete_requires_cooldown("upstream_websocket_closed"));
    assert!(incomplete_requires_cooldown("websocket_idle_timeout"));
    assert!(!incomplete_requires_cooldown("client_cancelled"));
    assert!(!incomplete_requires_cooldown("invalid_request"));
}

#[test]
fn response_incomplete_is_terminal_but_not_slot_success() {
    let terminal = event_terminal(&json!({
        "type": "response.incomplete",
        "response": {
            "id": "resp_incomplete",
            "status": "incomplete",
            "incomplete_details": {"reason": "max_output_tokens"}
        }
    }));

    assert_eq!(terminal.outcome, Some(TerminalOutcome::Incomplete));
    assert_eq!(terminal.error_category, Some("response_incomplete"));
    assert!(!incomplete_requires_cooldown("response_incomplete"));
}

#[test]
fn completed_websocket_event_does_not_override_an_explicit_failed_status() {
    let terminal = event_terminal(&json!({
        "type": "response.completed",
        "response": {"id": "resp_failed", "status": "failed"}
    }));
    assert_eq!(terminal.outcome, Some(TerminalOutcome::Failure));
    assert_eq!(
        terminal.error_category,
        Some(crate::error_codes::UPSTREAM_TERMINAL)
    );
}

#[test]
fn responses_terminal_classification_matches_sse_and_websocket() {
    use crate::error_codes;
    use crate::gateway::streaming::parse_sse_event;
    use crate::gateway::websocket::resolved_terminal_failure;

    let usage = json!({"input_tokens": 5, "output_tokens": 2});
    for (payload, outcome, category) in [
        (json!({"type":"response.in_progress"}), None, None),
        (
            json!({"type":"response.completed","response":{
                "status":"completed","output":[],"usage":usage
            }}),
            Some(TerminalOutcome::Success),
            None,
        ),
        (
            json!({"type":"response.done","response":{
                "status":"incomplete","output":[],"usage":usage
            }}),
            Some(TerminalOutcome::Incomplete),
            Some(error_codes::RESPONSE_INCOMPLETE),
        ),
        (
            json!({"type":"response.completed","response":{"status":"incomplete","output":[]}}),
            Some(TerminalOutcome::Incomplete),
            Some(error_codes::RESPONSE_INCOMPLETE),
        ),
        (
            json!({"type":"response.completed","status":"incomplete","output":[]}),
            Some(TerminalOutcome::Failure),
            Some(error_codes::STREAM_INVALID),
        ),
        (
            json!({"type":"response.completed","response":{"status":"completed"}}),
            Some(TerminalOutcome::Failure),
            Some(error_codes::STREAM_INVALID),
        ),
        (
            json!({"type":"response.completed","status":403,"response":{
                "status":"incomplete","output":[],"usage":usage,
                "error":{"code":"content_policy_violation","message":"Synthetic rejection"}
            }}),
            Some(TerminalOutcome::Failure),
            Some(error_codes::UPSTREAM_CONTENT_POLICY),
        ),
    ] {
        let websocket = event_terminal(&payload);
        let sse = parse_sse_event(format!("data: {payload}\n\n").as_bytes());
        assert_eq!(
            (sse.outcome, sse.error_category),
            (outcome, category),
            "{payload}"
        );
        assert_eq!(
            (websocket.outcome, websocket.error_category),
            (outcome, category),
            "{payload}"
        );
        assert_eq!(sse.reported_usage(), payload.pointer("/response/usage"));
        if category == Some(error_codes::UPSTREAM_CONTENT_POLICY) {
            assert_eq!(sse.error_status, Some(StatusCode::FORBIDDEN));
            assert_eq!(
                resolved_terminal_failure(&websocket),
                (StatusCode::FORBIDDEN, error_codes::UPSTREAM_CONTENT_POLICY)
            );
        }
    }
}

#[test]
fn websocket_setup_events_do_not_commit_route_ownership() {
    assert!(!visible_output_payload(
        br#"{"type":"response.created","response":{"id":"resp_1"}}"#
    ));
    assert!(!visible_output_payload(
        br#"{"type":"response.in_progress","response":{"id":"resp_1"}}"#
    ));
    assert!(visible_output_payload(
        br#"{"type":"response.output_text.delta","delta":"hello"}"#
    ));
    assert!(!visible_output_payload(
        br#"{"type":"response.compaction.delta","opaque":true}"#
    ));
    assert!(!visible_output_payload(
        br#"{"type":"response.output_item.done","item":{"type":"compaction","encrypted_content":"opaque"}}"#
    ));
}

#[test]
fn websocket_unknown_or_malformed_frames_are_conservative() {
    assert!(visible_output_payload(
        br#"{"type":"response.future_output_event"}"#
    ));
    assert!(visible_output_payload(b"not-json"));
}

#[test]
fn http_fallback_preserves_opaque_compaction_data() {
    let terminal = super::super::parse_sse_event(
        b"event: response.compaction.delta\ndata: encrypted-compaction-fragment\n\n",
    );
    let data_pointer = terminal.raw_data.as_ref().unwrap().as_ptr();
    let message = fallback_event_message(terminal, None, ErrorOrigin::Account)
        .ok()
        .flatten()
        .expect("opaque compaction must produce a WebSocket message");

    assert!(!message.visible_output);
    match message.message {
        axum::extract::ws::Message::Text(text) => {
            assert_eq!(text.to_string(), "encrypted-compaction-fragment");
            assert_eq!(text.as_bytes().as_ptr(), data_pointer);
        }
        other => assert!(
            matches!(other, axum::extract::ws::Message::Text(_)),
            "UTF-8 compaction data should remain a text message"
        ),
    }
}

#[test]
fn http_fallback_moves_non_utf8_compaction_data_into_a_binary_frame() {
    let terminal =
        super::super::parse_sse_event(b"event: response.compaction.delta\ndata: \xff\xfe\n\n");
    let data_pointer = terminal.raw_data.as_ref().unwrap().as_ptr();
    let message = fallback_event_message(terminal, None, ErrorOrigin::Account)
        .ok()
        .flatten()
        .expect("opaque compaction must produce a WebSocket message");
    assert!(!message.visible_output);
    let axum::extract::ws::Message::Binary(bytes) = message.message else {
        panic!("non-UTF-8 compaction must remain binary");
    };
    assert_eq!(bytes.as_ref(), b"\xff\xfe");
    assert_eq!(bytes.as_ptr(), data_pointer);
}

#[test]
fn named_http_fallback_scopes_json_compaction_but_rejects_unroutable_raw_data() {
    let json_terminal = super::super::parse_sse_event(
        br#"event: response.compaction.delta
data: {"type":"response.compaction.delta","delta":"opaque","stream_id":"other"}

"#,
    );
    let message = fallback_event_message(json_terminal, Some("main"), ErrorOrigin::Account)
        .ok()
        .flatten()
        .expect("named compaction JSON must be forwarded");
    assert!(!message.visible_output);
    let text = match message.message {
        axum::extract::ws::Message::Text(text) => Some(text),
        _ => None,
    }
    .expect("JSON compaction must be a text frame");
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["delta"], "opaque");
    assert_eq!(value["stream_id"], "main");

    let raw_terminal = super::super::parse_sse_event(
        b"event: response.compaction.delta\ndata: encrypted-compaction-fragment\n\n",
    );
    assert!(fallback_event_message(raw_terminal, Some("main"), ErrorOrigin::Account).is_err());
}

#[test]
fn http_fallback_classification_matches_the_forwarded_frame() {
    for payload in [
        json!({"type":"response.created","response":{"id":"resp_synthetic"}}),
        json!({"type":"response.future_output_event"}),
        json!({"type":"response.output_text.delta","delta":""}),
        json!({"type":"response.output_text.delta","delta":"hello"}),
        json!({"type":"response.function_call_arguments.delta","delta":"{"}),
        json!({"type":"response.compaction.delta","delta":"opaque"}),
        json!({"type":"error","message":"Synthetic refusal"}),
        json!({"event_type":"step.delta","delta":{"type":"text","text":"synthetic"}}),
    ] {
        let wire = format!("data: {payload}\n\n");
        for stream_id in [None, Some("main")] {
            let terminal = super::super::parse_sse_event(wire.as_bytes());
            let message = fallback_event_message(terminal, stream_id, ErrorOrigin::Account)
                .ok()
                .flatten()
                .expect("synthetic JSON event must produce a fallback frame");
            let axum::extract::ws::Message::Text(text) = message.message else {
                unreachable!()
            };
            assert_eq!(
                message.visible_output,
                visible_output_payload(text.as_bytes())
            );
        }
    }
}

#[test]
fn http_fallback_does_not_commit_response_setup_events() {
    let terminal = super::super::parse_sse_event(
        br#"data: {"type":"response.created","response":{"id":"resp_setup"}}

"#,
    );
    let message = fallback_event_message(terminal, None, ErrorOrigin::Account)
        .ok()
        .flatten()
        .expect("setup event must still be forwarded");

    assert!(!message.visible_output);
}

#[test]
fn http_fallback_prefixes_terminal_errors_for_the_selected_account() {
    for stream_id in [None, Some("main")] {
        let terminal = super::super::parse_sse_event(
            br#"event: response.failed
data: {"type":"response.failed","response":{"error":{"code":"server_error","message":"connection closed"}}}

"#,
        );
        let message = fallback_event_message(terminal, stream_id, ErrorOrigin::Account)
            .ok()
            .flatten()
            .expect("terminal failure should be forwarded");
        let text = match message.message {
            axum::extract::ws::Message::Text(text) => text,
            other => panic!("expected text WebSocket frame, got {other:?}"),
        };
        let payload: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            payload["response"]["error"]["message"],
            "Account: connection closed"
        );
    }
}

#[test]
fn absolute_usage_reset_retains_its_millisecond_deadline() {
    let observed = crate::unix_time_ms();
    let reset = observed + 120_123;
    let value = json!({
        "type": "error",
        "body": {"error": {"type": "usage_limit_reached", "resets_at": reset}}
    });
    let terminal = event_terminal(&value);
    assert!(terminal.headers.get(RETRY_AFTER).is_none());
    let clock = terminal.body_hint.retry_clock_for_account(true).unwrap();
    assert_eq!(clock.not_before_ms, reset);
    assert!((observed..=crate::unix_time_ms()).contains(&clock.observed_at_ms.unwrap()));
}

#[test]
fn terminal_errors_never_keep_a_success_status() {
    for (status, expected) in [
        (200, StatusCode::BAD_GATEWAY),
        (429, StatusCode::TOO_MANY_REQUESTS),
    ] {
        let terminal = event_terminal(&json!({"type": "error", "status": status}));
        assert_eq!(terminal.status, StatusCode::from_u16(status).ok());
        assert_eq!(terminal.attempt_failure(false).status, expected);
    }
}

#[test]
fn invalid_prompt_keeps_its_code_after_visible_websocket_output() {
    let value = json!({"type":"response.failed","response":{"status":"failed","error":{
        "type":"invalid_request_error", "code":"invalid_prompt",
        "message":"Provider: Invalid prompt: private"
    }}});
    let terminal = event_terminal(&value);
    let attempt = terminal.attempt_failure(true);
    assert_eq!(attempt.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        attempt.execution,
        crate::scheduler::rotation::ExecutionObservation::committed()
    );
    let failure =
        GatewayFailure::classified(attempt.status, attempt.category, ErrorOrigin::Account)
            .with_upstream_error(terminal.upstream_error);
    let event = super::super::failure::gateway_error_event(&failure, None, None);
    assert_eq!(event["error"]["code"], "invalid_prompt");
    assert_eq!(
        event["error"]["message"],
        "Account: Invalid prompt (invalid_prompt)"
    );
    assert_eq!(
        event["error"]["zenith_relay"]["category"],
        "upstream_invalid_request"
    );
}

#[test]
fn websocket_terminal_and_handshake_keep_original_failure_details() {
    let value = json!({"type": "response.failed", "response": {"error": {
        "code": "future_constraint", "type": "validation_error", "message": "Invalid field: temperature"
    }}});
    let terminal = event_terminal(&value);
    let details = terminal.upstream_error.unwrap();
    assert_eq!(details.code.as_deref(), Some("future_constraint"));
    assert_eq!(details.http_status, None);
    let failure = GatewayFailure::classified(
        StatusCode::BAD_REQUEST,
        "upstream_invalid_request",
        ErrorOrigin::Account,
    )
    .with_upstream_error(Some(details));
    let event = super::super::failure::gateway_error_event(&failure, None, None);
    assert_eq!(
        event["error"]["message"],
        "Account: Invalid field: temperature"
    );
    let handshake = GatewayFailure::upstream_status(
        StatusCode::UNPROCESSABLE_ENTITY,
        Some(br#"{"error":{"code":"validation_error","message":"Invalid field: temperature"}}"#),
        ErrorOrigin::Account,
    );
    assert_eq!(handshake.status, StatusCode::BAD_REQUEST);
    assert_eq!(handshake.upstream_error.unwrap().http_status, Some(422));
}

#[test]
fn upstream_status_accepts_string_status_codes() {
    let value = json!({"type": "error", "status": "429", "body": {"status": 503}});
    let terminal = event_terminal(&value);
    assert_eq!(terminal.status, Some(StatusCode::TOO_MANY_REQUESTS));
    assert_eq!(
        terminal.error_category,
        Some(crate::error_codes::UPSTREAM_RATE_LIMITED)
    );
}

#[test]
fn websocket_retry_metadata_keeps_body_clocks_separate_from_actual_headers() {
    let value = json!({
        "body": {
            "error": {"resets_in_seconds": 45},
            "headers": {"x-codex-primary-used-percent": "99"}
        }
    });
    let headers = websocket_retry_headers(&value);

    assert!(headers.get(RETRY_AFTER).is_none());
    let terminal = event_terminal(&value);
    let clock = terminal.body_hint.retry_clock_for_account(true).unwrap();
    assert_eq!(clock.not_before_ms - clock.observed_at_ms.unwrap(), 45_000);
    assert_eq!(
        headers
            .get("x-codex-primary-used-percent")
            .and_then(|value| value.to_str().ok()),
        Some("99")
    );
    let value = json!({"response":{
        "error":{"resets_in_seconds":45},
        "headers":{"retry_after":"120"}
    }});
    let terminal = event_terminal(&value);
    assert_eq!(terminal.headers[RETRY_AFTER], "120");
    let clock = terminal.body_hint.retry_clock_for_account(true).unwrap();
    assert_eq!(clock.not_before_ms - clock.observed_at_ms.unwrap(), 120_000);
}

#[test]
fn websocket_retry_metadata_reads_nested_retry_after_only() {
    for payload in [
        json!({
            "type": "error", "status": 429,
            "error": {"headers": {"Retry-After": "120", "x-codex-primary-used-percent": "100"}}
        }),
        json!({
            "type": "error", "status": 429,
            "body": {"error": {"headers": {"retry_after": 120}}}
        }),
        json!({
            "type": "response.failed",
            "response": {"error": {"code": "server_is_overloaded", "headers": {"rEtRy-AfTeR": "120"}}}
        }),
    ] {
        let terminal = event_terminal(&payload);
        assert_eq!(terminal.outcome, Some(TerminalOutcome::Failure));
        assert_eq!(terminal.headers[RETRY_AFTER], "120");
        assert_eq!(terminal.headers.len(), 1);
        let clock = terminal.body_hint.retry_clock_for_account(true).unwrap();
        assert_eq!(clock.not_before_ms - clock.observed_at_ms.unwrap(), 120_000);
    }
}

#[test]
fn websocket_retry_metadata_preserves_outer_retry_after_precedence() {
    let mut payload = json!({
        "type": "error", "status": 429,
        "headers": {"Retry-After": "20"},
        "body": {"headers": {"retry_after": "30"}},
        "response": {
            "headers": {"retry-after": "40"},
            "error": {"headers": {"Retry-After": "120"}}
        }
    });
    for (path, seconds) in [
        ("/headers", "20"),
        ("/body/headers", "30"),
        ("/response/headers", "40"),
    ] {
        let headers = websocket_retry_headers(&payload);
        assert_eq!(headers[RETRY_AFTER], seconds, "{path}");
        *payload.pointer_mut(path).unwrap() = Value::Null;
    }

    payload["headers"] = json!({"Retry-After": null});
    let terminal = event_terminal(&payload);
    assert!(!terminal.headers.contains_key(RETRY_AFTER));
    assert!(terminal.body_hint.retry_clock_for_account(true).is_none());
}

#[test]
fn websocket_cooldown_failure_keeps_retry_metadata() {
    let failure = GatewayFailure::cooldown(1_700_000_120_000);

    assert_eq!(failure.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(failure.category, "all_candidates_cooling_down");
    assert_eq!(failure.retry_at_ms, Some(1_700_000_120_000));
    assert_eq!(failure.origin, ErrorOrigin::Relay);
}

#[test]
fn websocket_errors_keep_the_source_origin_and_unmapped_category() {
    let failure = GatewayFailure::classified(
        StatusCode::BAD_REQUEST,
        "upstream_invalid_request",
        ErrorOrigin::Account,
    );
    let event =
        super::super::failure::gateway_error_event(&failure, Some("relay-request-3"), Some("main"));

    assert_eq!(event["stream_id"], "main");

    assert_eq!(event["error"]["code"], "invalid_request");
    assert!(
        event["error"]["message"]
            .as_str()
            .is_some_and(|message| message.starts_with("Account: "))
    );
    assert_eq!(
        event["error"]["zenith_relay"]["category"],
        "upstream_invalid_request"
    );
    assert_eq!(event["error"]["zenith_relay"]["origin"], "account");
    assert_eq!(
        event["error"]["zenith_relay"]["request_id"],
        "relay-request-3"
    );
}

#[test]
fn websocket_missing_local_history_uses_the_client_full_request_recovery_code() {
    let failure = GatewayFailure::adapter(crate::AdapterError::continuation_missing());
    let event = super::super::failure::gateway_error_event(&failure, Some("synthetic"), None);

    assert_eq!(event["error"]["code"], "previous_response_not_found");
    assert_eq!(event["error"]["param"], "previous_response_id");
    assert_eq!(event["error"]["zenith_relay"]["origin"], "relay");
    assert_eq!(
        event["error"]["zenith_relay"]["category"],
        "adapter_continuation_missing"
    );

    let mismatch = GatewayFailure::adapter(crate::AdapterError::continuation_mismatch());
    let event = super::super::failure::gateway_error_event(&mismatch, None, None);
    assert_eq!(event["error"]["code"], "adapter_continuation_mismatch");
    assert!(event["error"]["param"].is_null());
}

#[test]
fn fallback_retains_local_category_parameter_and_retry_deadline() {
    let mut headers = HeaderMap::new();
    headers.insert(RETRY_AFTER, "30".parse().unwrap());
    let failure = GatewayFailure::local_http_error(
        StatusCode::TOO_MANY_REQUESTS,
        crate::error_codes::UPSTREAM_QUOTA_EXHAUSTED,
        ErrorOrigin::Account,
        Some(br#"{"error":{"message":"Account: Usage limit reached","param":"model"}}"#),
        &headers,
    );
    let event = super::super::failure::gateway_error_event(&failure, Some("relay-1"), None);
    assert_eq!(event["error"]["code"], "insufficient_quota");
    assert_eq!(event["error"]["param"], "model");
    assert_eq!(event["error"]["message"], "Account: Usage limit reached");
    assert_eq!(
        event["error"]["zenith_relay"]["category"],
        "upstream_quota_exhausted"
    );
    assert!(
        event["retry_at_ms"].as_u64().unwrap()
            > crate::unix_time_ms_at(std::time::SystemTime::now())
    );
}

#[test]
fn http_fallback_preserves_provider_and_account_error_origins() {
    let provider = Response::builder()
        .status(StatusCode::TOO_MANY_REQUESTS)
        .header(RELAY_ERROR_ORIGIN_HEADER, "provider")
        .body(Body::empty())
        .unwrap();
    assert_eq!(fallback_response_origin(&provider), ErrorOrigin::Provider);

    let account = Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .header(RELAY_ERROR_ORIGIN_HEADER, "account")
        .body(Body::empty())
        .unwrap();
    assert_eq!(fallback_response_origin(&account), ErrorOrigin::Account);
}

#[test]
fn http_fallback_rejects_unknown_or_untrusted_error_origins() {
    let unknown = Response::builder()
        .status(StatusCode::BAD_GATEWAY)
        .header(RELAY_ERROR_ORIGIN_HEADER, "external")
        .body(Body::empty())
        .unwrap();
    assert_eq!(fallback_response_origin(&unknown), ErrorOrigin::Relay);

    let upstream = Response::builder()
        .status(StatusCode::OK)
        .header(RELAY_UPSTREAM_ORIGIN_HEADER, "provider")
        .body(Body::empty())
        .unwrap();
    assert_eq!(fallback_response_origin(&upstream), ErrorOrigin::Provider);
}
#[test]
fn relayed_subscription_reset_does_not_become_a_websocket_retry_deadline() {
    let body = br#"{"error":{"type":"usage_limit_reached","resets_at":9999999999}}"#;
    let source = GatewayFailure::upstream_status(
        StatusCode::TOO_MANY_REQUESTS,
        Some(body),
        ErrorOrigin::Provider,
    );
    assert_eq!(source.retry_at_ms, None);
    let account = GatewayFailure::upstream_status(
        StatusCode::TOO_MANY_REQUESTS,
        Some(body),
        ErrorOrigin::Account,
    );
    assert!(account.retry_at_ms.is_some());
}
#[test]
fn websocket_terminal_request_refusals_keep_status_and_category() {
    use crate::error_codes;
    use crate::gateway::websocket::resolved_terminal_failure;

    for (code, status, category) in [
        (
            "context_length_exceeded",
            StatusCode::BAD_REQUEST,
            error_codes::UPSTREAM_CONTEXT_TOO_LARGE,
        ),
        (
            "context_length_exceeded",
            StatusCode::SERVICE_UNAVAILABLE,
            error_codes::UPSTREAM_UNAVAILABLE,
        ),
        (
            "invalid_access_program",
            StatusCode::BAD_REQUEST,
            error_codes::UPSTREAM_ACCESS_PROGRAM_INVALID,
        ),
        (
            "access_program_not_enabled",
            StatusCode::FORBIDDEN,
            error_codes::UPSTREAM_ACCESS_PROGRAM_NOT_ENABLED,
        ),
    ] {
        let payload = json!({"type":"error","status":status.as_u16(),"error":{"code":code}});
        let terminal = event_terminal(&payload);
        assert_eq!(terminal.outcome, Some(TerminalOutcome::Failure));
        assert_eq!(resolved_terminal_failure(&terminal), (status, category));
        let mut without_status = payload;
        without_status.as_object_mut().unwrap().remove("status");
        let terminal = event_terminal(&without_status);
        assert_eq!(
            terminal.error_category,
            Some(if code == "context_length_exceeded" {
                error_codes::UPSTREAM_CONTEXT_TOO_LARGE
            } else {
                category
            })
        );
    }
}
