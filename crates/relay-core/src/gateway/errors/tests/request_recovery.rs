use super::*;

#[test]
fn siwc_clock_refusal_requires_unambiguous_structured_evidence() {
    let error = json!({"type":"invalid_request_error","message":"Unsupported tool type: clock."});
    for payload in [
        json!({"error":error}),
        json!({"response":{"error":error}}),
        json!({"type":"error","body":{"error":error}}),
    ] {
        assert!(ResponsesToolRejection::rejects_clock(&payload));
    }
    for payload in [
        json!({"input":error}),
        json!({"error":error,"response":{"error":error}}),
        json!({"error":{"type":"server_error","message":error["message"]}}),
        json!({"error":{"type":"invalid_request_error","message":"Unsupported tool type: clock_v2"}}),
    ] {
        assert!(!ResponsesToolRejection::rejects_clock(&payload));
    }
    let refusal = br#"data: {"type":"error","status":400,"error":{"type":"invalid_request_error","message":"Unsupported tool type: clock"}}"#;
    for generated in [false, true] {
        let event = crate::gateway::streaming::parse_sse_event(refusal);
        assert_eq!(event.into_body_failure(generated).clock_refused, !generated);
    }
    let ambiguous = br#"data: {"type":"error","status":400,"error":{"type":"invalid_request_error","message":"other","message":"Unsupported tool type: clock"}}"#;
    let event = crate::gateway::streaming::parse_sse_event(ambiguous);
    assert!(!event.into_body_failure(false).clock_refused);
}

#[test]
fn stateless_responses_rejection_is_shared_by_classification_and_recovery() {
    let error = json!({"type":"invalid_request_error", "message":
        "previous_response_id is not supported: this service does not retain past responses"});
    for envelope in [
        json!({"error":error}),
        json!({"type":"response.failed", "response":{"error":error}}),
    ] {
        let bytes = serde_json::to_vec(&envelope).unwrap();
        let body = RejectionBody::from_json(&bytes, &envelope);
        assert!(body.previous_response_not_found());
        assert_eq!(
            classify_rejection(StatusCode::BAD_REQUEST, &body, None).category,
            crate::error_codes::UPSTREAM_PREVIOUS_RESPONSE_NOT_FOUND,
        );
        assert!(!recoverable_response_affinity_miss(
            StatusCode::INTERNAL_SERVER_ERROR,
            true,
            true
        ));
    }
}

#[test]
fn missing_response_classification_alone_does_not_prove_a_recoverable_owner_miss() {
    for bytes in [
        b"previous response not found".as_slice(),
        br#"{"code":"previous_response_not_found"}"#.as_slice(),
    ] {
        let body = RejectionBody::new(bytes);
        assert_eq!(
            classify_rejection(StatusCode::BAD_REQUEST, &body, None).category,
            error_codes::UPSTREAM_PREVIOUS_RESPONSE_NOT_FOUND,
        );
        assert!(!body.previous_response_not_found());
    }
}

#[test]
fn websocket_only_previous_response_errors_are_detected_without_matching_other_errors() {
    let required = RejectionBody::new(
        br#"{"error":{"message":"previous_response_id is only supported on Responses WebSocket v2"}}"#,
    );
    assert!(required.previous_response_requires_websocket());
    for bytes in [
        br#"{"error":{"message":"previous response with id resp_123 not found"}}"#.as_slice(),
        br#"{"error":{"message":"WebSocket transport is unavailable"}}"#,
        b"previous_response_id is only supported on WebSocket",
    ] {
        assert!(!RejectionBody::new(bytes).previous_response_requires_websocket());
    }
}

#[test]
fn invalid_function_call_output_call_ids_are_detected_without_matching_generic_errors() {
    for bytes in [
        br#"{"error":{"message":"Invalid call_id for function_call_output"}}"#.as_slice(),
        br#"{"error":{"code":"invalid_function_call_output_call_id"}}"#,
    ] {
        let repair = RejectionBody::new(bytes).tool_rejection();
        assert!(repair.invalid_output_call_id);
        assert!(repair.links_rejected);
    }
    for bytes in [
        br#"{"error":{"message":"Invalid call_id"}}"#.as_slice(),
        b"Invalid call_id for function_call_output",
    ] {
        let repair = RejectionBody::new(bytes).tool_rejection();
        assert!(!repair.invalid_output_call_id);
        assert!(!repair.links_rejected);
    }
}

#[test]
fn missing_responses_call_ids_require_an_explicit_field_rejection() {
    for bytes in [
        br#"{"error":{"message":"Missing field call_id"}}"#.as_slice(),
        br#"{"error":{"message":"Missing required field: `call_id`"}}"#.as_slice(),
        br#"{"error":{"message":"The call id is required"}}"#.as_slice(),
        br#"{"error":{"code":"missing_call_id"}}"#.as_slice(),
        b"Missing required parameter: call_id".as_slice(),
    ] {
        assert!(
            RejectionBody::new(bytes).tool_rejection().links_rejected,
            "expected missing call_id detector to match {}",
            String::from_utf8_lossy(bytes)
        );
    }
    for bytes in [
        br#"{"error":{"message":"Invalid call id"}}"#.as_slice(),
        br#"{"error":{"message":"Missing required field: call_id; Invalid call ID"}}"#.as_slice(),
        br#"{"error":{"message":"Missing field: model"}}"#.as_slice(),
        br#"{"error":{"code":"invalid_request"}}"#.as_slice(),
    ] {
        assert!(
            !RejectionBody::new(bytes).tool_rejection().links_rejected,
            "unexpected missing call_id match for {}",
            String::from_utf8_lossy(bytes)
        );
    }
}

#[test]
fn tool_link_rejection_is_consistent_for_json_and_stream_envelopes() {
    for message in [
        "Missing required field: call_id",
        "No tool output found for custom tool call call_test.",
        "No tool output found for function call call_test.",
        "Invalid call_id for function_call_output",
    ] {
        let error = json!({"message": message});
        let buffered = json!({"error": error});
        let stream = json!({"type":"response.failed", "response":{"error":error}});
        let bytes = serde_json::to_vec(&buffered).unwrap();
        let wire = RejectionBody::from_json(&bytes, &buffered).tool_rejection();
        let event = ResponsesToolRejection::from_event(&stream);
        assert!(wire.links_rejected);
        assert!(event.links_rejected);
        assert_eq!(wire.invalid_output_call_id, event.invalid_output_call_id);
    }
    for message in [
        "Invalid request",
        "Missing field: model",
        "Invalid tool arguments",
    ] {
        let error = json!({"error":{"message":message}});
        let bytes = serde_json::to_vec(&error).unwrap();
        assert!(!RejectionBody::new(&bytes).tool_rejection().links_rejected);
        assert!(!ResponsesToolRejection::from_event(&error).links_rejected);
    }
}

#[test]
fn missing_output_preserves_wire_text_and_decoded_event_evidence() {
    for (bytes, wire_match, event_match) in [
        (
            br#"{"error":{"message":"No tool \u006futput found for function call call_test."}}"#
                .as_slice(),
            false,
            true,
        ),
        (
            br#"{"detail_only":"No tool output found for function call call_test."}"#.as_slice(),
            true,
            false,
        ),
    ] {
        let body = RejectionBody::new(bytes);
        assert_eq!(body.tool_rejection().links_rejected, wire_match);
        assert_eq!(
            ResponsesToolRejection::from_event(body.json().unwrap()).links_rejected,
            event_match
        );
    }
}

#[test]
fn zenith_gateway_invalid_request_is_detected_without_matching_generic_bad_requests() {
    assert!(zenith_gateway_invalid_request(
        br#"{"error":{"code":"invalid_request","message":"Zenith AI request is invalid. Check the model, messages, tools, and parameters."}}"#,
    ));
    assert!(zenith_gateway_invalid_request(
        br#"{"type":"error","response":{"error":{"message":"Zenith AI request is invalid. Check the model, messages, tools, and parameters."}}}"#,
    ));
    assert!(!zenith_gateway_invalid_request(
        br#"{"error":{"code":"invalid_request","message":"request payload is invalid"}}"#,
    ));
}

#[test]
fn responses_item_id_rejections_distinguish_namespaces_and_tool_links() {
    use ResponsesItemId::{CustomToolCall, FunctionCall, Message, ToolSearchCall};

    let cases: &[(&[u8], &[ResponsesItemId])] = &[
        (
            br#"{"error":{"message":"Invalid 'input[7].id': 'call_abc'. Expected an ID that begins with 'fc'."}}"#,
            &[FunctionCall],
        ),
        (
            br#"{"error":{"message":"Invalid 'input[4].id': 'fc_abc'. Expected an ID that begins with 'ctc'."}}"#,
            &[CustomToolCall],
        ),
        (
            br#"{"error":{"message":"Invalid 'input[7].id': 'ts_old'. Expected an ID that begins with 'tsc_'."}}"#,
            &[ToolSearchCall],
        ),
        (
            br#"{"error":{"message":"Invalid 'input[5].id': 'item_abc'. Expected an ID that begins with 'msg'."}}"#,
            &[Message],
        ),
        (b"text part msg_example not found", &[Message]),
        (b"text part fc_example not found", &[]),
        (b"Invalid call_id for function_call_output", &[]),
        (b"Invalid call_id for tool_search_output", &[]),
        (b"Expected an ID that begins with 'fc'.", &[]),
        (b"Expected an ID that begins with 'ctc'.", &[]),
        (b"Expected an ID that begins with 'tsc_'.", &[]),
        (b"Expected an ID that begins with 'msg'.", &[]),
    ];
    for &(body, expected) in cases {
        assert_eq!(
            ResponsesItemId::rejected_in(body).collect::<Vec<_>>(),
            expected,
            "{}",
            String::from_utf8_lossy(body),
        );
    }
}

#[test]
fn missing_tool_output_recovery_matches_only_explicit_responses_errors() {
    assert!(responses_tool_call_is_missing_output(
        br#"{"error":{"message":"No tool output found for custom tool call ctc_123"}}"#
    ));
    assert!(responses_tool_call_is_missing_output(
        br#"{"error":{"code":"unanswered_function_call"}}"#
    ));
    assert!(!responses_tool_call_is_missing_output(
        br#"{"error":{"message":"No tool call found for custom tool call output"}}"#
    ));
}

#[test]
fn model_switch_recovery_resets_only_safe_responses_continuations() {
    let mismatch = br#"{"error":{"message":"Tool call output does not match the model that created the previous response"}}"#;
    assert!(recoverable_response_model_switch(
        StatusCode::BAD_REQUEST,
        "upstream_tool_call_mismatch",
        true,
        false,
        mismatch,
    ));
    assert!(recoverable_response_model_switch(
        StatusCode::BAD_REQUEST,
        "upstream_invalid_request",
        true,
        false,
        br#"{"error":{"message":"previous_response_id belongs to another model"}}"#,
    ));
    assert!(!recoverable_response_model_switch(
        StatusCode::BAD_REQUEST,
        "upstream_tool_call_mismatch",
        true,
        true,
        mismatch,
    ));
    assert!(!recoverable_response_model_switch(
        StatusCode::BAD_REQUEST,
        "upstream_invalid_request",
        false,
        false,
        mismatch,
    ));
}

#[test]
fn prompt_cache_write_rejection_requires_explicit_cache_creation_wording() {
    assert!(prompt_cache_write_rejected(
        br#"{"error":{"message":"cache_control ephemeral cache write is unsupported"}}"#
    ));
    assert!(prompt_cache_write_rejected(
        br#"{"error":{"message":"cache creation TTL is invalid"}}"#
    ));
    assert!(!prompt_cache_write_rejected(
        br#"{"error":{"message":"cached input is not available"}}"#
    ));
}

#[test]
fn feature_refusal_cannot_override_execution_or_transport_evidence() {
    use crate::scheduler::rotation::{CommitStage, ExecutionObservation};

    let wire_status = StatusCode::FORBIDDEN;
    let mut failure = AttemptFailure::classified_with_hint(
        wire_status,
        error_codes::UPSTREAM_INVALID_REQUEST,
        Default::default(),
    );
    assert_eq!(failure.status, StatusCode::BAD_REQUEST);
    for (execution, native_retry) in [
        (ExecutionObservation::not_sent(), true),
        (ExecutionObservation::unknown(), false),
        (ExecutionObservation::accepted(), false),
        (ExecutionObservation::committed(), false),
        (
            ExecutionObservation {
                commit_stage: CommitStage::ResponseCommitted,
                ..ExecutionObservation::not_sent()
            },
            false,
        ),
    ] {
        failure.execution = execution;
        for (transport, expected) in [
            (AccountTransport::NativeResponses, native_retry),
            (AccountTransport::ExcelBasisPoints, false),
            (AccountTransport::Siwc, false),
        ] {
            assert_eq!(
                can_retry_http_rejection(transport, wire_status, &failure, false, true),
                expected,
                "{transport:?}: {execution:?}"
            );
        }
    }
}

#[test]
fn route_feature_hints_do_not_override_an_explicit_access_refusal() {
    let status = StatusCode::FORBIDDEN;
    let failure = AttemptFailure::classified_with_hint(
        status,
        error_codes::UPSTREAM_ACCESS_PROGRAM_NOT_ENABLED,
        Default::default(),
    );
    assert!(failure.execution.is_pre_execution());
    assert!(!can_retry_http_rejection(
        AccountTransport::NativeResponses,
        status,
        &failure,
        false,
        true,
    ));
}

#[test]
fn siwc_http_reselection_requires_the_provider_usage_limit_signal() {
    let status = StatusCode::TOO_MANY_REQUESTS;
    let mut failure = AttemptFailure::classified_with_hint(
        status,
        error_codes::UPSTREAM_QUOTA_EXHAUSTED,
        Default::default(),
    );
    assert!(!can_retry_http_rejection(
        AccountTransport::Siwc,
        status,
        &failure,
        false,
        false,
    ));
    failure.cooldown_hint.siwc_usage_limit = true;
    assert!(can_retry_http_rejection(
        AccountTransport::Siwc,
        status,
        &failure,
        false,
        false,
    ));
}
