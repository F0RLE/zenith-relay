use super::*;

pub(super) fn bridge_source(id: &str, secret: &str, endpoint: &str) -> RuntimeSource {
    let mut provider = source(id, secret, &["gpt-test"]);
    provider.base_url = endpoint.to_owned();
    provider.wire_api = WireApi::Messages;
    let mut source = RuntimeSource::unrestricted(provider);
    source.protocol_config.endpoint_hint = Some(WireApi::Messages);
    source.protocol_bindings = vec![SourceProtocolBinding {
        wire_api: WireApi::Responses,
        adapter: SourceAdapter::ResponsesToMessages,
        reasoning_mode: MessagesReasoningMode::Disabled,
        cache_write_ttl: Default::default(),
        model_ids: vec!["gpt-test".to_owned()],
    }];
    source
}

fn bridge_runtime(options: GatewayRuntimeOptions, secret: &str, endpoint: &str) -> GatewayRuntime {
    GatewayRuntime::from_pool(
        vec![bridge_source("source-1", secret, endpoint)],
        vec![RuntimeLocalKey::unrestricted(key("key-1", "local-secret"))],
        options,
        Arc::new(|_| {}),
    )
    .unwrap()
}

#[test]
fn interaction_adapter_predecessor_is_scoped_to_source_credential_and_expiry() {
    let options = GatewayRuntimeOptions {
        continuation_state: Some(RuntimeContinuationStores::default()),
        ..Default::default()
    };
    let endpoint = "https://example.test/v1";
    let runtime = bridge_runtime(options.clone(), "synthetic-secret", endpoint);
    let client = WireApi::GeminiInteractions;
    let route_for = |runtime: &GatewayRuntime| {
        runtime
            .executor_route(
                "source-1",
                "gpt-test",
                &CandidateScope::default(),
                &[client],
                false,
            )
            .unwrap()
    };
    let route = route_for(&runtime);
    let prepared = route
        .adapter
        .prepare_request(crate::AdapterRequestContext {
            client_wire_api: client,
            request: &serde_json::json!({"model":"gpt-test","input":"Synthetic prompt"}),
            model: "gpt-test",
            stream: false,
            reasoning_mode: route.reasoning_mode,
            cache_write_ttl: Default::default(),
            previous: None,
            response_scope: "source-1",
            response_id_seed: "synthetic-request",
        })
        .unwrap();
    let reply = prepared.translate_response_bytes(br#"{"id":"msg_synthetic","stop_reason":"end_turn","content":[{"type":"text","text":"Synthetic answer"}]}"#)
        .unwrap().unwrap();
    let reply = reply.translated_response();
    runtime.save_adapter_response_for_route("key-1", &route, reply, 10);
    let next = serde_json::json!({
        "model":"gpt-test","previous_interaction_id":reply.response_id,"input":"Continue"
    });
    assert!(
        runtime
            .load_adapter_continuation(&route, "key-1", &next, 11)
            .unwrap()
            .is_some()
    );
    assert_eq!(
        runtime.load_adapter_continuation(&route, "other-key", &next, 11),
        Err(crate::AdapterError::continuation_missing())
    );
    let changed = bridge_runtime(options, "different-secret", endpoint);
    assert_eq!(
        changed.load_adapter_continuation(&route_for(&changed), "key-1", &next, 11),
        Err(crate::AdapterError::continuation_mismatch())
    );
    assert_eq!(
        runtime.load_adapter_continuation(&route, "key-1", &next, 11 + 3_600_000),
        Err(crate::AdapterError::continuation_missing())
    );
}

#[test]
fn hot_runtime_replacement_preserves_continuations_and_late_completions() {
    for late_completion in [false, true] {
        let shared = RuntimeContinuationStores::default();
        let options = GatewayRuntimeOptions {
            continuation_state: Some(shared.clone()),
            ..Default::default()
        };
        let old = bridge_runtime(
            options.clone(),
            "synthetic-secret",
            "https://example.test/v1",
        );
        let scope = CandidateScope::default();
        let old_route = old
            .executor_route("source-1", "gpt-test", &scope, &[WireApi::Responses], false)
            .unwrap();
        let prepared = crate::prepare_responses_to_messages_scoped(
            &serde_json::json!({"model":"gpt-test","input":"synthetic user turn"}),
            "gpt-test",
            false,
            MessagesReasoningMode::Disabled,
            None,
            "source-1",
        )
        .unwrap();
        let response = crate::protocol::translate_messages_response(
            prepared,
            &serde_json::json!({
                "id":"msg-synthetic", "stop_reason":"end_turn",
                "content":[{"type":"text","text":"private-history-sentinel"}]
            }),
        )
        .unwrap();
        let save = || {
            old.save_adapter_response_for_route("key-1", &old_route, &response, current_time_ms());
        };
        if !late_completion {
            save();
        }
        let next = bridge_runtime(
            options.clone(),
            "synthetic-secret",
            "https://example.test/v1",
        );
        old.retire_for_replacement();
        if late_completion {
            save();
        }
        let next_route = next
            .executor_route("source-1", "gpt-test", &scope, &[WireApi::Responses], false)
            .unwrap();
        let request = serde_json::json!({
            "model":"gpt-test", "previous_response_id":response.response_id, "input":"continue"
        });
        assert!(
            next.load_adapter_continuation(&next_route, "key-1", &request, current_time_ms())
                .unwrap()
                .is_some()
        );
        assert!(Arc::ptr_eq(
            &old.continuation_state.adapters,
            &next.continuation_state.adapters
        ));
        assert!(Arc::ptr_eq(
            &old.continuation_state.native_responses,
            &next.continuation_state.native_responses
        ));
        assert!(Arc::ptr_eq(
            &old.continuation_state.routes,
            &next.continuation_state.routes
        ));
        assert!(Arc::ptr_eq(
            &old.continuation_state.agent_messages,
            &next.continuation_state.agent_messages
        ));
        assert_eq!(
            next.load_adapter_continuation_state(
                "other-key",
                &response.response_id,
                "source-1",
                current_time_ms()
            ),
            Err(crate::AdapterError::continuation_missing())
        );
        assert_eq!(
            next.load_adapter_continuation_state(
                "key-1",
                &response.response_id,
                "other-source",
                current_time_ms()
            ),
            Err(crate::AdapterError::mismatch(
                crate::usage::ContinuationMismatch::BridgeCandidate
            ))
        );

        for (secret, endpoint) in [
            ("changed-secret", "https://example.test/v1"),
            ("synthetic-secret", "https://other.example.test/v1"),
        ] {
            let changed = bridge_runtime(options.clone(), secret, endpoint);
            let route = changed
                .executor_route("source-1", "gpt-test", &scope, &[WireApi::Responses], false)
                .unwrap();
            assert_eq!(
                changed.load_adapter_continuation(&route, "key-1", &request, current_time_ms()),
                Err(crate::AdapterError::mismatch(
                    crate::usage::ContinuationMismatch::PreviousResponseRoute
                ))
            );
        }
        let restarted = bridge_runtime(
            Default::default(),
            "synthetic-secret",
            "https://example.test/v1",
        );
        assert_eq!(
            restarted.load_adapter_continuation_state(
                "key-1",
                &response.response_id,
                "source-1",
                current_time_ms()
            ),
            Err(crate::AdapterError::continuation_missing())
        );
        assert_eq!(format!("{shared:?}"), "RuntimeContinuationStores { .. }");
    }
}

#[test]
fn runtime_session_observations_follow_graph_lifetime() {
    let options = GatewayRuntimeOptions {
        continuation_state: Some(RuntimeContinuationStores::default()),
        ..Default::default()
    };
    let old = bridge_runtime(
        options.clone(),
        "synthetic-secret",
        "https://example.test/v1",
    );
    let scope = CodexTurnStateScope {
        local_key_id: "key-1",
        session_id: "synthetic-session",
        account_id: "source-1",
        model: "gpt-test",
        endpoint: "https://example.test/v1/responses",
    };
    let authorization = AuthorizationIncarnation::Source;
    let names = BTreeSet::from(["synthetic_tool".to_owned()]);
    let history = serde_json::json!([
        {"type":"function_call_output", "call_id":"synthetic-call", "output":"synthetic"}
    ]);
    let seed = |runtime: &GatewayRuntime| {
        runtime.note_codex_turn_state(
            &scope,
            b"synthetic-state",
            b"synthetic-credential",
            &authorization,
            10,
        );
        runtime.basis_points_catalog().remember(
            "key-1",
            "gpt-test",
            &serde_json::json!({"status":"completed", "output":[
                {"type":"function_call", "call_id":"synthetic-call"}
            ]}),
            &names,
            None,
            10,
        );
    };
    let has_turn = |runtime: &GatewayRuntime| {
        runtime.codex_turn_state_matches(
            &scope,
            b"synthetic-state",
            b"synthetic-credential",
            &authorization,
            11,
        )
    };
    let catalog = |runtime: &GatewayRuntime| {
        runtime
            .basis_points_catalog()
            .load("key-1", "gpt-test", &history, 11)
    };
    seed(&old);
    old.set_model_display_order(vec!["gpt-test".into()]);
    old.set_hidden_models(vec!["gpt-test".into()]);
    old.set_hidden_models(Vec::new());
    assert!(has_turn(&old));
    assert_eq!(catalog(&old), names);

    let next = bridge_runtime(options, "synthetic-secret", "https://example.test/v1");
    old.retire_for_replacement();
    for late_write in [false, true] {
        if late_write {
            seed(&old);
        }
        assert!(!has_turn(&next));
        assert!(catalog(&next).is_empty());
        assert!(has_turn(&old));
        assert_eq!(catalog(&old), names);
    }
}

#[test]
fn agent_message_saved_history_can_resume_after_host_restart() {
    // The Desktop supplies the same key after reopening its protected vault.
    let protected_key = [19; 32];
    let options = || GatewayRuntimeOptions {
        continuation_state: Some(RuntimeContinuationStores::with_agent_message_key(
            protected_key,
        )),
        ..Default::default()
    };
    let first = bridge_runtime(options(), "synthetic-secret", "https://example.test/v1");
    let sealed = first
        .agent_message_context("key-1")
        .seal_argument(
            "collaboration.send_message",
            "message",
            "synthetic saved assignment",
        )
        .unwrap();
    drop(first);
    let restarted = bridge_runtime(options(), "synthetic-secret", "https://example.test/v1");
    let mut request = serde_json::json!({"input":[{
        "type":"agent_message","author":"/root","recipient":"/root/worker",
        "encrypted_content":sealed
    }]});
    let original = request.clone();
    restarted
        .agent_message_context("key-1")
        .restore_request(&mut request)
        .unwrap();
    assert_eq!(request["input"][0]["role"], "user");
    assert_eq!(
        request["input"][0]["content"][1]["text"],
        "synthetic saved assignment"
    );
    assert!(
        restarted
            .agent_message_context("key-2")
            .restore_request(&mut original.clone())
            .is_err()
    );
    let other_profile = bridge_runtime(
        GatewayRuntimeOptions {
            continuation_state: Some(RuntimeContinuationStores::with_agent_message_key([20; 32])),
            ..Default::default()
        },
        "synthetic-secret",
        "https://example.test/v1",
    );
    assert!(
        other_profile
            .agent_message_context("key-1")
            .restore_request(&mut original.clone())
            .is_err()
    );
    let mut foreign = serde_json::json!({"input":[{"type":"agent_message","encrypted_content":"foreign-provider-ciphertext"}]});
    let unchanged = foreign.clone();
    restarted
        .agent_message_context("key-1")
        .restore_request(&mut foreign)
        .unwrap();
    assert_eq!(foreign, unchanged);
}

#[test]
fn agent_messages_survive_graph_replacement_but_not_another_key_or_host() {
    let options = GatewayRuntimeOptions {
        continuation_state: Some(RuntimeContinuationStores::default()),
        ..Default::default()
    };
    let old = bridge_runtime(
        options.clone(),
        "synthetic-secret",
        "https://example.test/v1",
    );
    let next = bridge_runtime(options, "synthetic-secret", "https://example.test/v1");
    old.retire_for_replacement();
    // A late completion on the retired graph must work in its replacement.
    let sealed = old
        .agent_message_context("key-1")
        .seal_argument("collaboration.spawn_agent", "message", "synthetic task")
        .unwrap();
    let request =
        serde_json::json!({"input":[{"type":"agent_message","encrypted_content":sealed}]});
    let mut restored = request.clone();
    next.agent_message_context("key-1")
        .restore_request(&mut restored)
        .unwrap();
    assert_eq!(restored["input"][0]["content"][1]["text"], "synthetic task");
    assert!(
        next.agent_message_context("key-2")
            .restore_request(&mut request.clone())
            .is_err()
    );
    let restarted = bridge_runtime(
        Default::default(),
        "synthetic-secret",
        "https://example.test/v1",
    );
    assert!(
        restarted
            .agent_message_context("key-1")
            .restore_request(&mut request.clone())
            .is_err()
    );
}

#[test]
fn agent_messages_native_replay_restores_stored_arguments_without_mutating_client_output() {
    use serde_json::{Value, json};
    let runtime = bridge_runtime(
        Default::default(),
        "synthetic-secret",
        "https://example.test/v1",
    );
    let sealed = runtime
        .agent_message_context("key-1")
        .seal_argument("delegate", "message", "synthetic task")
        .unwrap();
    let response = json!({"id":"resp_synthetic_agent","status":"completed","output":[{
        "type":"function_call","id":"fc_synthetic","call_id":"call_synthetic","name":"delegate",
        "arguments":json!({"message":sealed}).to_string()
    }]});
    runtime.capture_native_responses_replay(
        "key-1",
        "source-1",
        &json!({"model":"gpt-test","input":"delegate a task"}),
        "gpt-test",
        &response,
        10,
    );
    let replay = runtime
        .load_native_responses_replay("key-1", "resp_synthetic_agent", "source-1", 11)
        .unwrap();
    let next = replay
        .replay_request(
            &json!({"input":[{"type":"function_call_output","call_id":"call_synthetic","output":"started"}]}),
            "gpt-test",
            false,
        )
        .unwrap();
    let arguments: Value =
        serde_json::from_str(next["input"][1]["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(arguments["message"], "synthetic task");
    assert!(!next.to_string().contains("zenith-relay-agent-v1:"));
    assert!(response.to_string().contains("zenith-relay-agent-v1:"));
}

#[test]
fn native_replay_materialization_checks_scope_and_keeps_current_options() {
    use crate::AdapterError;
    use serde_json::json;
    let runtime = bridge_runtime(
        Default::default(),
        "synthetic-secret",
        "https://example.test/v1",
    );
    let call = json!({
        "type":"function_call", "id":"fc_test", "call_id":"call_test",
        "name":"lookup", "arguments":"{}"
    });
    runtime.capture_native_responses_replay(
        "key-1",
        "source-1",
        &json!({"input":"first turn", "instructions":"old instructions"}),
        "gpt-test",
        &json!({"id":"resp_test", "status":"completed", "output":[call]}),
        10,
    );
    let output = json!({"type":"function_call_output", "call_id":"call_test", "output":"result"});
    let request = json!({
        "previous_response_id":" resp_test ",
        "input":[output],
        "instructions":"current instructions"
    });

    for (key, owner) in [("other-key", "source-1"), ("key-1", "other-source")] {
        assert_eq!(
            runtime
                .materialize_native_responses_request(key, owner, &request, "gpt-test", false, 11),
            Ok(None)
        );
    }
    assert_eq!(
        runtime.materialize_native_responses_request(
            "key-1",
            "source-1",
            &request,
            "different-model",
            false,
            11,
        ),
        Err(AdapterError::mismatch(
            crate::usage::ContinuationMismatch::ReplayModel
        ))
    );

    for stream in [false, true] {
        let materialized = runtime
            .materialize_native_responses_request(
                "key-1", "source-1", &request, "gpt-test", stream, 11,
            )
            .unwrap()
            .unwrap();
        assert!(materialized.get("previous_response_id").is_none());
        assert_eq!(materialized["stream"], stream);
        assert_eq!(materialized["instructions"], "current instructions");
        assert_eq!(materialized["input"][0]["content"][0]["text"], "first turn");
        assert_eq!(materialized["input"][1], call);
        assert_eq!(materialized["input"][2], output);
    }
}

#[test]
fn hot_runtime_replacement_preserves_bounded_native_replay() {
    let options = GatewayRuntimeOptions {
        continuation_state: Some(RuntimeContinuationStores::default()),
        ..Default::default()
    };
    let old = bridge_runtime(
        options.clone(),
        "synthetic-secret",
        "https://example.test/v1",
    );
    let next = bridge_runtime(options, "synthetic-secret", "https://example.test/v1");
    old.retire_for_replacement();
    old.capture_native_responses_replay(
        "key-1",
        "source-1",
        &serde_json::json!({"model":"gpt-test", "input":"synthetic user turn"}),
        "gpt-test",
        &serde_json::json!({
            "id":"resp_native_synthetic", "status":"completed",
            "output":[{"type":"message", "role":"assistant", "status":"completed",
                "content":[{"type":"output_text", "text":"synthetic answer"}]}]
        }),
        current_time_ms(),
    );
    assert!(
        next.load_native_responses_replay(
            "key-1",
            "resp_native_synthetic",
            "source-1",
            current_time_ms()
        )
        .is_some()
    );
    assert!(
        next.load_native_responses_replay(
            "other-key",
            "resp_native_synthetic",
            "source-1",
            current_time_ms()
        )
        .is_none()
    );
    assert!(
        next.load_native_responses_replay(
            "key-1",
            "resp_native_synthetic",
            "other-source",
            current_time_ms()
        )
        .is_none()
    );
}
