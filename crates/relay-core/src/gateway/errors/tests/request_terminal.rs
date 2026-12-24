use super::*;

fn sse_terminal(event: &Value) -> crate::gateway::streaming::TerminalEvent {
    let frame = format!("event: error\ndata: {event}\n\n");
    crate::gateway::streaming::parse_sse_event(frame.as_bytes())
}

#[test]
fn hosted_outcome_wins_over_the_service_cause_on_every_wire() {
    for code in [
        error_codes::RELAY_OUTCOME_PENDING,
        error_codes::RELAY_UPSTREAM_FAILED,
    ] {
        let cause = "The service is overloaded. The request may have run.";
        for event in [
            json!({"type":"error","code":code,"message":cause}),
            json!({"error":{"type":"relay_error","code":code,"message":cause}}),
            json!({"event_type":"error","error":{"code":code,"message":cause}}),
            json!({"type":"error","error":{"type":"api_error","message":code,"relay_message":cause}}),
            json!({"error":{"status":"UNAVAILABLE","code":503,"message":code,"relay_message":cause}}),
            json!({"type":"response.failed","response":{"status":"failed","error":{"code":code,"message":cause}}}),
            json!({"type":"response.failed","error":null,"response":{"status":"failed","error":{"code":code,"message":cause}}}),
            json!({"type":"error","status":503,"body":{"error":{"code":code,"message":cause}}}),
        ] {
            let body = event.to_string();
            let failure = AttemptFailure::status_with_body(
                StatusCode::SERVICE_UNAVAILABLE,
                Some(body.as_bytes()),
            );
            assert_eq!(failure.category, code, "{event}");
            assert_eq!(failure.status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(failure.execution.certainty, ExecutionCertainty::Unknown);
            assert_eq!(failure.downstream_retry_advice(), Some(false));
            assert!(!failure_category_requires_cooldown(code));
            assert!(!retryable_failure(failure.status, code, false));
            let parsed = sse_terminal(&event);
            assert_eq!(parsed.error_category, Some(code), "{event}");
            assert_eq!(parsed.error_status, Some(StatusCode::SERVICE_UNAVAILABLE));
        }
    }
}

#[test]
fn service_failures_do_not_borrow_replay_permission_from_diagnostics() {
    for (status, category) in [
        (
            StatusCode::REQUEST_TIMEOUT,
            error_codes::UPSTREAM_REQUEST_TIMEOUT,
        ),
        (StatusCode::CONFLICT, error_codes::UPSTREAM_CONFLICT),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            error_codes::UPSTREAM_SERVER_ERROR,
        ),
        (StatusCode::BAD_GATEWAY, error_codes::UPSTREAM_BAD_GATEWAY),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            error_codes::UPSTREAM_UNAVAILABLE,
        ),
        (
            StatusCode::GATEWAY_TIMEOUT,
            error_codes::UPSTREAM_GATEWAY_TIMEOUT,
        ),
    ] {
        for body in [
            "server overloaded",
            r#"{"error":{"message":"The model is at capacity"}}"#,
            r#"{"error":{"type":"api_error","message":"overloaded"}}"#,
            r#"{"error":{"code":"service_unavailable","message":"invalid_api_key"}}"#,
            r#"{"error":{"code":"other","type":"rate_limit_error","message":"insufficient_quota"}}"#,
            r#"{"error":{"code":"other"},"response":{"error":{"code":"server_is_overloaded"}}}"#,
            r#"{"error":{"code":"other","co\u0064e":"server_is_overloaded"}}"#,
        ] {
            let failure = AttemptFailure::status_with_body(status, Some(body.as_bytes()));
            assert_eq!(failure.category, category, "{status}: {body}");
            assert_eq!(failure.status, status);
            assert_eq!(failure.execution.certainty, ExecutionCertainty::Unknown);
            assert!(!failure_category_affects_account_state(category));
            assert_eq!(failure.downstream_retry_advice(), Some(false));
        }
    }
}

#[test]
fn ambiguous_stream_code_cannot_replace_pending_execution_with_an_overload() {
    let frame =
        br#"data: {"type":"error","code":"relay_outcome_pending","code":"server_is_overloaded"}

"#;
    let terminal = crate::gateway::streaming::parse_sse_event(frame);
    let failure = terminal.into_body_failure(false).failure;
    assert_eq!(failure.category, error_codes::STREAM_INVALID);
    assert_eq!(failure.execution.certainty, ExecutionCertainty::Unknown);
}

#[test]
fn a_relay_retry_veto_survives_a_transient_code_and_retry_after() {
    let mut headers = HeaderMap::new();
    headers.insert("x-should-retry", HeaderValue::from_static("false"));
    headers.insert("retry-after", HeaderValue::from_static("15"));
    for (status, code) in [
        (StatusCode::TOO_MANY_REQUESTS, "rate_limit_exceeded"),
        (StatusCode::SERVICE_UNAVAILABLE, "server_is_overloaded"),
        (StatusCode::SERVICE_UNAVAILABLE, "model_at_capacity"),
    ] {
        let bytes = json!({"error":{"code":code}}).to_string();
        let body = RejectionBody::new(bytes.as_bytes());
        let refusal = AttemptFailure::from_rejection(status, &body, None);
        assert_eq!(refusal.execution.certainty, ExecutionCertainty::NotSent);
        let failure = AttemptFailure::from_rejection(status, &body, Some(&headers));
        assert_eq!(failure.category, refusal.category);
        assert_eq!(failure.execution.certainty, ExecutionCertainty::Unknown);
        assert_eq!(failure.downstream_retry_advice(), Some(false));
    }
}

#[test]
fn transient_codes_cannot_override_an_explicit_body_veto() {
    let mut headers = HeaderMap::new();
    headers.insert("x-should-retry", HeaderValue::from_static("true"));
    for payload in [
        json!({"type":"error","retryable":false,"error":{"code":"rate_limit_exceeded"}}),
        json!({"type":"error","error":{"code":"rate_limit_exceeded","retryable":false}}),
        json!({"type":"error","headers":{"X-Should-Retry":"false"},"error":{"code":"rate_limit_exceeded"}}),
    ] {
        let bytes = payload.to_string();
        for failure in [
            AttemptFailure::from_rejection(
                StatusCode::TOO_MANY_REQUESTS,
                &RejectionBody::new(bytes.as_bytes()),
                Some(&headers),
            ),
            sse_terminal(&payload).into_body_failure(false).failure,
        ] {
            assert_eq!(failure.category, error_codes::UPSTREAM_RATE_LIMITED);
            assert_eq!(failure.execution.certainty, ExecutionCertainty::Unknown);
            assert_eq!(failure.downstream_retry_advice(), Some(false));
        }
    }
}

#[test]
fn rate_limit_notice_is_not_a_confirmed_rejection() {
    let failure = AttemptFailure::status_with_body(
        StatusCode::TOO_MANY_REQUESTS,
        Some(br#"{"error":{"code":"unknown","code":"rate_limit_exceeded"}}"#),
    );
    assert_eq!(failure.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(failure.execution.certainty, ExecutionCertainty::Unknown);
    for json in [
        r#"{"type":"response.failed","response":{"error":{"message":"Too many requests"}}}"#,
        r#"{"type":"error","error":{"code":"other","code":"rate_limit_exceeded"}}"#,
    ] {
        let sse = format!("data: {json}\n\n");
        for (body, stream) in [(json, false), (sse.as_str(), true)] {
            let failure = crate::gateway::response::completed_upstream_response(
                body.as_bytes(),
                stream,
                None,
            )
            .unwrap_err()
            .failure;
            assert_eq!(failure.status, StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(failure.execution.certainty, ExecutionCertainty::Unknown);
            assert_eq!(failure.downstream_retry_advice(), Some(false));
        }
    }
}

#[test]
fn unrelated_diagnostics_are_not_history_repair_instructions() {
    for payload in [
        json!({"error":{"message":"The service failed after Missing required field: call_id"}}),
        json!({"error":{"code":"future_error","message":"Missing required field: call_id"}}),
        json!({"error":{"type":"server_error","message":"No tool output found for function call x."}}),
        json!({"status":503,"error":{"message":"Missing required field: call_id"}}),
        json!({"status":409,"error":{"message":"The Responses continuation route is unknown."}}),
    ] {
        let failure = sse_terminal(&payload).into_body_failure(false).failure;
        assert_eq!(failure.execution.certainty, ExecutionCertainty::Unknown);
    }
}

#[test]
fn streamed_timeouts_are_not_admission_rejections() {
    for event in [
        json!({"type":"error","error":{"type":"timeout_error","message":"overloaded"}}),
        json!({"type":"error","status":500,"error":{"type":"timeout_error","message":"overloaded"}}),
        json!({"type":"error","status":504,"error":{"code":"server_is_overloaded"}}),
        json!({"type":"error","status":200,"error":{"status_code":"504","code":"rate_limit_exceeded"}}),
        json!({"type":"error","status":200,"error":{"code":504,"status":"DEADLINE_EXCEEDED"}}),
        json!({"type":"error","code":"gateway_timeout","message":"invalid_api_key"}),
        json!({"event_type":"error","error":{"code":"deadline_exceeded"}}),
        json!({"error":{"code":504,"status":"DEADLINE_EXCEEDED","message":"insufficient_quota"}}),
    ] {
        let terminal = sse_terminal(&event);
        assert_eq!(
            terminal.error_category,
            Some(error_codes::UPSTREAM_GATEWAY_TIMEOUT)
        );
        assert_eq!(terminal.error_status, Some(StatusCode::GATEWAY_TIMEOUT));
        let body = event.to_string();
        let buffered =
            crate::gateway::response::completed_upstream_response(body.as_bytes(), false, None)
                .unwrap_err();
        assert_eq!(
            buffered.failure.category,
            error_codes::UPSTREAM_GATEWAY_TIMEOUT
        );
        assert_eq!(
            buffered.failure.execution.certainty,
            ExecutionCertainty::Unknown
        );
    }
}

#[test]
fn invalid_prompt_explanations_cannot_penalize_an_account_or_request_replay() {
    for text in [
        "token_invalidated",
        "insufficient_quota",
        "previous_response_not_found",
    ] {
        let mut event = json!({"type":"response.failed","response":{"error":{
            "code":"invalid_prompt", "type":"invalid_request_error",
            "message":format!("Invalid prompt: {text}")
        }}});
        let body = event.to_string();
        for status in [StatusCode::BAD_REQUEST, StatusCode::UNPROCESSABLE_ENTITY] {
            let failure = AttemptFailure::status_with_body(status, Some(body.as_bytes()));
            assert_eq!(failure.category, error_codes::UPSTREAM_INVALID_REQUEST);
            assert!(!failure_category_affects_account_state(failure.category));
            assert!(!failure_category_requires_cooldown(failure.category));
            assert!(!retryable_failure(failure.status, failure.category, true));
        }
        for status in [Value::Null, json!(400)] {
            event["status"] = status;
            let terminal = sse_terminal(&event);
            assert_eq!(
                terminal.error_category,
                Some(error_codes::UPSTREAM_INVALID_REQUEST)
            );
            assert_eq!(
                terminal.upstream_error.unwrap().message.as_deref(),
                Some("Invalid prompt (invalid_prompt)")
            );
        }
        event["status"] = json!(503);
        assert_eq!(
            sse_terminal(&event).error_category,
            Some(error_codes::UPSTREAM_UNAVAILABLE)
        );
    }
}

#[test]
fn context_errors_preserve_explicit_auth_throttle_and_server_statuses() {
    for body in [
        r#"{"error":{"code":"context_length_exceeded"}}"#,
        r#"{"error":{"message":"Maximum context length exceeded"}}"#,
        "Maximum context length exceeded",
    ] {
        let client_error =
            AttemptFailure::status_with_body(StatusCode::BAD_REQUEST, Some(body.as_bytes()));
        assert_eq!(
            client_error.category,
            error_codes::UPSTREAM_CONTEXT_TOO_LARGE
        );
        for status in [
            StatusCode::UNAUTHORIZED,
            StatusCode::FORBIDDEN,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::BAD_GATEWAY,
            StatusCode::SERVICE_UNAVAILABLE,
            StatusCode::GATEWAY_TIMEOUT,
        ] {
            let failure = AttemptFailure::status_with_body(status, Some(body.as_bytes()));
            assert_ne!(
                failure.category,
                error_codes::UPSTREAM_CONTEXT_TOO_LARGE,
                "{status}: {body}"
            );
            assert_eq!(failure.status, status, "{body}");
        }
    }
}

#[test]
fn streaming_context_errors_distinguish_omitted_status_from_explicit_server_errors() {
    let mut legacy = json!({"error":{"message":"Maximum context length exceeded"}});
    assert_eq!(
        upstream_event_failure_category(Some("error"), &legacy),
        Some(error_codes::UPSTREAM_CONTEXT_TOO_LARGE)
    );
    legacy["status"] = json!(503);
    assert_eq!(
        upstream_event_failure_category(Some("error"), &legacy),
        Some(error_codes::UPSTREAM_UNAVAILABLE)
    );
    for code in [
        "context_length_exceeded",
        "context_window_exceeded",
        "context_too_large",
    ] {
        for mut event in [
            json!({"error":{"code":code}}),
            json!({"response":{"status":"failed","error":{"code":code}}}),
        ] {
            assert_eq!(
                upstream_event_failure_category(Some("error"), &event),
                Some(error_codes::UPSTREAM_CONTEXT_TOO_LARGE)
            );
            event["status"] = json!(400);
            assert_eq!(
                upstream_event_failure_category(Some("error"), &event),
                Some(error_codes::UPSTREAM_CONTEXT_TOO_LARGE)
            );
            event["status"] = json!(503);
            assert_eq!(
                upstream_event_failure_category(Some("error"), &event),
                Some(error_codes::UPSTREAM_UNAVAILABLE)
            );
            let parsed = sse_terminal(&event);
            assert_eq!(
                parsed.error_category,
                Some(error_codes::UPSTREAM_UNAVAILABLE)
            );
            assert_eq!(parsed.error_status, Some(StatusCode::SERVICE_UNAVAILABLE));
            event["status"] = json!(401);
            assert_eq!(
                upstream_event_failure_category(Some("error"), &event),
                Some(error_codes::UPSTREAM_UNAUTHORIZED)
            );
        }
    }
}

#[test]
fn access_program_refusals_are_terminal_without_account_cooldown_or_retry() {
    for (code, category, status) in [
        (
            "invalid_access_program",
            error_codes::UPSTREAM_ACCESS_PROGRAM_INVALID,
            StatusCode::BAD_REQUEST,
        ),
        (
            "unsupported_access_program",
            error_codes::UPSTREAM_ACCESS_PROGRAM_INVALID,
            StatusCode::BAD_REQUEST,
        ),
        (
            "access_program_not_enabled",
            error_codes::UPSTREAM_ACCESS_PROGRAM_NOT_ENABLED,
            StatusCode::FORBIDDEN,
        ),
    ] {
        for body in [
            json!({"code":code}),
            json!({"error":{"code":code}}),
            json!({"detail":{"code":code}}),
            json!({"response":{"status":"failed","error":{"code":code}}}),
            json!({"body":{"error":{"code":code}}}),
        ] {
            let bytes = serde_json::to_vec(&body).unwrap();
            let failure = AttemptFailure::status_with_body(status, Some(&bytes));
            assert_eq!(failure.category, category);
            assert_eq!(failure.status, status);
            assert!(blocks_rejection_repair(category));
            assert!(failure_category_is_request_terminal(category));
            assert!(!failure_category_requires_cooldown(category));
            assert!(!failure_category_affects_account_state(category));
            for continuation in [false, true] {
                assert!(!retryable_failure(status, category, continuation));
            }
            assert_eq!(
                upstream_event_failure_category(Some("error"), &body),
                Some(category)
            );
            let mut stream_event = body.clone();
            stream_event["type"] = json!("error");
            let parsed = sse_terminal(&stream_event);
            assert_eq!(parsed.error_category, Some(category));
            assert_eq!(parsed.error_status, Some(status));
            for wrong_status in [
                StatusCode::UNAUTHORIZED,
                StatusCode::TOO_MANY_REQUESTS,
                StatusCode::SERVICE_UNAVAILABLE,
            ] {
                let failure = AttemptFailure::status_with_body(wrong_status, Some(&bytes));
                assert_ne!(failure.category, category);
                assert_eq!(failure.status, wrong_status);
                let mut event = body.clone();
                event["status"] = json!(wrong_status.as_u16());
                assert_ne!(
                    upstream_event_failure_category(Some("error"), &event),
                    Some(category)
                );
            }
        }
    }
}

#[test]
fn access_program_proof_does_not_borrow_from_prose_or_conflicting_discriminators() {
    for body in [
        json!({"error":{"message":"invalid_access_program"}}),
        json!({"error":{"type":"invalid_access_program"}}),
        json!({"input":{"error":{"code":"invalid_access_program"}}}),
        json!({"code":"other","error":{"code":"invalid_access_program"}}),
        json!({"error":{"code":null,"type":"invalid_access_program"}}),
        json!({"error":{"code":"other"},"response":{"error":{"code":"invalid_access_program"}}}),
    ] {
        assert_ne!(
            classify_upstream_error_value(StatusCode::BAD_REQUEST, &body).category,
            error_codes::UPSTREAM_ACCESS_PROGRAM_INVALID
        );
        assert_ne!(
            upstream_event_failure_category(Some("error"), &body),
            Some(error_codes::UPSTREAM_ACCESS_PROGRAM_INVALID)
        );
    }
    for body in [
        br#"{"error":{"code":"other","code":"invalid_access_program"}}"#.as_slice(),
        br#"{"error":{"code":"other","co\u0064e":"invalid_access_program"}}"#,
        br#"{"error":{"code":"invalid_access_program"},"extra":{"x":1,"x":2}}"#,
    ] {
        assert_ne!(
            classify_upstream_error(StatusCode::BAD_REQUEST, Some(body)).category,
            error_codes::UPSTREAM_ACCESS_PROGRAM_INVALID
        );
    }
}
