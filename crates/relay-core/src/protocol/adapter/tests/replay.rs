use super::*;
use serde_json::json;

mod sharing;

#[test]
fn native_replay_protects_scoped_active_heads_without_extending_ttl() {
    use crate::usage::NativeReplayMiss::*;
    let snapshot = |input: &str| {
        NativeResponsesReplayState::from_response(
            &json!({"input":input}),
            "model",
            &json!({"id":"test","output":[]}),
        )
        .unwrap()
        .1
    };
    let active = snapshot("active");
    let other = snapshot("second");
    let bytes = serde_json::to_vec(&active).unwrap().len();
    for (cap, budget, reason) in [(2, 4096, EntryCapacity), (8, bytes * 2, ByteBudget)] {
        let mut store = NativeResponsesReplayStore::with_limits(cap, 100, 4096, budget);
        store.insert("key", "a", "owner", active.clone(), 1);
        store.insert("key", "b", "owner", other.clone(), 2);
        store.for_turn("key", "a", "owner", "model", 3).unwrap();
        assert!(store.for_turn("key", "b", "foreign", "model", 4).is_err());
        store.insert("key", "c", "owner", snapshot("latest"), 5);
        assert!(store.get("key", "a", "owner", 5).is_some());
        for (key, owner, expected) in [
            ("key", "owner", reason),
            ("other", "owner", Unobserved),
            ("key", "foreign", Unobserved),
        ] {
            let error = store.for_turn(key, "b", owner, "model", 5).unwrap_err();
            assert_eq!(error.native_replay_miss(), Some(expected));
            assert_eq!(error.code(), "adapter_continuation_missing");
        }
        let miss = |store: &mut NativeResponsesReplayStore, now| {
            store
                .for_turn("key", "a", "owner", "model", now)
                .unwrap_err()
                .native_replay_miss()
        };
        assert_eq!(miss(&mut store, 102), Some(Expired));
        assert_eq!(miss(&mut store, 203), Some(Unobserved));
    }
}

#[test]
fn native_replay_retains_other_conversations_before_superseded_snapshots() {
    let snapshot = |id: &str, request: &Value| {
        NativeResponsesReplayState::from_response(
            request,
            "gpt-test",
            &json!({"id": id, "output": [{"type":"message", "role":"assistant",
                "content":[{"type":"output_text", "text":"Synthetic answer"}]}]}),
        )
        .unwrap()
        .1
    };
    let waiting = snapshot(
        "resp_waiting",
        &json!({"input":"Synthetic waiting conversation"}),
    );
    let older = snapshot(
        "resp_busy_first",
        &json!({"input":"Synthetic busy conversation"}),
    );
    let next_request = older
        .replay_request(
            &json!({"input":[{"role":"user","content":"Synthetic next turn"}]}),
            "gpt-test",
            false,
        )
        .unwrap();
    let newer = snapshot("resp_busy_next", &next_request);
    let newcomer = snapshot(
        "resp_new_chat",
        &json!({"input":"Synthetic new conversation"}),
    );
    let size = |state: &NativeResponsesReplayState| serde_json::to_vec(state).unwrap().len();
    for (max_entries, byte_budget) in [
        (3, 16_384),
        (64, size(&waiting) + size(&newer) + size(&newcomer)),
    ] {
        let mut store =
            NativeResponsesReplayStore::with_limits(max_entries, 60_000, 16_384, byte_budget);
        store.insert("key", "resp_waiting", "route", waiting.clone(), 10);
        store.insert("key", "resp_busy_first", "route", older.clone(), 20);
        store.insert("key", "resp_busy_next", "route", newer.clone(), 30);
        store.insert("key", "resp_new_chat", "route", newcomer.clone(), 40);
        assert!(
            store.get("key", "resp_waiting", "route", 40).is_some(),
            "a different chat's latest response must outlive a superseded snapshot"
        );
        assert!(store.get("key", "resp_busy_next", "route", 40).is_some());
        assert!(store.get("key", "resp_new_chat", "route", 40).is_some());
        assert!(store.get("key", "resp_busy_first", "route", 40).is_none());
        let miss = store
            .for_turn("key", "resp_busy_first", "route", "gpt-test", 40)
            .unwrap_err();
        assert_eq!(
            miss.native_replay_miss(),
            Some(crate::usage::NativeReplayMiss::Superseded)
        );
        let (entries, bytes, limit) = store.memory_usage();
        assert!(entries <= max_entries && bytes <= limit);
    }
}

#[test]
fn native_replay_eviction_preference_requires_same_owner_model_and_complete_history() {
    let snapshot = |id: &str, request: &Value, model: &str| {
        NativeResponsesReplayState::from_response(
            request,
            model,
            &json!({"id":id, "output":[{"type":"message", "role":"assistant",
                "content":[{"type":"output_text", "text":"Synthetic answer"}]}]}),
        )
        .unwrap()
        .1
    };
    for mismatch in ["key", "route", "model", "input", "output", "missing_output"] {
        let waiting = snapshot("waiting", &json!({"input":"Waiting chat"}), "gpt-test");
        let previous = snapshot("previous", &json!({"input":"Busy chat"}), "gpt-test");
        let mut next = previous
            .replay_request(
                &json!({"input":[{"role":"user", "content":"Next turn"}]}),
                "gpt-test",
                false,
            )
            .unwrap();
        match mismatch {
            "input" => next["input"][0]["content"][0]["text"] = json!("Changed input"),
            "output" => next["input"][1]["content"][0]["text"] = json!("Changed output"),
            "missing_output" => {
                next["input"].as_array_mut().unwrap().remove(1);
            }
            _ => {}
        }
        let next = snapshot(
            "next",
            &next,
            if mismatch == "model" {
                "other-model"
            } else {
                "gpt-test"
            },
        );
        let mut store = NativeResponsesReplayStore::with_limits(2, 60_000, 4096, 8192);
        store.insert("key", "waiting", "route", waiting, 10);
        store.insert("key", "previous", "route", previous, 20);
        store.insert(
            if mismatch == "key" {
                "other-key"
            } else {
                "key"
            },
            "next",
            if mismatch == "route" {
                "other-route"
            } else {
                "route"
            },
            next,
            30,
        );
        assert!(
            store.get("key", "waiting", "route", 30).is_none(),
            "{mismatch}"
        );
        assert!(
            store.get("key", "previous", "route", 30).is_some(),
            "{mismatch}"
        );
        assert!(store.get("other-key", "previous", "route", 30).is_none());
        assert!(store.get("key", "previous", "other-route", 30).is_none());
    }
}

#[test]
fn rejected_native_replay_does_not_retire_its_predecessor() {
    let snapshot = |id: &str, request: &Value| {
        NativeResponsesReplayState::from_response(
            request,
            "gpt-test",
            &json!({"id":id, "output":[]}),
        )
        .unwrap()
        .1
    };
    let waiting = snapshot("waiting", &json!({"input":"Waiting chat"}));
    let previous = snapshot("previous", &json!({"input":"Busy chat"}));
    let oversized = previous
        .replay_request(&json!({"input":"x".repeat(2048)}), "gpt-test", false)
        .unwrap();
    let mut store = NativeResponsesReplayStore::with_limits(2, 60_000, 1024, 2048);
    store.insert("key", "waiting", "route", waiting, 10);
    store.insert("key", "previous", "route", previous, 20);
    store.insert(
        "key",
        "oversized",
        "route",
        snapshot("oversized", &oversized),
        30,
    );
    assert!(store.get("key", "oversized", "route", 30).is_none());
    store.insert(
        "key",
        "new",
        "route",
        snapshot("new", &json!({"input":"New chat"})),
        40,
    );
    assert!(store.get("key", "waiting", "route", 40).is_none());
    assert!(store.get("key", "previous", "route", 40).is_some());
}

#[test]
fn native_responses_replay_retains_only_history_within_budget() {
    let input = json!([{"role":"user","content":"Synthetic retained history"}]);
    let output = json!([{
        "type":"function_call","call_id":"synthetic-call","name":"lookup","arguments":"{}"
    }]);
    let initial = json!({
        "model":"gpt-test","input":input,
        "instructions":"i".repeat(4096),
        "tools":[{"type":"function","name":"lookup","description":"d".repeat(4096),
            "parameters":{"type":"object"}}]
    });
    let (_, replay) = NativeResponsesReplayState::from_response(
        &initial,
        "gpt-test",
        &json!({"id":"synthetic-response","output":output}),
    )
    .unwrap();
    let mut store = NativeResponsesReplayStore::with_limits(4, 1000, 1024, 4096);
    store.insert("key-a", "synthetic-response", "route-a", replay, 100);
    let replay = store
        .get("key-a", "synthetic-response", "route-a", 100)
        .expect("unused previous options must not crowd history out of its byte budget");
    assert!(
        store
            .get("key-b", "synthetic-response", "route-a", 100)
            .is_none()
    );
    assert!(
        store
            .get("key-a", "synthetic-response", "route-b", 100)
            .is_none()
    );
    let continuation = json!({
        "previous_response_id":"synthetic-response",
        "input":[{"type":"function_call_output","call_id":"synthetic-call","output":"ok"}],
        "instructions":"Synthetic current instructions","tools":[],"tool_choice":"none"
    });
    let replayed = replay
        .replay_request(&continuation, "gpt-test", true)
        .unwrap();
    assert_eq!(
        replayed["input"],
        json!([input[0], output[0], continuation["input"][0]])
    );
    assert_eq!(replayed["instructions"], continuation["instructions"]);
    assert_eq!(replayed["tools"], continuation["tools"]);
    assert_eq!(replayed["tool_choice"], continuation["tool_choice"]);

    let (_, oversized) = NativeResponsesReplayState::from_response(
        &json!({"input":[{"role":"user","content":"x".repeat(4096)}]}),
        "gpt-test",
        &json!({"id":"synthetic-oversized","output":[]}),
    )
    .unwrap();
    store.insert("key-a", "synthetic-oversized", "route-a", oversized, 100);
    assert!(
        store
            .get("key-a", "synthetic-oversized", "route-a", 100)
            .is_none()
    );
}

#[test]
fn native_responses_replay_materializes_tool_turn_without_protocol_conversion() {
    let initial = json!({
        "model": "alias",
        "input": "inspect the workspace",
        "tools": [{
            "type": "function",
            "name": "run_command",
            "parameters": {
                "type": "object",
                "properties": {"command": {"type": "string"}},
                "required": ["command"]
            }
        }]
    });
    let upstream = json!({
        "id": "resp_tool_01",
        "output": [{
            "type": "function_call",
            "call_id": "call_01",
            "name": "run_command",
            "arguments": "{\"command\":\"pwd\"}"
        }]
    });
    let (response_id, replay) =
        NativeResponsesReplayState::from_response(&initial, "gpt-test", &upstream)
            .expect("a completed native response is replayable");

    assert_eq!(response_id, "resp_tool_01");
    let continuation = json!({
        "model": "alias",
        "previous_response_id": response_id,
        "input": [{
            "type": "function_call_output",
            "call_id": "call_01",
            "output": "C:\\workspace"
        }],
        "max_output_tokens": 128
    });
    let replayed = replay
        .replay_request(&continuation, "gpt-test", false)
        .expect("the tool result can be replayed as native Responses input");

    assert_eq!(replayed["model"], "gpt-test");
    assert_eq!(replayed["stream"], false);
    assert!(replayed.get("previous_response_id").is_none());
    assert_eq!(replayed["max_output_tokens"], 128);
    assert!(replayed.get("tools").is_none());
    let input = replayed["input"]
        .as_array()
        .expect("replayed input is an array");
    assert_eq!(input.len(), 3);
    assert_eq!(input[0]["role"], "user");
    assert_eq!(input[0]["content"][0]["text"], "inspect the workspace");
    assert_eq!(input[1], upstream["output"][0]);
    assert_eq!(input[2], continuation["input"][0]);
}

#[test]
fn native_responses_replay_preserves_standalone_named_function_results() {
    let standalone = json!({"type":"function_call_output","id":"fco_context",
        "name":"snapshot","namespace":"workspace","output":"Synthetic external context",
        "internal_chat_message_metadata_passthrough":{"turn_id":"synthetic"}});
    let initial = json!({"input":[{"role":"user","content":"Synthetic first turn"}, standalone]});
    let call = json!({"type":"function_call","id":"fc_lookup","call_id":"call_lookup",
        "name":"lookup","arguments":"{}"});
    let (_, replay) = NativeResponsesReplayState::from_response(
        &initial,
        "gpt-test",
        &json!({"id":"resp_first","output":[call]}),
    )
    .unwrap();
    let result =
        json!({"type":"function_call_output","call_id":"call_lookup","output":"Synthetic result"});
    let appended = json!({"type":"function_call_output","name":"snapshot","call_id":null,
        "caller":{"type":"direct"},"namespace":null,
        "output":[{"type":"input_text","text":"Synthetic additional context"}]});
    let request = json!({"input":[result, appended],"previous_response_id":"resp_first"});
    let replayed = replay.replay_request(&request, "gpt-test", true).unwrap();
    assert_eq!(
        replayed["input"],
        json!([initial["input"][0], standalone, call, result, appended])
    );
    assert!(replayed.get("previous_response_id").is_none());
}

#[test]
fn native_responses_replay_keeps_linked_and_malformed_results_strict() {
    let (_, replay) = NativeResponsesReplayState::from_response(
        &json!({"input":"Synthetic first turn"}),
        "gpt-test",
        &json!({"id":"resp_first","output":[]}),
    )
    .unwrap();
    for item in [
        json!({"type":"function_call_output","name":"lookup","call_id":"orphan","output":"synthetic"}),
        json!({"type":"function_call_output","name":"lookup","call_id":"","output":"synthetic"}),
        json!({"type":"function_call_output","name":"lookup","call_id":7,"output":"synthetic"}),
        json!({"type":"function_call_output","id":"fco_context","output":"synthetic"}),
        json!({"type":"function_call_output","name":" ","output":"synthetic"}),
        json!({"type":"function_call_output","name":"lookup","namespace":7,"output":"synthetic"}),
        json!({"type":"function_call_output","name":"lookup","output":null}),
        json!({"type":"function_call_output","name":"lookup","output":[7]}),
        json!({"type":"function_call_output","name":"lookup","output":"synthetic",
            "caller":{"type":"program","caller_id":"synthetic"}}),
        json!({"type":"custom_tool_call_output","name":"lookup","output":"synthetic"}),
        json!({"type":"tool_search_output","name":"lookup","tools":[]}),
    ] {
        let request = json!({"input":[item],"previous_response_id":"resp_first"});
        assert_eq!(
            replay.replay_request(&request, "gpt-test", true),
            Err(AdapterError::mismatch(
                crate::usage::ContinuationMismatch::ReplayToolOutput
            )),
            "{item}"
        );
    }
}

#[test]
fn native_responses_replay_preserves_current_turn_options() {
    let initial = json!({
        "model": "gpt-test",
        "input": "first",
        "text": {"format": {"type": "text"}},
        "prompt_cache_key": "old-cache",
        "metadata": {"turn": "first"},
        "instructions": "Use the first-turn format",
        "type": "response.create",
        "stream_id": "old-lane",
        "generate": false,
        "max_output_tokens": 1
    });
    let (_, replay) = NativeResponsesReplayState::from_response(
        &initial,
        "gpt-test",
        &json!({"id": "resp_first", "output": []}),
    )
    .unwrap();
    let continuation = json!({
        "model": "alias",
        "previous_response_id": "resp_first",
        "input": "second",
        "text": {"format": {"type": "json_object"}},
        "context_management": [{"type": "compaction", "compact_threshold": 1000}],
        "prompt_cache_key": "new-cache",
        "prompt_cache_retention": "24h",
        "metadata": null,
        "provider_extension": {"value": true}
    });
    let replayed = replay
        .replay_request(&continuation, "gpt-test", true)
        .unwrap();
    for (key, value) in continuation.as_object().unwrap() {
        if !matches!(key.as_str(), "model" | "input" | "previous_response_id") {
            assert_eq!(replayed.get(key), Some(value), "lost current option: {key}");
        }
    }
    assert_eq!(replayed["model"], "gpt-test");
    assert_eq!(replayed["stream"], true);
    assert!(replayed.get("previous_response_id").is_none());
    for key in [
        "instructions",
        "type",
        "stream_id",
        "generate",
        "max_output_tokens",
    ] {
        assert!(replayed.get(key).is_none(), "inherited old option: {key}");
    }
    assert_eq!(replayed["input"].as_array().unwrap().len(), 2);
}
#[test]
fn call_prefixed_function_item_id_repair_keeps_the_tool_result_link() {
    let mut request = json!({
        "input": [
            {"type": "message", "id": "call_message"},
            {
                "type": "function_call",
                "id": "call_function_01",
                "call_id": "call_function_01",
                "name": "run_command",
                "arguments": "{\"command\":\"pwd\"}"
            },
            {
                "type": "function_call",
                "id": "fc_function_02",
                "call_id": "call_function_02",
                "name": "read_file",
                "arguments": "{\"path\":\"Cargo.toml\"}"
            },
            {
                "type": "custom_tool_call",
                "id": "call_custom_01",
                "call_id": "call_custom_01",
                "name": "PowerShell",
                "input": "Get-ChildItem"
            },
            {
                "type": "function_call_output",
                "call_id": "call_function_01",
                "output": "C:\\workspace"
            }
        ]
    });

    assert!(repair_call_prefixed_function_item_ids(&mut request));
    let input = request["input"].as_array().expect("input is an array");
    assert_eq!(input[0]["id"], "call_message");
    assert_eq!(input[1]["id"], "fc_call_function_01");
    assert_eq!(input[1]["call_id"], "call_function_01");
    assert_eq!(input[2]["id"], "fc_function_02");
    assert_eq!(input[3]["id"], "call_custom_01");
    assert_eq!(input[4]["call_id"], "call_function_01");
    assert!(!repair_call_prefixed_function_item_ids(&mut request));
}
#[test]
fn arbitrary_function_item_id_repair_adds_fc_namespace() {
    let mut request = json!({
        "input": [
            {"type": "function_call", "id": "tool_bdr_01", "call_id": "tool_bdr_01"},
            {"type": "function_call", "id": "fc_existing", "call_id": "fc_existing"}
        ]
    });

    assert!(repair_call_prefixed_function_item_ids(&mut request));
    assert_eq!(request["input"][0]["id"], "fc_tool_bdr_01");
    assert_eq!(request["input"][0]["call_id"], "tool_bdr_01");
    assert_eq!(request["input"][1]["id"], "fc_existing");
    assert!(!repair_call_prefixed_function_item_ids(&mut request));
}
#[test]
fn custom_tool_item_id_repair_keeps_the_tool_result_link() {
    let mut request = json!({
        "input": [{
            "type": "custom_tool_call",
            "id": "fc_custom_01",
            "call_id": "toolu_custom_01",
            "name": "PowerShell",
            "input": "Get-ChildItem"
        }, {
            "type": "custom_tool_call_output",
            "call_id": "toolu_custom_01",
            "output": "Cargo.toml"
        }]
    });

    assert!(repair_custom_tool_item_ids(&mut request));
    let input = request["input"].as_array().expect("input is an array");
    assert_eq!(input[0]["id"], "ctc_fc_custom_01");
    assert_eq!(input[0]["call_id"], "toolu_custom_01");
    assert_eq!(input[1]["call_id"], "toolu_custom_01");
    assert!(!repair_custom_tool_item_ids(&mut request));
}
#[test]
fn item_prefixed_message_id_repair_preserves_native_and_tool_item_ids() {
    let mut request = json!({
        "input": [
            {
                "type": "message",
                "id": "item_user_01",
                "role": "user",
                "content": [{"type": "input_text", "text": "Inspect the workspace"}]
            },
            {
                "id": "item_assistant_01",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "I will inspect it."}]
            },
            {
                "type": "message",
                "id": "msg_native_01",
                "role": "developer",
                "content": [{"type": "input_text", "text": "Keep changes scoped."}]
            },
            {
                "type": "function_call",
                "id": "item_function_01",
                "call_id": "call_function_01",
                "name": "run_command",
                "arguments": "{\"command\":\"pwd\"}"
            },
            {
                "type": "reasoning",
                "id": "item_reasoning_01",
                "encrypted_content": "signed-reasoning"
            }
        ]
    });

    assert!(remove_item_prefixed_message_ids(&mut request));
    let input = request["input"].as_array().expect("input is an array");
    assert!(input[0].get("id").is_none());
    assert!(input[1].get("id").is_none());
    assert_eq!(input[2]["id"], "msg_native_01");
    assert_eq!(input[3]["id"], "item_function_01");
    assert_eq!(input[3]["call_id"], "call_function_01");
    assert_eq!(input[4]["id"], "item_reasoning_01");
    assert!(!remove_item_prefixed_message_ids(&mut request));
}

#[test]
fn tool_search_repair_is_collision_safe_idempotent_and_keeps_call_links() {
    let mut request = json!({"input":[
        {"type":"reasoning","id":"rs_native","encrypted_content":"synthetic-opaque"},
        {"type":"tool_search_call","id":"ts_call","call_id":"stable_first"},
        {"type":"tool_search_call","id":"call","call_id":"stable_second"},
        {"type":"tool_search_call","id":"tsc_call","call_id":"stable_native"},
        {"type":"tool_search_output","call_id":"stable_first","tools":[]},
        {"type":"item_reference","id":"ts_call"}
    ]});
    let original = request.clone();
    assert!(repair_tool_search_item_ids(&mut request));
    let first = request["input"][1]["id"].as_str().unwrap();
    let second = request["input"][2]["id"].as_str().unwrap();
    assert!(first.starts_with("tsc_"));
    assert!(second.starts_with("tsc_"));
    assert_ne!(first, second);
    assert_ne!(first, "tsc_call");
    assert_ne!(second, "tsc_call");
    assert_eq!(request["input"][5]["id"], first);
    for index in [0, 3, 4] {
        assert_eq!(request["input"][index], original["input"][index]);
    }
    assert_eq!(request["input"][1]["call_id"], "stable_first");
    assert_eq!(request["input"][2]["call_id"], "stable_second");
    assert!(!repair_tool_search_item_ids(&mut request));
    let mut repeated = original;
    assert!(repair_tool_search_item_ids(&mut repeated));
    assert_eq!(request, repeated);
}
#[test]
fn native_responses_replay_rejects_model_mismatch() {
    let initial = json!({"model": "alias", "input": "inspect"});
    let upstream = json!({"id": "resp_model_01", "output": []});
    let (_, replay) = NativeResponsesReplayState::from_response(&initial, "gpt-test", &upstream)
        .expect("a completed native response is replayable");
    let error = replay
        .replay_request(
            &json!({
                "previous_response_id": "resp_model_01",
                "input": "continue"
            }),
            "other-model",
            false,
        )
        .expect_err("a response cannot cross model routes");

    assert_eq!(error.code(), "adapter_continuation_mismatch");
}
#[test]
fn native_responses_replay_store_is_route_scoped_bounded_and_expiring() {
    let initial = json!({"model": "alias", "input": "inspect"});
    let upstream = json!({"id": "resp_store_01", "output": []});
    let (_, first) = NativeResponsesReplayState::from_response(&initial, "gpt-test", &upstream)
        .expect("a completed native response is replayable");
    let (_, second) = NativeResponsesReplayState::from_response(
        &initial,
        "gpt-test",
        &json!({"id": "resp_store_02", "output": []}),
    )
    .expect("a completed native response is replayable");
    let mut store = NativeResponsesReplayStore::new(1, 10);

    store.insert("key-a", "resp_store_01", "route-a", first, 100);
    assert!(
        store
            .get("key-a", "resp_store_01", "route-b", 100)
            .is_none()
    );
    assert!(
        store
            .get("key-b", "resp_store_01", "route-a", 100)
            .is_none()
    );
    assert!(
        store
            .get("key-a", "resp_store_01", "route-a", 100)
            .is_some()
    );

    store.insert("key-a", "resp_store_02", "route-a", second, 101);
    assert!(
        store
            .get("key-a", "resp_store_01", "route-a", 101)
            .is_none()
    );
    assert!(
        store
            .get("key-a", "resp_store_02", "route-a", 112)
            .is_none()
    );
}
#[test]
fn native_replay_does_not_store_an_unresolved_previous_response_reference() {
    let request = json!({
        "model": "alias",
        "input": "continue",
        "previous_response_id": "resp_missing"
    });
    let upstream = json!({"id": "resp_next", "output": []});
    assert!(NativeResponsesReplayState::from_response(&request, "gpt-test", &upstream).is_none());
}
#[test]
fn native_replay_rejects_provider_managed_history() {
    let upstream = json!({"id": "resp_next", "output": []});
    let (_, replay) = NativeResponsesReplayState::from_response(
        &json!({"input": "first"}),
        "gpt-test",
        &upstream,
    )
    .unwrap();
    for request in [
        json!({"input": "continue", "conversation": "conv_external"}),
        json!({"input": "continue", "conversation": {"id": "conv_external"}}),
        json!({"input": [{"type": "item_reference", "id": "msg_external"}]}),
        json!({"input": [{"id": "msg_external"}]}),
    ] {
        assert!(
            NativeResponsesReplayState::from_response(&request, "gpt-test", &upstream).is_none(),
            "provider-managed history cannot become a portable replay"
        );
        assert!(replay.replay_request(&request, "gpt-test", false).is_err());
    }
}
#[test]
fn native_replay_requires_the_matching_tool_call_for_every_output() {
    let call =
        json!({"type":"function_call", "call_id":"call_1", "name":"lookup", "arguments":"{}"});
    let output = json!({"type":"function_call_output", "call_id":"call_1", "output":"value"});
    let completed = json!({"id":"resp_complete", "output":[]});
    for input in [
        json!([output]),
        json!([output, call]),
        json!([call, {"type":"custom_tool_call_output", "call_id":"call_1", "output":"value"}]),
        json!([call, output, output]),
    ] {
        assert!(
            NativeResponsesReplayState::from_response(&json!({"input":input}), "model", &completed)
                .is_none()
        );
    }
    assert!(
        NativeResponsesReplayState::from_response(
            &json!({"input":[call, output]}),
            "model",
            &completed
        )
        .is_some()
    );
    let (_, replay) = NativeResponsesReplayState::from_response(
        &json!({"input":"start"}),
        "model",
        &json!({"id":"resp_call", "output":[call]}),
    )
    .unwrap();
    assert!(
        replay
            .replay_request(&json!({"input":[output]}), "model", false)
            .is_ok()
    );
    assert!(replay.replay_request(&json!({"input":[output, {"type":"function_call_output", "call_id":"missing", "output":"value"}]}), "model", false).is_err());
}
#[test]
fn continuation_stores_bound_entry_and_total_retained_bytes() {
    let mut oversized_state =
        AdapterContinuationState::new("claude-test", MessagesReasoningMode::Disabled);
    oversized_state.native_turns.insert(
        0,
        vec![json!({
            "role": "user",
            "content": [{"type": "text", "text": "x".repeat(1_024)}],
        })],
    );
    let mut bridge_store = AdapterContinuationStore::with_limits(4, 60_000, 256, 1_024);
    bridge_store.insert("key-a", "resp_oversized", "route-a", oversized_state, 100);
    assert_eq!(
        bridge_store
            .get("key-a", "resp_oversized", "route-a", 100)
            .expect_err("an oversized continuation is not retained")
            .code(),
        "adapter_continuation_missing"
    );

    let state = |text: &str| {
        let mut state =
            AdapterContinuationState::new("claude-test", MessagesReasoningMode::Disabled);
        state.native_turns.insert(
            0,
            vec![json!({
                "role": "user",
                "content": [{"type": "text", "text": text}],
            })],
        );
        state
    };
    let mut total_bound_store = AdapterContinuationStore::with_limits(4, 60_000, 2_048, 1_000);
    total_bound_store.insert("key-a", "resp_old", "route-a", state(&"a".repeat(512)), 100);
    total_bound_store.insert("key-a", "resp_new", "route-a", state(&"b".repeat(512)), 101);
    assert_eq!(
        total_bound_store
            .get("key-a", "resp_old", "route-a", 101)
            .expect_err("the oldest state is evicted at the total byte limit")
            .code(),
        "adapter_continuation_missing"
    );
    assert!(
        total_bound_store
            .get("key-a", "resp_new", "route-a", 101)
            .is_ok()
    );

    let initial = json!({"model": "alias", "input": "x".repeat(1_024)});
    let (_, replay) = NativeResponsesReplayState::from_response(
        &initial,
        "gpt-test",
        &json!({"id": "resp_large_replay", "output": []}),
    )
    .expect("a completed native response is replayable");
    let mut replay_store = NativeResponsesReplayStore::with_limits(4, 60_000, 256, 1_024);
    replay_store.insert("key-a", "resp_large_replay", "route-a", replay, 100);
    assert!(
        replay_store
            .get("key-a", "resp_large_replay", "route-a", 100)
            .is_none()
    );
}
