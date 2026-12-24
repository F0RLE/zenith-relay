use super::*;

#[tokio::test]
async fn terminal_errors_only_return_allowlisted_parameters() {
    for (parameter, expected) in [
        ("model", json!("model")),
        ("input.private-field", Value::Null),
    ] {
        let failure = AttemptFailure::status_with_body(StatusCode::BAD_REQUEST, None);
        let details = crate::usage::UpstreamErrorDetails::from_value(
            Some(400),
            &json!({"error":{"message":"Invalid field","param":parameter}}),
        );
        let preserved = preserved_error_details(failure.status, failure.category, &details);
        let response = crate::gateway::execution::attempt_error_response(
            failure,
            preserved.as_ref(),
            ErrorOrigin::Account,
            "relay-test",
        );
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        let payload: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(payload["error"]["param"], expected);
    }
}

#[tokio::test]
async fn generated_errors_keep_the_original_diagnostic_category() {
    let response = api_error_with_origin_and_category(
        StatusCode::BAD_REQUEST,
        "upstream rejected the request",
        "invalid_request",
        "upstream_invalid_request",
        ErrorOrigin::Provider,
        Some("relay-request-1"),
    );

    assert_eq!(
        response
            .headers()
            .get("x-zenith-relay-error-origin")
            .and_then(|value| value.to_str().ok()),
        Some("provider")
    );
    assert_eq!(
        response
            .headers()
            .get("x-zenith-relay-error-category")
            .and_then(|value| value.to_str().ok()),
        Some("upstream_invalid_request")
    );
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["error"]["code"], "invalid_request");
    assert_eq!(
        body["error"]["message"],
        "Provider: upstream rejected the request"
    );
    assert_eq!(
        body["error"]["zenith_relay"]["category"],
        "upstream_invalid_request"
    );
    assert_eq!(body["error"]["zenith_relay"]["origin"], "provider");
}

#[tokio::test]
async fn adapter_failures_are_reported_as_relay_errors() {
    let response = api_error_with_origin_and_category(
        StatusCode::BAD_REQUEST,
        "upstream rejected the translated request",
        "invalid_request",
        "adapter_upstream_error",
        ErrorOrigin::Relay,
        Some("relay-request-bridge"),
    );

    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["error"]["zenith_relay"]["origin"], "relay");
    assert_eq!(
        body["error"]["message"],
        "Relay: upstream rejected the translated request"
    );
    assert_eq!(
        body["error"]["zenith_relay"]["category"],
        "adapter_upstream_error"
    );
}

#[test]
fn upstream_error_body_prefixes_the_selected_origin_once_and_keeps_diagnostics() {
    for (origin, expected) in [
        (ErrorOrigin::Account, "Account: invalid request"),
        (ErrorOrigin::Provider, "Provider: invalid request"),
        (ErrorOrigin::Relay, "Relay: invalid request"),
    ] {
        let original = br#"{"error":{"code":"bad_request","type":"validation_error","message":"Provider: invalid request"},"request_id":"synthetic-1"}"#;
        let body = prefix_error_body(original, origin).unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["error"]["message"], expected);
        assert_eq!(value["error"]["code"], "bad_request");
        assert_eq!(value["error"]["type"], "validation_error");
        assert_eq!(value["request_id"], "synthetic-1");
        assert_eq!(prefix_error_body(&body, origin).unwrap(), body);
    }
}

#[test]
fn input_labels_survive_redaction_storage_and_native_forwarding() {
    use crate::usage::UpstreamErrorDetails;
    for (code, message, expected) in [
        (
            "invalid_prompt",
            "Invalid prompt: private",
            "Invalid prompt (invalid_prompt)",
        ),
        (
            "invalid_prompt",
            "Invalid [redacted]",
            "Invalid prompt (invalid_prompt)",
        ),
        (
            "invalid_prompt",
            "Invalid prompt: maximum context length exceeded.",
            "Prompt exceeds context limit (invalid_prompt)",
        ),
        (
            "invalid_prompt",
            "Invalid prompt: invalid input format",
            "Invalid prompt format (invalid_prompt)",
        ),
        (
            "invalid_prompt",
            "Invalid prompt: content policy violation",
            "Prompt rejected by content policy (invalid_prompt)",
        ),
        (
            "invalid_prompt",
            "Invalid prompt: private context_length_exceeded",
            "Invalid prompt (invalid_prompt)",
        ),
        (
            "context_length_exceeded",
            "Input: private",
            "Context limit exceeded (context_length_exceeded)",
        ),
        (
            "validation_error",
            "Invalid input: private",
            "Request validation failed (validation_error)",
        ),
        (
            "future_code",
            "Invalid input: private",
            "Invalid [redacted]",
        ),
        (
            "invalid_prompt",
            "Invalid field: temperature",
            "Invalid field: temperature",
        ),
    ] {
        let mut payload =
            json!({"error":{"code":code, "message":message}, "request_id":"req_synthetic123"});
        let details = UpstreamErrorDetails::from_value(Some(400), &payload);
        assert_eq!(details.message.as_deref(), Some(expected));
        if message.contains("private") {
            assert!(details.redacted);
        }
        let stored: UpstreamErrorDetails = serde_json::from_value(json!(details)).unwrap();
        assert_eq!(stored.sanitized(), details);
        let formatted = format!("Account: {expected} Request ID: req_synthetic123");
        let bytes =
            prefix_error_body(payload.to_string().as_bytes(), ErrorOrigin::Account).unwrap();
        assert!(prefix_error_value(&mut payload, ErrorOrigin::Account));
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), payload);
        assert_eq!(payload["error"]["message"], formatted);
        assert_eq!(payload["error"]["code"], code);
        assert!(!prefix_error_value(&mut payload, ErrorOrigin::Account));
    }
}

#[test]
fn repeated_native_formatting_keeps_long_messages_and_request_ids_stable() {
    let id = format!("req_{}", "a".repeat(54));
    for text in ["Connection lost".to_owned(), "Provider busy. ".repeat(180)] {
        let mut payload = json!({"error":{"message":text}, "request_id":id});
        assert!(prefix_error_value(&mut payload, ErrorOrigin::Provider));
        let formatted = payload["error"]["message"].as_str().unwrap();
        assert!(formatted.ends_with(&format!(" Request ID: {id}")));
        assert_eq!(formatted.matches("Request ID:").count(), 1);
        assert!(!prefix_error_value(&mut payload, ErrorOrigin::Provider));
    }
}

#[test]
fn scalar_upstream_error_text_is_prefixed_without_rewriting_error_codes() {
    let body = prefix_error_body(
        br#"{"error":"upstream connection closed"}"#,
        ErrorOrigin::Account,
    )
    .unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["error"], "Account: upstream connection closed");

    let body = prefix_error_body(
        br#"{"error":"invalid_grant","error_description":"token is no longer valid"}"#,
        ErrorOrigin::Account,
    )
    .unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["error"], "invalid_grant");
    assert_eq!(
        value["error_description"],
        "Account: token is no longer valid"
    );

    let body = prefix_error_body(
        br#"{"error":{"code":"invalid_grant"}}"#,
        ErrorOrigin::Account,
    )
    .unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["error"]["code"], "invalid_grant");
    assert_eq!(value.get("message"), None);

    let body = prefix_error_body(
        br#"{"errors":[{"message":"Provider: request rejected"}]}"#,
        ErrorOrigin::Relay,
    )
    .unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["errors"][0]["message"], "Relay: request rejected");

    assert_eq!(
        ErrorOrigin::Relay.prefix_message(" Account: Provider: request rejected"),
        "Relay: request rejected"
    );
}

#[tokio::test]
async fn proxy_never_reissues_a_duplicated_service_code_as_a_valid_rejection() {
    let bytes = br#"{"error":{"code":"relay_outcome_pending","co\u0064e":"server_is_overloaded","message":"overloaded"}}"#;
    let status = StatusCode::SERVICE_UNAVAILABLE;
    let failure = AttemptFailure::status_with_body(status, Some(bytes));
    let response = crate::gateway::response::proxy_error_response(
        status,
        &HeaderMap::new(),
        bytes,
        ErrorOrigin::Provider,
        failure.category,
        Some("request-test"),
        failure.downstream_retry_advice(),
    );
    assert_eq!(response.headers()["x-should-retry"], "false");
    let forwarded = to_bytes(response.into_body(), 4096).await.unwrap();
    let next = AttemptFailure::status_with_body(status, Some(&forwarded));
    assert_eq!(next.category, error_codes::UPSTREAM_UNAVAILABLE);
    assert_eq!(next.execution.certainty, ExecutionCertainty::Unknown);
    assert!(
        !std::str::from_utf8(&forwarded)
            .unwrap()
            .contains("overloaded")
    );
}

#[tokio::test]
async fn unreadable_rejections_return_json_and_never_reflect_an_edge_page() {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("text/html"));
    headers.insert(RETRY_AFTER, HeaderValue::from_static("30"));
    for bytes in [
        b"<html>private-page</html>".as_slice(),
        b"{\"message\":\"private-invalid",
        b"{\"debug\":\"private-field\"}",
        b"\xff\x00",
        b"",
    ] {
        let response = crate::gateway::response::proxy_error_response(
            StatusCode::BAD_GATEWAY,
            &headers,
            bytes,
            ErrorOrigin::Provider,
            "upstream_bad_gateway",
            Some("relay-failure"),
            Some(false),
        );
        assert_eq!(response.status(), 502);
        assert_eq!(response.headers()["content-type"], "application/json");
        assert_eq!(response.headers()[RETRY_AFTER], "30");
        assert_eq!(response.headers()["x-should-retry"], "false");
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["error"]["code"], "bad_gateway");
        assert_eq!(
            value["error"]["zenith_relay"]["request_id"],
            "relay-failure"
        );
        assert!(!value.to_string().contains("private"));
    }
}

#[test]
fn native_errors_filter_all_items_and_private_extensions_before_forwarding() {
    let original = json!({
        "error": {
            "message": "invalid", "code": 400, "status": "INVALID_ARGUMENT", "param": "model",
            "authorization": "synthetic-private", "input": "synthetic-private",
            "errors": [{"message":"one"}, {"message":"Bearer synthetic-private"}],
            "details": {"access_token":"synthetic-private", "error_code":"safe_error"},
            "extra": {"debug": "synthetic-private"}
        },
        "headers": {"cookie":"synthetic-private"}, "debug":"synthetic-private",
        "request_id": "req_synthetic123", "usage": {"input_tokens": 42, "raw": "synthetic-private"}
    });
    let body = prefix_error_body(
        &serde_json::to_vec(&original).unwrap(),
        ErrorOrigin::Provider,
    )
    .unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert!(!value.to_string().contains("private"));
    assert_eq!(value["error"]["details"]["error_code"], "safe_error");
    assert_eq!(value["error"]["code"], 400);
    assert_eq!(value["error"]["param"], "model");
    assert_eq!(value["usage"]["input_tokens"], 42);
    assert_eq!(
        value["error"]["errors"][1]["message"],
        "Provider: [redacted] Request ID: req_synthetic123"
    );
    assert_eq!(
        prefix_error_body(&body, ErrorOrigin::Provider).unwrap(),
        body
    );
}

#[test]
fn a_secret_cannot_pass_as_a_scalar_error_or_machine_code() {
    for prefix in ["sk-", "rk-", "pk-", "rlk_", "ghp_", "znt_", "zrs_"] {
        let secret = format!("{prefix}synthetic-private");
        let mut payload = json!({"error":secret, "code":secret, "requestId":secret});
        assert!(prefix_error_value(&mut payload, ErrorOrigin::Account));
        assert_eq!(payload, json!({"error":"Account: [redacted]"}));
        assert!(!prefix_error_value(&mut payload, ErrorOrigin::Account));
    }
}

#[test]
fn terminal_redaction_preserves_delivered_output_and_reports_removal_only_changes() {
    let output = json!([{"type":"function_call","arguments":"{\"input\":\"unaltered\"}"}]);
    let mut payload = json!({
        "type":"response.failed", "sequence_number": 7,
        "response": {"id":"resp_123", "output":output, "status":"failed",
            "error":{"code":"invalid_request", "message":"Provider: invalid",
                "details":[{"error_code":"bad_field","headers":{"cookie":"private"}}]}}
    });
    assert!(prefix_error_value(&mut payload, ErrorOrigin::Provider));
    assert!(!payload.to_string().contains("private"));
    assert_eq!(payload["response"]["output"], output);
    assert_eq!(payload["response"]["id"], "resp_123");
    assert_eq!(payload["sequence_number"], 7);
    assert!(!prefix_error_value(&mut payload, ErrorOrigin::Provider));
}

#[test]
fn native_rejections_redact_messages_without_changing_the_error_code() {
    let mut payload = json!({
        "error":{"message":"Invalid key: Bearer synthetic-private","code":"invalid_api_key"},
        "detail":{"message":"prompt: private-input"}
    });
    assert!(prefix_error_value(&mut payload, ErrorOrigin::Provider));
    assert_eq!(payload["error"]["code"], "invalid_api_key");
    assert!(!payload.to_string().contains("private"));
    assert!(!prefix_error_value(&mut payload, ErrorOrigin::Provider));
}

#[tokio::test]
async fn native_error_does_not_reflect_credentials_in_metadata_or_promise_a_safe_retry() {
    let mut headers = HeaderMap::new();
    headers.insert("request-id", HeaderValue::from_static("synthetic-1"));
    headers.insert("x-request-id", HeaderValue::from_static("sk-private"));
    headers.insert(RETRY_AFTER, HeaderValue::from_static("Bearer private"));
    headers.insert("x-should-retry", HeaderValue::from_static("true"));
    let response = crate::gateway::response::proxy_error_response(
        StatusCode::BAD_GATEWAY,
        &headers,
        br#"{"error":{"message":"Disconnected","retryable":true}}"#,
        ErrorOrigin::Provider,
        "upstream_bad_gateway",
        Some("relay-request-2"),
        Some(false),
    );
    assert_eq!(response.headers()["request-id"], "synthetic-1");
    assert!(!response.headers().contains_key("x-request-id"));
    assert!(!response.headers().contains_key(RETRY_AFTER));
    assert_eq!(response.headers()["x-should-retry"], "false");
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();
    assert!(value["error"].get("retryable").is_none());
}

#[tokio::test]
async fn proxy_error_response_prefixes_message_and_attaches_diagnostics() {
    let original = br#"{"error":{"code":"bad_request","message":"upstream rejected request"}}"#;
    let response = crate::gateway::response::proxy_error_response(
        StatusCode::BAD_REQUEST,
        &reqwest::header::HeaderMap::new(),
        original,
        ErrorOrigin::Provider,
        "upstream_invalid_request",
        Some("relay-request-2"),
        None,
    );

    assert_eq!(
        response
            .headers()
            .get("x-zenith-relay-error-origin")
            .and_then(|value| value.to_str().ok()),
        Some("provider")
    );
    assert_eq!(
        response
            .headers()
            .get("x-zenith-relay-error-category")
            .and_then(|value| value.to_str().ok()),
        Some("upstream_invalid_request")
    );
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["error"]["code"], "bad_request");
    assert_eq!(
        body["error"]["message"],
        "Provider: upstream rejected request"
    );
}

#[test]
fn native_outcome_codes_survive_another_relay_hop_without_trusting_provider_text() {
    for code in [
        error_codes::RELAY_OUTCOME_PENDING,
        error_codes::RELAY_UPSTREAM_FAILED,
    ] {
        for mut payload in [
            crate::protocol::error_payload::messages_http_error(503, code, None, "req_synthetic"),
            crate::protocol::error_payload::gemini_error(503, code),
        ] {
            payload["error"]["relay_message"] = json!("The service is overloaded.");
            payload["error"]["debug"] = json!("private");
            let prefixed =
                prefix_error_body(payload.to_string().as_bytes(), ErrorOrigin::Provider).unwrap();
            let decoded: Value = serde_json::from_slice(&prefixed).unwrap();
            assert_eq!(decoded["error"]["message"], code);
            assert!(
                decoded["error"]["relay_message"]
                    .as_str()
                    .unwrap()
                    .starts_with("Provider: The service is overloaded.")
            );
            assert!(decoded["error"].get("debug").is_none());
            let failure =
                AttemptFailure::status_with_body(StatusCode::SERVICE_UNAVAILABLE, Some(&prefixed));
            assert_eq!(failure.category, code);
            let bridged = preserved_upstream_error(&failure, &prefixed).unwrap();
            assert_eq!(bridged.code, code);
            assert!(bridged.message.contains("before resending"));
        }
    }
}

#[test]
fn bad_request_affinity_recovery_requires_a_structured_missing_response_error() {
    for payload in [
        br#"{"error":{"code":"previous_response_not_found"}}"#.as_slice(),
        br#"{"message":"Previous response with id 'resp_123' not found."}"#.as_slice(),
        br#"{"error":{"message":"previous_response_id is not supported: this service does not retain past responses"}}"#.as_slice(),
    ] {
        assert!(recoverable_response_affinity_miss(
            StatusCode::BAD_REQUEST,
            true,
            RejectionBody::new(payload).previous_response_not_found(),
        ));
    }
    for payload in [
        br#"{"error":{"code":"invalid_request","message":"Invalid request body."}}"#.as_slice(),
        b"Previous response with id 'resp_123' not found.".as_slice(),
        br#"{"error":{"message":"previous_response_id is not supported"}}"#.as_slice(),
        br#"{"error":{"message":"This service does not retain past responses after an internal failure"}}"#.as_slice(),
    ] {
        assert!(!recoverable_response_affinity_miss(
            StatusCode::BAD_REQUEST,
            true,
            RejectionBody::new(payload).previous_response_not_found(),
        ));
    }
    assert!(!recoverable_response_affinity_miss(
        StatusCode::BAD_REQUEST,
        false,
        true,
    ));
    assert!(!recoverable_response_affinity_miss(
        StatusCode::BAD_REQUEST,
        true,
        false,
    ));
    assert!(recoverable_response_affinity_miss(
        StatusCode::CONFLICT,
        true,
        true,
    ));
}

#[test]
fn gateway_continuation_error_is_classified_as_relay_affinity_failure() {
    let payload = br#"{"error":{"code":"response_continuation_unavailable","message":"The Responses continuation route is unknown."}}"#;
    let classification = classify_upstream_error(StatusCode::CONFLICT, Some(payload));
    assert_eq!(classification.category, "response_affinity_miss");
    assert_eq!(
        classification.message,
        "Responses continuation route is unavailable"
    );
    assert_eq!(
        canonical_upstream_status(StatusCode::CONFLICT, classification.category),
        StatusCode::BAD_REQUEST
    );
}
