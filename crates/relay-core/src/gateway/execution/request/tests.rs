use super::super::basis_points::{PreparedClientRequest, synthetic_stream};
use super::super::rejection::{adapter_error_response, adapter_error_response_for_origin};
use super::prelude::requested_reasoning_effort;
use super::recovery::should_wait_for_candidate_availability;
use super::translate::{
    ClientRendering, ClientWireBody, CompletedClientResponse, translate_completed_response,
};
use crate::gateway::continuation::ContinuationState;
use crate::gateway::errors::AttemptFailure;
use crate::{
    AdapterError, AdapterRequestContext, CacheWriteTtl, ErrorOrigin, MessagesReasoningMode,
    PreparedAdapterRequest, SourceAdapter, WireApi,
};
use axum::{body::to_bytes, http::StatusCode};
use serde_json::{Value, json};

#[test]
fn materializing_continuation_keeps_retry_history_and_preparation_exclusions() {
    let mut state = super::super::state::AttemptState::from_prepared(ContinuationState {
        response_affinity_key: Some("response-owner".into()),
        requires_affinity_owner: true,
        has_unpaired_tool_output: true,
    });
    state.retry.attempt = 3;
    state.retry.tried.insert("dispatched-route".into());
    state
        .retry
        .preparation_exclusions
        .insert("unprepared-route".into());
    let continuation = &mut state.continuation;
    continuation.clear_materialized();
    assert!(continuation.response_affinity_key.is_none());
    assert!(!continuation.requires_affinity_owner);
    assert!(!continuation.has_unpaired_tool_output);
    assert_eq!(state.retry.attempt, 3);
    assert!(state.retry.tried.contains("dispatched-route"));
    assert!(
        state
            .retry
            .preparation_exclusions
            .contains("unprepared-route")
    );
}

#[test]
fn native_buffered_json_keeps_the_exact_upstream_bytes() {
    let original = br#"{ "status": "completed", "output": [], "extension": {"z": 123456789012345678901, "a": true} }"#;
    let upstream = serde_json::from_slice(original).unwrap();
    let result = translate_completed_response(
        PreparedAdapterRequest::Native {
            upstream_body: Value::Null,
        },
        upstream,
        Some(original.to_vec()),
        None,
        ClientRendering::Json,
    )
    .unwrap();
    assert_eq!(result.json()["extension"]["a"], true);
    assert!(result.translation().is_none());
    let ClientWireBody::Json(bytes) = result.wire else {
        panic!("expected native JSON");
    };
    assert_eq!(bytes, original);
}

#[test]
fn buffered_adapted_summary_keeps_checkpoint_and_original_turn_separate() {
    let upstream = json!({
        "id":"chatcmpl_summary", "model":"test",
        "choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":"Synthetic summary"}}],
        "usage":{"prompt_tokens":12,"completion_tokens":3,"total_tokens":15}
    });
    let request = json!({"model":"test","input":"Summarize"});
    for stream in [false, true] {
        let prepared = SourceAdapter::between(WireApi::Responses, WireApi::ChatCompletions)
            .unwrap()
            .prepare_request(AdapterRequestContext {
                client_wire_api: WireApi::Responses,
                request: &request,
                model: "test",
                stream: false,
                reasoning_mode: MessagesReasoningMode::Adaptive,
                cache_write_ttl: CacheWriteTtl::Provider,
                previous: None,
                response_scope: "test-account",
                response_id_seed: "test-compact-request",
            })
            .unwrap();
        let completed = translate_completed_response(
            prepared,
            upstream.clone(),
            None,
            None,
            ClientRendering::Compact { stream },
        )
        .unwrap();
        let delivered = completed.json();
        let turn = &completed.translation().unwrap().response_body;
        assert_eq!(delivered["id"], turn["id"]);
        assert_eq!(delivered["output"][0]["type"], "compaction");
        assert_eq!(delivered["usage"]["input_tokens"], 12);
        assert_eq!(turn["output"][0]["content"][0]["text"], "Synthetic summary");
        match (&completed.wire, stream) {
            (ClientWireBody::Json(bytes), false) => {
                assert_eq!(&serde_json::from_slice::<Value>(bytes).unwrap(), delivered);
            }
            (ClientWireBody::CompactStream(bytes), true) => {
                let terminal = std::str::from_utf8(bytes)
                    .unwrap()
                    .lines()
                    .filter_map(|line| line.strip_prefix("data: "))
                    .filter_map(|data| serde_json::from_str::<Value>(data).ok())
                    .find(|event| event["type"] == "response.completed")
                    .unwrap();
                assert_eq!(&terminal["response"], delivered);
            }
            _ => panic!("unexpected compaction response format"),
        }
    }
}

fn complete_basis_points(
    prepared: PreparedAdapterRequest,
    upstream: &Value,
    stream: bool,
) -> CompletedClientResponse {
    let responses_request = PreparedClientRequest::from(prepared.upstream_body().clone());
    let result = translate_completed_response(
        prepared.clone(),
        upstream.clone(),
        None,
        Some(&responses_request),
        if stream {
            ClientRendering::ResponsesStream
        } else {
            ClientRendering::Json
        },
    )
    .unwrap();
    if stream {
        let ClientWireBody::ResponsesStream(wire) = &result.wire else {
            panic!("expected client stream");
        };
        let responses = responses_request.translate_value(upstream.clone()).unwrap();
        let frames = synthetic_stream(&responses).unwrap();
        if let Some(mut reference) = prepared.into_stream_bridge() {
            reference.push(&frames);
            reference.finish();
            let expected: Vec<u8> = std::iter::from_fn(|| reference.pop_output())
                .flatten()
                .collect();
            assert_eq!(wire, &expected);
            let expected = reference.take_completed().unwrap();
            let actual = result.translation().unwrap();
            assert_eq!(actual.response_id, expected.response_id);
            assert_eq!(actual.response_body, expected.response_body);
            assert_eq!(actual.continuation, expected.continuation);
        } else {
            assert_eq!(wire, &frames);
            assert_eq!(result.json(), &responses);
            assert!(result.translation().is_none());
        }
    }
    result
}

fn rendered_events(result: &CompletedClientResponse, stream: bool) -> Option<&str> {
    match (&result.wire, stream) {
        (ClientWireBody::ResponsesStream(bytes), true) => Some(std::str::from_utf8(bytes).unwrap()),
        (ClientWireBody::Json(bytes), false) => {
            assert_eq!(
                &serde_json::from_slice::<Value>(bytes).unwrap(),
                result.json()
            );
            None
        }
        _ => panic!("unexpected client response format"),
    }
}

#[test]
fn basis_points_completed_json_and_stream_use_the_client_protocol() {
    let upstream = json!({
        "id": "resp_1", "model": "test", "status": "completed",
        "output": [{"type":"message","id":"msg_1","role":"assistant","status":"completed",
            "content":[{"type":"output_text","text":"Hello","annotations":[]}]}],
        "usage": {"input_tokens": 3, "output_tokens": 2, "total_tokens": 5}
    });
    for client in WireApi::ALL {
        let input = match client {
            WireApi::GeminiInteractions => unreachable!("native-only fixture is separate"),
            WireApi::Responses => json!({"model":"test","input":"Hi"}),
            WireApi::ChatCompletions => {
                json!({"model":"test","messages":[{"role":"user","content":"Hi"}]})
            }
            WireApi::Messages => {
                json!({"model":"test","max_tokens":64,"messages":[{"role":"user","content":"Hi"}]})
            }
            WireApi::Gemini => json!({"contents":[{"role":"user","parts":[{"text":"Hi"}]}]}),
        };
        for stream in [false, true] {
            let adapter = SourceAdapter::between(client, WireApi::Responses).unwrap();
            let prepared = adapter
                .prepare_request(AdapterRequestContext {
                    client_wire_api: client,
                    request: &input,
                    model: "test",
                    stream,
                    reasoning_mode: MessagesReasoningMode::Adaptive,
                    cache_write_ttl: CacheWriteTtl::Provider,
                    previous: None,
                    response_scope: "test-account",
                    response_id_seed: "test-request",
                })
                .unwrap();
            let result = complete_basis_points(prepared, &upstream, stream);
            let body = result.json();
            let events = rendered_events(&result, stream);
            match client {
                WireApi::GeminiInteractions => unreachable!("native-only fixture is separate"),
                WireApi::Responses => {
                    assert_eq!(body["output"][0]["content"][0]["text"], "Hello");
                    if let Some(events) = &events {
                        assert!(events.contains("response.completed"));
                    }
                }
                WireApi::ChatCompletions => {
                    assert_eq!(body["choices"][0]["message"]["content"], "Hello");
                    if let Some(events) = &events {
                        assert!(events.contains("chat.completion.chunk"));
                    }
                }
                WireApi::Messages => {
                    assert_eq!(body["content"][0]["text"], "Hello");
                    if let Some(events) = &events {
                        assert!(events.contains("message_stop"));
                    }
                }
                WireApi::Gemini => {
                    assert_eq!(
                        body["candidates"][0]["content"]["parts"][0]["text"],
                        "Hello"
                    );
                    if let Some(events) = &events {
                        assert!(events.contains("candidates"));
                    }
                }
            }
        }
    }
}

#[test]
fn basis_points_messages_tool_roundtrip_keeps_output_and_call_link() {
    let input = json!({
        "model": "test", "max_tokens": 64,
        "thinking":{"type":"adaptive"},"output_config":{"effort":"high"},
        "messages": [{"role":"user","content":"Find it"}],
        "tools": [{"name":"lookup","description":"Lookup","input_schema":{
            "type":"object","properties":{"q":{"type":"string"}}
        }}]
    });
    let code = json!({"tool":"lookup","args":{"q":"needle"}}).to_string();
    let upstream = json!({
        "id": "resp_1", "model": "test", "status": "completed",
        "output": [
            {"type":"message","id":"msg_1","role":"assistant","status":"completed",
                "content":[{"type":"output_text","text":"Ищу.\n\"Тест\"","annotations":[]}]},
            {"type":"reasoning","id":"rs_1","encrypted_content":"synthetic-opaque",
                "summary":[{"type":"summary_text","text":"Check the result."}]},
            {"type":"function_call","id":"fc_outer","call_id":"call_1",
                "name":"run_officejs","arguments":json!({"code":code}).to_string()}
        ],
        "usage": {"input_tokens": 3, "output_tokens": 2, "total_tokens": 5}
    });
    let prepare = |request: &Value, stream, previous, response_id_seed| {
        SourceAdapter::MessagesToResponses
            .prepare_request(AdapterRequestContext {
                client_wire_api: WireApi::Messages,
                request,
                model: "test",
                stream,
                reasoning_mode: MessagesReasoningMode::Adaptive,
                cache_write_ttl: CacheWriteTtl::Provider,
                previous,
                response_scope: "test-account",
                response_id_seed,
            })
            .unwrap()
    };
    for stream in [false, true] {
        let prepared = prepare(&input, stream, None, "test-request");
        let result = complete_basis_points(prepared, &upstream, stream);
        let body = result.json();
        assert_eq!(body["content"][0]["type"], "text");
        assert_eq!(body["content"][1]["type"], "thinking");
        let call = &body["content"][2];
        assert_eq!(call["type"], "tool_use");
        assert_eq!(call["id"], "call_1");
        assert_eq!(call["name"], "lookup");
        assert_eq!(call["input"]["q"], "needle");
        if let Some(events) = rendered_events(&result, stream) {
            assert!(events.contains("tool_use"));
            assert_eq!(events.matches("event: message_stop\n").count(), 1);
            assert!(!events.contains("synthetic-opaque"));
        }
        let mut next = input.clone();
        next["messages"].as_array_mut().unwrap().extend([
            json!({"role":"assistant","content":body["content"]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":call["id"],"content":"Found"}]}),
        ]);
        let continued = prepare(
            &next,
            stream,
            Some(result.translation().unwrap().continuation.clone()),
            "test-next",
        );
        let basis_points =
            super::super::basis_points::prepare_request(continued.upstream_body()).unwrap();
        let items = basis_points["input"].as_array().unwrap();
        assert!(items.iter().any(|item| {
            item["type"] == "reasoning" && item["encrypted_content"] == "synthetic-opaque"
        }));
        assert!(items.iter().any(|item| {
            item["type"] == "function_call"
                && item["name"] == "run_officejs"
                && item["call_id"] == "call_1"
        }));
        assert!(items.iter().any(|item| {
            item["type"] == "function_call_output"
                && item["call_id"] == "call_1"
                && item["output"] == "Found"
        }));

        let mut followup = upstream.clone();
        followup["id"] = json!("resp_next");
        followup["output"] = json!([{
            "type":"message","id":"msg_next","role":"assistant","status":"completed",
            "content":[{"type":"output_text","text":"Found it.","annotations":[]}]
        }]);
        let final_answer = complete_basis_points(continued, &followup, stream);
        assert_eq!(final_answer.json()["content"][0]["text"], "Found it.");

        let mut incomplete = upstream.clone();
        incomplete["status"] = json!("incomplete");
        incomplete["incomplete_details"] = json!({"reason":"max_output_tokens"});
        let partial = complete_basis_points(
            prepare(&input, stream, None, "test-partial"),
            &incomplete,
            stream,
        );
        assert_eq!(partial.json()["stop_reason"], "max_tokens");
        assert_eq!(partial.json()["usage"]["input_tokens"], 3);
        assert_eq!(partial.json()["content"].as_array().unwrap().len(), 2);
        assert!(!partial.translation().unwrap().continuation.is_reusable());
    }
}

#[tokio::test]
async fn adapter_error_response_exposes_safe_parameter_name() {
    let response = adapter_error_response(
        crate::AdapterError::parameter_unsupported_for("text.verbosity"),
        Some("relay-request-123"),
    );
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(!response.headers().contains_key("x-should-retry"));
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"]["param"], "text.verbosity");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("text.verbosity")
    );
    assert_eq!(body["error"]["code"], "adapter_parameter_unsupported");
    assert_eq!(
        body["error"]["zenith_relay"]["request_id"],
        "relay-request-123"
    );
}

#[tokio::test]
async fn local_adapter_errors_are_not_reported_as_provider_failures() {
    let response = adapter_error_response_for_origin(
        AdapterError::invalid_request().with_parameter("input.call_id"),
        ErrorOrigin::Provider,
        Some("relay-request-local"),
    );
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(
        body["error"]["message"],
        "Relay: request cannot be represented by the selected source adapter (parameter: input.call_id)"
    );
    assert_eq!(body["error"]["zenith_relay"]["origin"], "relay");
}

#[tokio::test]
async fn upstream_adapter_errors_keep_the_selected_route_origin() {
    let response = adapter_error_response_for_origin(
        AdapterError::upstream_response_invalid(),
        ErrorOrigin::Provider,
        Some("relay-request-upstream"),
    );
    assert_eq!(response.headers()["x-should-retry"], "false");
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(
        body["error"]["message"],
        "Provider: the upstream response cannot be represented by the selected client protocol"
    );
    assert_eq!(body["error"]["zenith_relay"]["origin"], "provider");
}

#[tokio::test]
async fn adapter_json_http_errors_keep_safe_diagnostics_and_disable_sdk_retry() {
    let response = adapter_error_response_for_origin(
        AdapterError::upstream_tool_arguments_json_syntax_invalid()
            .with_parameter("output.run_officejs.args.json.syntax")
            .with_json_diagnostic("invalid_escape", "json_object", 1, 9, 20),
        ErrorOrigin::Account,
        Some("relay-json-diagnostic"),
    );
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(response.headers()["x-should-retry"], "false");
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let message = body["error"]["message"].as_str().unwrap();
    assert!(message.contains("json_reason=invalid_escape"));
    assert!(message.contains("payload_shape=json_object"));
    assert!(message.contains("parse_column=9"));
    assert_eq!(body["error"]["code"], "adapter_upstream_response_invalid");
    assert_eq!(
        body["error"]["param"],
        "output.run_officejs.args.json.syntax"
    );
}

#[test]
fn requested_reasoning_effort_uses_only_the_matching_client_contract() {
    let responses = json!({"reasoning": {"effort": " High "}});
    let chat = json!({"reasoning_effort": " Low "});

    assert_eq!(
        requested_reasoning_effort(&responses, WireApi::Responses),
        Some("high".to_string())
    );
    assert_eq!(
        requested_reasoning_effort(&chat, WireApi::ChatCompletions),
        Some("low".to_string())
    );
    assert_eq!(
        requested_reasoning_effort(&responses, WireApi::Messages),
        None
    );
    assert_eq!(
        requested_reasoning_effort(
            &json!({"reasoning": {"effort": "none"}}),
            WireApi::Responses
        ),
        None
    );
    for alias in ["x_high", "extra-high", "very_high", "Very high"] {
        assert_eq!(
            requested_reasoning_effort(
                &json!({"reasoning": {"effort": alias}}),
                WireApi::Responses
            ),
            Some("xhigh".to_string())
        );
    }
}

#[test]
fn retry_wait_is_opt_in_and_only_accepts_transient_failures() {
    let transient = Some(AttemptFailure::classified_with_hint(
        StatusCode::SERVICE_UNAVAILABLE,
        "upstream_overloaded",
        Default::default(),
    ));
    let unknown_execution = Some(AttemptFailure::classified_with_hint(
        StatusCode::SERVICE_UNAVAILABLE,
        "upstream_unavailable",
        Default::default(),
    ));
    let auth = Some(AttemptFailure::classified_with_hint(
        StatusCode::UNAUTHORIZED,
        "upstream_unauthorized",
        Default::default(),
    ));
    let rejected = Some(AttemptFailure::classified_with_hint(
        StatusCode::BAD_REQUEST,
        "upstream_candidate_rejected",
        Default::default(),
    ));

    assert!(!should_wait_for_candidate_availability(
        false, &transient, false, false
    ));
    assert!(should_wait_for_candidate_availability(
        true, &transient, false, false
    ));
    assert!(!should_wait_for_candidate_availability(
        true,
        &unknown_execution,
        false,
        false
    ));
    assert!(!should_wait_for_candidate_availability(
        true, &auth, false, false
    ));
    assert!(!should_wait_for_candidate_availability(
        true, &rejected, false, false
    ));
}
