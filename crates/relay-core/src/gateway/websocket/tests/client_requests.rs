use super::*;
use crate::gateway::errors::RejectionBody;
use crate::gateway::execution::AttemptRepairs;
use serde_json::json;

#[tokio::test]
async fn websocket_and_http_payloads_keep_each_turns_cache_policy_without_inheritance() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let mut route = runtime
        .executor_route(
            "source",
            "upstream-model",
            &key.scope_snapshot(),
            WEBSOCKET_PROTOCOLS,
            false,
        )
        .unwrap();
    let authorization = runtime
        .prepare_route_authorization(&route, crate::unix_time_ms())
        .await
        .unwrap();
    for options in [
        Some(json!({"mode":"implicit","ttl":"30m"})),
        Some(json!({"mode":"explicit","ttl":"12h"})),
        None,
    ] {
        let mut body = json!({"type":"response.create","model":"relay/upstream-model","input":"Synthetic input"});
        if let Some(options) = &options {
            body["prompt_cache_options"] = options.clone();
        }
        let mut request = ClientRequest::parse(
            &runtime,
            &key,
            &HeaderMap::new(),
            &serde_json::to_vec(&body).unwrap(),
        )
        .unwrap_or_else(|error| panic!("request should parse: {}", error.message));
        let prepared = request
            .observed_payload_for(&runtime, &mut route, &HeaderMap::new(), &authorization)
            .unwrap_or_else(|error| panic!("payload should prepare: {}", error.message));
        let websocket: Value = serde_json::from_str(&prepared.payload).unwrap();
        let http = Value::Object(request.take_http_body());
        for sent in [&websocket, &http] {
            assert_eq!(sent.get("prompt_cache_options"), options.as_ref());
            assert!(sent.get("prompt_cache_retention").is_none());
        }
    }
}

#[tokio::test]
async fn websocket_reauth_compares_only_the_last_successful_scoped_authorization() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let route = runtime
        .executor_route(
            "source",
            "upstream-model",
            &key.scope_snapshot(),
            WEBSOCKET_PROTOCOLS,
            false,
        )
        .unwrap();
    let mut request = ClientRequest::parse(
        &runtime,
        &key,
        &HeaderMap::new(),
        br#"{"model":"relay/upstream-model","input":"synthetic"}"#,
    )
    .unwrap_or_else(|error| panic!("request should parse: {}", error.message));
    let mut prepared = runtime
        .prepare_route_authorization(&route, crate::unix_time_ms())
        .await
        .unwrap();
    assert!(!request.websocket_reauth("source", &prepared));
    request.observe_websocket_authorization("source", &prepared);
    assert!(!request.websocket_reauth("source", &prepared));
    // A replacement login can keep the same bearer. Its incarnation still changes.
    prepared.agent_identity_revision = Some(1);
    assert!(request.websocket_reauth("source", &prepared));
    // An unsuccessful handshake does not advance the last successful authorization.
    assert!(request.websocket_reauth("source", &prepared));
    assert!(!request.websocket_reauth("other-source", &prepared));
    request.observe_websocket_authorization("source", &prepared);
    assert!(!request.websocket_reauth("source", &prepared));
    prepared.authorization = HeaderValue::from_static("Bearer synthetic-replacement");
    assert!(request.websocket_reauth("source", &prepared));
}

#[tokio::test]
async fn final_websocket_continuation_rejection_is_recorded_without_dispatch() {
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = events.clone();
    let runtime = runtime_with_events(Arc::new(move |event| {
        captured.lock().unwrap().push(event);
    }));
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let mut route = runtime
        .executor_route(
            "source",
            "upstream-model",
            &key.scope_snapshot(),
            WEBSOCKET_PROTOCOLS,
            false,
        )
        .unwrap();
    route.attempt.client_transport = crate::UsageTransport::Websocket;
    let now = crate::unix_time_ms();
    runtime.bind_response_route_affinity(Some("resp_synthetic"), &route, now);
    let request = ClientRequest::parse(
        &runtime,
        &key,
        &HeaderMap::new(),
        &serde_json::to_vec(&json!({
            "type": "response.create",
            "model": "relay/upstream-model",
            "previous_response_id": "resp_synthetic",
            "input": "private-synthetic-context"
        }))
        .unwrap(),
    )
    .unwrap_or_else(|error| panic!("request should parse: {}", error.message));
    let (_, admitted) = request
        .compatible_routes(&runtime, &key)
        .unwrap_or_else(|error| panic!("request should be admitted: {}", error.message));
    assert!(admitted.contains_key("source"));
    let authorization = runtime
        .prepare_route_authorization(&route, now)
        .await
        .unwrap();
    request
        .observed_payload_for(&runtime, &mut route, &HeaderMap::new(), &authorization)
        .unwrap_or_else(|error| panic!("original route should prepare: {}", error.message));
    assert!(events.lock().unwrap().is_empty());

    // The final guard must still reject a route differing from the admitted
    // predecessor, and report the local failure even before a send/usage event.
    route.source_model = "other-model".into();
    let failure = request
        .observed_payload_for(&runtime, &mut route, &HeaderMap::new(), &authorization)
        .err()
        .expect("a different model must not inherit the opaque predecessor");
    assert_eq!(failure.category, "adapter_continuation_mismatch");
    assert_eq!(request.budget.dispatches(), 0);
    let events = events.lock().unwrap();
    assert_eq!(
        events.len(),
        1,
        "the final rejection must reach usage diagnostics"
    );
    let event = &events[0];
    assert_eq!(event.request_id, request.request_id);
    assert_eq!(event.source_id, "relay");
    assert_eq!(event.error_category.as_deref(), Some(failure.category));
    assert_eq!(event.transport, crate::UsageTransport::Websocket);
    assert_eq!(event.attempt, 0);
    assert_eq!(event.http_status, 400);
    assert!(!event.success);
    assert!(event.candidate_id.is_none());
    assert!(event.account_id.is_none());
    assert!(event.routing.is_none());
    assert!(event.input_tokens.is_none());
    assert!(event.output_tokens.is_none());
    let details = event.upstream_error.as_ref().unwrap();
    assert_eq!(details.http_status, Some(400));
    assert_eq!(details.code.as_deref(), Some(failure.category));
    assert_eq!(details.error_type.as_deref(), Some("relay_adapter"));
    let mismatch = details.continuation_mismatch.unwrap();
    assert_eq!(
        mismatch.reason,
        crate::usage::ContinuationMismatch::PreviousResponseRoute
    );
    assert!(!mismatch.runtime_retired);
    let stored = serde_json::to_value(details.sanitized()).unwrap();
    assert_eq!(
        stored["continuationMismatch"]["reason"],
        "previous_response_route"
    );
    assert_eq!(
        crate::usage::UpstreamErrorDetails::from_value(Some(400), &stored).continuation_mismatch,
        None,
        "a provider cannot inject local routing evidence"
    );
    assert_eq!(
        crate::usage::UpstreamErrorDetails::from(stored).continuation_mismatch,
        Some(mismatch)
    );
    assert_eq!(
        details.message.as_deref(),
        Some("the continuation belongs to a different model or source route")
    );
    assert!(details.parameter.is_none());
    assert!(
        !serde_json::to_string(event)
            .unwrap()
            .contains("private-synthetic-context")
    );
    assert!(event.cooldown_scope.is_none());
}

#[test]
fn websocket_reasoning_rejection_records_only_known_controls_before_any_send() {
    use crate::usage::{ReasoningConstraint, ReasoningLevel, UpstreamErrorDetails};
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = events.clone();
    let runtime = runtime_with_events(Arc::new(move |event| {
        captured.lock().unwrap().push(event);
    }));
    runtime
        .set_model_reasoning_allowed_levels(std::collections::BTreeMap::from([(
            "upstream-model".into(),
            vec!["low".into()],
        )]))
        .unwrap();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    for (effort, expected) in [
        ("extra_high", ReasoningLevel::Xhigh),
        ("private-synthetic-input", ReasoningLevel::Other),
    ] {
        let request = ClientRequest::parse(
            &runtime,
            &key,
            &HeaderMap::new(),
            &serde_json::to_vec(&json!({
                "type":"response.create", "model":"relay/upstream-model",
                "input":"private-synthetic-input", "reasoning":{"effort":effort}
            }))
            .unwrap(),
        )
        .unwrap_or_else(|error| panic!("request should parse: {}", error.message));
        let failure = request.compatible_routes(&runtime, &key).err().unwrap();
        assert_eq!(failure.category, "adapter_reasoning_unsupported");
        assert_eq!(request.budget.dispatches(), 0);
        let mut events = events.lock().unwrap();
        assert_eq!(events.len(), 1);
        let event = events.pop().unwrap();
        assert_eq!(event.attempt, 0);
        assert!(event.account_id.is_none() && event.effective_reasoning_effort.is_none());
        let details = event.upstream_error.unwrap();
        let reason = details.reasoning_rejection.unwrap();
        assert_eq!(reason.reason, ReasoningConstraint::PoolPolicy);
        assert_eq!(reason.effort, Some(expected));
        assert_eq!(reason.codex_mode, None);
        let stored = serde_json::to_value(details.sanitized()).unwrap();
        assert!(!stored.to_string().contains("private-synthetic"));
        assert!(
            UpstreamErrorDetails::from_value(Some(400), &stored)
                .reasoning_rejection
                .is_none()
        );
        assert_eq!(
            UpstreamErrorDetails::from(stored).reasoning_rejection,
            Some(reason)
        );
    }
}

#[test]
fn websocket_continuation_admission_rejection_is_recorded_once() {
    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = events.clone();
    let runtime = runtime_with_events(Arc::new(move |event| {
        captured.lock().unwrap().push(event);
    }));
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let mut original_route = runtime
        .executor_route(
            "source",
            "upstream-model",
            &key.scope_snapshot(),
            WEBSOCKET_PROTOCOLS,
            false,
        )
        .unwrap();
    original_route.source_model = "other-model".into();
    runtime.bind_tool_call_route_affinity(
        &key.id,
        "call_synthetic",
        &original_route,
        crate::unix_time_ms(),
    );
    let request = ClientRequest::parse(
        &runtime,
        &key,
        &HeaderMap::new(),
        &serde_json::to_vec(&json!({
            "type": "response.create",
            "model": "relay/upstream-model",
            "input": [{
                "type": "function_call_output",
                "call_id": "call_synthetic",
                "output": "private-synthetic-result"
            }]
        }))
        .unwrap(),
    )
    .unwrap_or_else(|error| panic!("request should parse: {}", error.message));
    let failure = request
        .compatible_routes(&runtime, &key)
        .err()
        .expect("an orphan result must retain its original model");
    assert_eq!(failure.category, "adapter_continuation_mismatch");
    assert_eq!(request.budget.dispatches(), 0);
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].request_id, request.request_id);
    assert_eq!(events[0].error_category.as_deref(), Some(failure.category));
    let details = events[0].upstream_error.as_ref().unwrap();
    assert_eq!(
        details.continuation_mismatch.unwrap().reason,
        crate::usage::ContinuationMismatch::ToolResultRoute
    );
    assert!(
        !serde_json::to_string(details)
            .unwrap()
            .contains("call_synthetic")
    );
}

#[tokio::test]
async fn prepared_websocket_diagnostics_match_the_exact_sent_body() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let body = json!({
        "type":"response.create",
        "model":"relay/upstream-model",
        "input":[{"role":"user","content":"synthetic input\n".repeat(65536)}],
        "reasoning":{"effort":"high"},
        "tools":[{"type":"function","name":"fixture","parameters":{"type":"object"}}]
    });
    let request = ClientRequest::parse(
        &runtime,
        &key,
        &HeaderMap::new(),
        &serde_json::to_vec(&body).unwrap(),
    )
    .unwrap_or_else(|error| panic!("request should parse: {}", error.message));
    let mut route = runtime
        .executor_route(
            "source",
            &request.resolved_model,
            &key.scope_snapshot(),
            WEBSOCKET_PROTOCOLS,
            false,
        )
        .unwrap();
    let expected_payload = request
        .payload_for(&route)
        .unwrap_or_else(|error| panic!("payload should serialize: {}", error.message));
    let expected_reasoning = request.reasoning_effort_for(&route);
    let expected_tools = request.tool_use_for(&route);
    let authorization = runtime
        .prepare_route_authorization(&route, crate::unix_time_ms())
        .await
        .unwrap();
    let prepared = request
        .observed_payload_for(&runtime, &mut route, &HeaderMap::new(), &authorization)
        .unwrap_or_else(|error| panic!("payload should prepare: {}", error.message));
    assert_eq!(prepared.payload, expected_payload);
    assert_eq!(prepared.reasoning_effort, expected_reasoning);
    assert_eq!(
        prepared.tool_use.forwarded_tool_count,
        expected_tools.forwarded_tool_count
    );
    assert_eq!(
        prepared.tool_use.forwarded_schema_bytes,
        expected_tools.forwarded_schema_bytes
    );
    let sent: Value = serde_json::from_str(&prepared.payload).unwrap();
    assert_eq!(
        prepared.tool_use.upstream_context,
        Some(crate::usage::RequestContextSize::capture(&sent))
    );
    assert_eq!(sent["input"], body["input"]);
    assert_eq!(sent["reasoning"], body["reasoning"]);
}

#[tokio::test]
async fn websocket_continuation_accepts_paired_history_from_an_earlier_route() {
    let runtime = GatewayRuntime::from_pool(
        ["earlier", "current"]
            .map(|id| {
                RuntimeSource::unrestricted(ProviderSource {
                    id: id.into(),
                    name: id.into(),
                    base_url: "https://example.test/v1".into(),
                    api_key: "synthetic-secret".into(),
                    wire_api: WireApi::Responses,
                    models: vec!["upstream-model".into()],
                    proxy_url: None,
                })
            })
            .to_vec(),
        vec![RuntimeLocalKey::unrestricted(crate::LocalGatewayKey {
            id: "key".into(),
            secret: "local-secret".into(),
        })],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let route = |candidate| {
        runtime
            .executor_route(
                candidate,
                "upstream-model",
                &key.scope_snapshot(),
                WEBSOCKET_PROTOCOLS,
                false,
            )
            .unwrap()
    };
    let earlier = route("earlier");
    let mut current = route("current");
    let now = crate::unix_time_ms();
    runtime.bind_tool_call_route_affinity("key", "call_earlier", &earlier, now);
    runtime.bind_response_route_affinity(Some("resp_http"), &current, now);
    let body = json!({
        "type": "response.create",
        "model": "upstream-model",
        "previous_response_id": "resp_http",
        "input": [
            {"type": "function_call", "call_id": "call_earlier", "name": "lookup", "arguments": "{}"},
            {"type": "function_call_output", "call_id": "call_earlier", "output": "synthetic result"},
            {"role": "user", "content": "continue"}
        ]
    });
    let request = ClientRequest::parse(
        &runtime,
        &key,
        &HeaderMap::new(),
        &serde_json::to_vec(&body).unwrap(),
    )
    .unwrap_or_else(|error| panic!("request should parse: {}", error.message));
    let (_, admitted) = request
        .compatible_routes(&runtime, &key)
        .unwrap_or_else(|error| panic!("request should be routable: {}", error.message));
    assert!(
        admitted.contains_key("current"),
        "the predecessor's owner must accept complete tool history"
    );
    assert!(
        !admitted.contains_key("earlier"),
        "the opaque predecessor still pins its own route"
    );
    current.attempt.client_transport = crate::UsageTransport::Websocket;
    let prepared = runtime
        .prepare_route_authorization(&current, now)
        .await
        .unwrap();
    let payload: Value = serde_json::from_str(
        &request
            .observed_payload_for(&runtime, &mut current, &HeaderMap::new(), &prepared)
            .unwrap_or_else(|error| panic!("continuation should serialize: {}", error.message))
            .payload,
    )
    .unwrap();
    assert_eq!(
        payload["previous_response_id"],
        body["previous_response_id"]
    );
    assert_eq!(payload["input"], body["input"]);

    let mut orphan = body;
    orphan["input"].as_array_mut().unwrap().remove(0);
    assert_eq!(
        runtime
            .validate_continuation_route(&current, "key", &orphan, now)
            .unwrap_err()
            .code(),
        "adapter_continuation_mismatch"
    );
}

#[test]
fn websocket_frame_identity_keeps_root_affinity_and_child_context_separate() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let parse = |thread, cache_key| {
        let body = serde_json::to_vec(&json!({
            "type": "response.create", "model": "relay/upstream-model", "input": "synthetic",
            "client_metadata": {"session_id": "synthetic-root", "thread_id": thread},
            "prompt_cache_key": cache_key
        }))
        .unwrap();
        ClientRequest::parse(&runtime, &key, &HeaderMap::new(), &body)
            .unwrap_or_else(|_| panic!("synthetic WebSocket request must parse"))
    };
    let first = parse("child-a", None::<&str>);
    let second = parse("child-b", None::<&str>);
    assert!(first.prompt_affinity_key.is_some());
    assert_eq!(first.prompt_affinity_key, second.prompt_affinity_key);
    assert_ne!(
        first.client_identity.context_id,
        second.client_identity.context_id
    );
    assert!(!first.ownership.requires_owner);
    assert!(!second.ownership.requires_owner);
    let cached = parse("child-a", Some("explicit-cache"));
    assert_ne!(first.prompt_affinity_key, cached.prompt_affinity_key);
    assert!(
        cached
            .prompt_affinity_key
            .as_deref()
            .unwrap()
            .starts_with("cache:")
    );
}

#[test]
fn nested_response_envelopes_cannot_supply_a_websocket_model_or_session() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    for metadata in [
        json!({"session_id":"foreign", "thread_id":"foreign-child"}),
        json!(7),
    ] {
        let body = serde_json::to_vec(&json!({
            "type":"response.create",
            "response": {"model":"relay/upstream-model", "input":"synthetic", "client_metadata":metadata}
        })).unwrap();
        let failure = ClientRequest::parse(&runtime, &key, &HeaderMap::new(), &body)
            .err()
            .expect("nested-only envelopes are not the native WebSocket request contract");
        assert_eq!(failure.message, "model must be a non-empty string");
    }
}

#[test]
fn websocket_frame_identity_is_resolved_per_turn_without_claiming_response_ownership() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        "session-id",
        HeaderValue::from_static("connection-fallback"),
    );
    let mut contexts = Vec::new();
    for session in ["first-turn", "next-turn"] {
        let body = serde_json::to_vec(&json!({
            "type":"response.create", "model":"relay/upstream-model", "input":"synthetic",
            "client_metadata":{"session_id":session, "thread_id":"child"}
        }))
        .unwrap();
        let with_headers = ClientRequest::parse(&runtime, &key, &headers, &body)
            .unwrap_or_else(|e| panic!("{}", e.message));
        let body_only = ClientRequest::parse(&runtime, &key, &HeaderMap::new(), &body)
            .unwrap_or_else(|e| panic!("{}", e.message));
        assert_eq!(
            with_headers.prompt_affinity_key,
            body_only.prompt_affinity_key
        );
        assert_eq!(
            with_headers.client_identity.context_id,
            body_only.client_identity.context_id
        );
        assert!(!with_headers.ownership.requires_owner);
        assert!(with_headers.ownership.affinity_key.is_none());
        contexts.push(with_headers.client_identity.context_id);
    }
    assert_ne!(contexts[0], contexts[1]);
}

#[test]
fn client_request_resolves_the_visible_model_before_upstream_serialization() {
    let runtime = runtime();
    runtime.bind_response_affinity(Some("resp_previous"), "source", crate::unix_time_ms());
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        crate::gateway::request::CODEX_RESPONSES_LITE_HEADER,
        HeaderValue::from_static("true"),
    );
    let request_result = ClientRequest::parse(
        &runtime,
        &key,
        &headers,
        br#"{
            "model": "relay/upstream-model",
            "input": "hello",
            "previous_response_id": "resp_previous",
            "prompt_cache_key": "cache-key"
        }"#,
    );
    assert!(request_result.is_ok(), "request should be accepted");
    let Ok(request) = request_result else {
        return;
    };
    let route = runtime
        .executor_route(
            "source",
            &request.resolved_model,
            &key.scope_snapshot(),
            WEBSOCKET_PROTOCOLS,
            false,
        )
        .unwrap();
    let payload_result = request.payload_for(&route);
    assert!(payload_result.is_ok(), "request should be serializable");
    let Ok(payload_text) = payload_result else {
        return;
    };
    let payload: serde_json::Value = serde_json::from_str(&payload_text).unwrap();

    assert_eq!(request.requested_model, "relay/upstream-model");
    assert_eq!(request.resolved_model, "upstream-model");
    assert!(request.responses_lite);
    assert!(request.ownership.affinity_key.is_some());
    assert!(request.ownership.requires_owner);
    assert!(request.prompt_affinity_key.is_some());
    assert_eq!(payload["type"], "response.create");
    assert_eq!(payload["model"], "upstream-model");
    assert_eq!(payload["input"], "hello");
}

#[test]
fn client_request_rejects_unknown_previous_response_even_with_plaintext_history() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let request = ClientRequest::parse(
        &runtime,
        &key,
        &HeaderMap::new(),
        br#"{
            "type": "response.create",
            "model": "relay/upstream-model",
            "previous_response_id": "resp_external_history",
            "input": [
                {"type":"message","role":"user","content":"What is the capital of France?"},
                {"type":"message","role":"assistant","content":"Paris is the capital of France."},
                {"type":"message","role":"user","content":"Name one landmark there."}
            ]
        }"#,
    )
    .err()
    .expect("client message shape cannot prove complete history");

    assert_eq!(request.status, StatusCode::CONFLICT);
}

#[test]
fn client_request_rejects_an_unknown_opaque_previous_response_before_selection() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let error = ClientRequest::parse(
        &runtime,
        &key,
        &HeaderMap::new(),
        br#"{
            "type": "response.create",
            "model": "relay/upstream-model",
            "previous_response_id": "resp_external_opaque",
            "input": "continue"
        }"#,
    )
    .err()
    .expect("unknown opaque continuation must not reach selection");

    assert_eq!(error.status, StatusCode::CONFLICT);
    assert_eq!(error.category, "response_continuation_unavailable");
}

#[test]
fn client_request_rejects_an_unknown_tool_continuation_before_selection() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let error = ClientRequest::parse(
        &runtime,
        &key,
        &HeaderMap::new(),
        br#"{
            "type": "response.create",
            "model": "relay/upstream-model",
            "previous_response_id": "resp_external_tool",
            "input": [{"type":"function_call_output","call_id":"call_external","output":"done"}]
        }"#,
    )
    .err()
    .expect("unknown tool continuation must not reach selection");

    assert_eq!(error.status, StatusCode::CONFLICT);
    assert_eq!(error.category, "response_continuation_unavailable");
}

#[test]
fn websocket_lite_marker_preserves_parallel_policy_on_non_account_routes() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        crate::gateway::request::CODEX_RESPONSES_LITE_HEADER,
        HeaderValue::from_static("true"),
    );
    let request_result = ClientRequest::parse(
        &runtime,
        &key,
        &headers,
        br#"{
            "type": "response.create",
            "model": "relay/upstream-model",
            "input": "hello",
            "parallel_tool_calls": true
        }"#,
    );
    assert!(request_result.is_ok(), "request should be accepted");
    let Ok(request) = request_result else {
        return;
    };
    let route = runtime
        .executor_route(
            "source",
            &request.resolved_model,
            &key.scope_snapshot(),
            WEBSOCKET_PROTOCOLS,
            false,
        )
        .expect("test source should be routable");
    let payload_result = request.payload_for(&route);
    assert!(payload_result.is_ok(), "request should serialize");
    let Ok(payload_bytes) = payload_result else {
        return;
    };
    let payload: serde_json::Value =
        serde_json::from_str(&payload_bytes).expect("payload should be valid JSON");

    assert_eq!(payload["parallel_tool_calls"], true);
    assert!(request.responses_lite);
    let mut native_route = route.clone();
    native_route.account_id = Some("synthetic-native-account".into());
    native_route.account_transport = crate::runtime::AccountTransport::NativeResponses;
    let error = request.payload_for(&native_route).unwrap_err();
    assert_eq!(error.status, StatusCode::BAD_REQUEST);
    assert!(
        error
            .message
            .contains("does not support parallel_tool_calls: true")
    );
}

#[test]
fn websocket_lite_contract_rejects_non_boolean_parallel_tools() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        crate::gateway::request::CODEX_RESPONSES_LITE_HEADER,
        HeaderValue::from_static("true"),
    );
    let parse_result = ClientRequest::parse(
        &runtime,
        &key,
        &headers,
        br#"{
            "type": "response.create",
            "model": "relay/upstream-model",
            "input": "hello",
            "parallel_tool_calls": "yes"
        }"#,
    );
    assert!(
        parse_result.is_err(),
        "non-boolean Lite tool setting must be rejected"
    );
    let error = match parse_result {
        Err(error) => error,
        Ok(_) => return,
    };

    assert_eq!(error.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        error.message,
        "responses Lite requires parallel_tool_calls to be a boolean"
    );
}

#[test]
fn client_request_rejects_non_create_messages_before_candidate_selection() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let error = match ClientRequest::parse(
        &runtime,
        &key,
        &HeaderMap::new(),
        br#"{"type":"response.cancel","model":"relay/upstream-model"}"#,
    ) {
        Ok(_) => panic!("non-create message should be rejected"),
        Err(error) => error,
    };

    assert_eq!(error.status, StatusCode::BAD_REQUEST);
    assert_eq!(error.category, "invalid_request");
    assert_eq!(error.message, "only response.create messages are supported");
}

#[test]
fn client_request_accepts_and_preserves_a_stream_id() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let mut request = match ClientRequest::parse(
        &runtime,
        &key,
        &HeaderMap::new(),
        br#"{"type":"response.create","stream_id":"main","model":"relay/upstream-model","input":"hello"}"#,
    ) {
        Ok(request) => request,
        Err(error) => panic!("stream_id should be accepted: {}", error.message),
    };
    assert_eq!(request.stream_id.as_deref(), Some("main"));
    let route = runtime
        .executor_route(
            "source",
            &request.resolved_model,
            &key.scope_snapshot(),
            WEBSOCKET_PROTOCOLS,
            false,
        )
        .expect("test source should be routable");
    let payload = request
        .payload_for(&route)
        .unwrap_or_else(|error| panic!("payload should serialize: {}", error.message));
    let payload: Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(payload["type"], "response.create");
    assert_eq!(payload["stream_id"], "main");
    let http = request.take_http_body();
    assert!(http.get("type").is_none());
    assert!(http.get("stream_id").is_none());
    assert_eq!(http["stream"], true);
    assert_eq!(http["input"], payload["input"]);
}

#[test]
fn client_request_rejects_non_string_envelope_types() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    for kind in [Value::Null, json!(17), json!({})] {
        let body = json!({"type":kind,"model":"relay/upstream-model","input":"hello"});
        let error = ClientRequest::parse(
            &runtime,
            &key,
            &HeaderMap::new(),
            &serde_json::to_vec(&body).unwrap(),
        )
        .err()
        .expect("invalid event type was accepted");
        assert_eq!(error.category, "invalid_request");
        assert_eq!(error.message, "invalid request type");
    }
}

#[test]
fn client_request_rejects_invalid_named_stream_ids() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    for invalid in [
        "",
        " main",
        "main ",
        "other/lane",
        "a b",
        "café",
        "a\nb",
        "a".repeat(257).as_str(),
    ] {
        let payload = serde_json::to_vec(&json!({
            "type": "response.create",
            "stream_id": invalid,
            "model": "relay/upstream-model",
            "input": "hello",
        }))
        .unwrap();
        let failure = ClientRequest::parse(&runtime, &key, &HeaderMap::new(), &payload)
            .err()
            .expect("invalid named stream_id must be rejected");
        assert_eq!(failure.status, StatusCode::BAD_REQUEST);
        assert_eq!(failure.category, "invalid_stream_id");
    }
}

#[test]
fn websocket_native_replay_retains_owner_only_for_same_owner_reconnect() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let now = crate::unix_time_ms();
    runtime.bind_response_affinity(Some("resp_replay"), "source", now);
    runtime.capture_native_responses_replay(
        &key.id,
        "source",
        &json!({"input":"hello"}),
        "upstream-model",
        &json!({
            "id":"resp_replay", "status":"completed", "output":[{
                "type":"message", "role":"assistant", "status":"completed",
                "content":[{"type":"output_text", "text":"first answer"}]
            }]
        }),
        now,
    );
    let body = br#"{"type":"response.create","model":"relay/upstream-model",
        "previous_response_id":"resp_replay","input":"continue"}"#;
    for reconnect in [true, false] {
        let mut request = ClientRequest::parse(&runtime, &key, &HeaderMap::new(), body)
            .unwrap_or_else(|error| panic!("{}", error.message));
        assert!(request.ownership.requires_owner);
        let owner = request.ownership.affinity_key.clone().expect("known owner");
        let route = runtime
            .executor_route(
                "source",
                &request.resolved_model,
                &key.scope_snapshot(),
                WEBSOCKET_PROTOCOLS,
                false,
            )
            .unwrap();
        let repaired = if reconnect {
            request.materialize_connection_continuation(&runtime, &key.id, &route)
        } else {
            request
                .replay_native_continuation(&runtime, &key.id, "source", &route.source_model)
                .map(|origin| origin.is_some_and(|origin| origin.snapshot().is_some()))
        };
        assert!(repaired.unwrap_or_else(|error| panic!("{}", error.message)));
        assert!(!request.has_previous_response_id());
        assert!(!request.ownership.requires_owner);
        assert!(!request.ownership.has_unpaired_tool_output);
        assert_eq!(request.ownership.affinity_key, reconnect.then_some(owner));
        let history = request.native_replay_request();
        assert_eq!(history["stream"], true);
        assert_eq!(history["input"][1]["content"][0]["text"], "first answer");
    }
}

#[test]
fn websocket_request_can_repair_foreign_message_item_ids() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let mut request = ClientRequest::parse(
        &runtime,
        &key,
        &HeaderMap::new(),
        br#"{
            "type": "response.create",
            "model": "relay/upstream-model",
            "input": [
                {"type":"message","id":"item_foreign","role":"assistant","content":"hello"},
                {"type":"message","id":"msg_native","role":"user","content":"continue"},
                {"type":"reasoning","id":"item_reasoning","summary":[]}
            ]
        }"#,
    )
    .unwrap_or_else(|error| panic!("request should be accepted: {}", error.message));

    let mut repairs = AttemptRepairs::default();
    let rejection = b"Invalid 'input[0].id': Expected an ID that begins with 'msg'.";
    assert!(request.repair_item_ids(&mut repairs, rejection));
    let route = runtime
        .executor_route(
            "source",
            &request.resolved_model,
            &key.scope_snapshot(),
            WEBSOCKET_PROTOCOLS,
            false,
        )
        .expect("test source should be routable");
    let payload: serde_json::Value = serde_json::from_str(
        &request
            .payload_for(&route)
            .unwrap_or_else(|error| panic!("request should serialize: {}", error.message)),
    )
    .expect("payload should be valid JSON");

    assert!(payload.pointer("/input/0/id").is_none());
    assert_eq!(payload.pointer("/input/1/id"), Some(&json!("msg_native")));
    assert_eq!(
        payload.pointer("/input/2/id"),
        Some(&json!("item_reasoning"))
    );
    assert!(!request.repair_item_ids(&mut repairs, rejection));
}

#[test]
fn websocket_request_repairs_legacy_call_ids_and_recomputes_affinity() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let request_result = ClientRequest::parse(
        &runtime,
        &key,
        &HeaderMap::new(),
        br#"{
            "type": "response.create",
            "model": "relay/upstream-model",
            "input": [
                {"type":"function_call","name":"lookup","arguments":"{}"},
                {"type":"function_call_output","output":"result"}
            ]
        }"#,
    );
    assert!(request_result.is_ok(), "request should be accepted");
    let Ok(mut request) = request_result else {
        return;
    };

    let mut repairs = AttemptRepairs::default();
    let rejection =
        RejectionBody::new(br#"{"error":{"message":"Missing required field: call_id"}}"#);
    assert!(!request.ownership.has_unpaired_tool_output);
    assert!(request.repair_legacy_tool_links(&mut repairs, &rejection));
    assert!(!request.ownership.has_unpaired_tool_output);
    assert!(!request.ownership.requires_owner);

    let route = runtime
        .executor_route(
            "source",
            &request.resolved_model,
            &key.scope_snapshot(),
            WEBSOCKET_PROTOCOLS,
            false,
        )
        .expect("test source should be routable");
    let payload_result = request.payload_for(&route);
    assert!(payload_result.is_ok(), "request should serialize");
    let Ok(payload_bytes) = payload_result else {
        return;
    };
    let payload: serde_json::Value =
        serde_json::from_str(&payload_bytes).expect("payload should be valid JSON");
    let input = payload["input"].as_array().expect("input array");
    assert_eq!(input.len(), 2);
    assert_eq!(input[0]["type"], "function_call");
    assert_eq!(input[0]["call_id"], input[1]["call_id"]);
    assert!(!request.repair_legacy_tool_links(&mut repairs, &rejection));
}
#[test]
fn account_websocket_cache_key_matches_http_without_changing_api_source_requests() {
    let runtime = runtime();
    let key = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-codex-session-id",
        HeaderValue::from_static("synthetic-session"),
    );
    for explicit in [None, Some("client-cache-key")] {
        let mut body =
            serde_json::json!({"model":"relay/upstream-model","input":"Synthetic question"});
        if let Some(explicit) = explicit {
            body["prompt_cache_key"] = serde_json::json!(explicit);
        }
        let mut request = ClientRequest::parse(
            &runtime,
            &key,
            &headers,
            &serde_json::to_vec(&body).unwrap(),
        )
        .unwrap_or_else(|_| panic!("synthetic request must parse"));
        let mut route = runtime
            .executor_route(
                "source",
                &request.resolved_model,
                &key.scope_snapshot(),
                WEBSOCKET_PROTOCOLS,
                false,
            )
            .unwrap();
        let source_payload: Value = serde_json::from_str(
            &request
                .payload_for(&route)
                .unwrap_or_else(|_| panic!("synthetic source request must serialize")),
        )
        .unwrap();
        assert_eq!(
            source_payload.get("prompt_cache_key"),
            body.get("prompt_cache_key")
        );
        route.account_id = Some("synthetic-account".into());
        route.account_transport = crate::runtime::AccountTransport::NativeResponses;
        let account_payload: Value = serde_json::from_str(
            &request
                .payload_for(&route)
                .unwrap_or_else(|_| panic!("synthetic account request must serialize")),
        )
        .unwrap();
        let mut http_fields = body.as_object().unwrap().clone();
        crate::gateway::request::apply_account_prompt_cache_key(
            &mut http_fields,
            &key.id,
            &request.resolved_model,
            request.client_identity.context_id.as_deref(),
        );
        assert_eq!(
            account_payload["prompt_cache_key"],
            http_fields["prompt_cache_key"]
        );
        assert!(account_payload["prompt_cache_key"].as_str().is_some());
        assert_eq!(
            account_payload["input"].as_array().unwrap()[0]["content"][0]["text"],
            "Synthetic question"
        );
        let fallback = request.take_http_body();
        assert_eq!(
            fallback.get("prompt_cache_key"),
            body.get("prompt_cache_key")
        );
        assert_eq!(fallback["input"], body["input"]);
    }
}
