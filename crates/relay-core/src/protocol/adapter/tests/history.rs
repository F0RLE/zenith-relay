use super::*;

fn prepare_history(
    upstream: WireApi,
    request: &Value,
    previous: Option<AdapterContinuationState>,
) -> AdapterResult<PreparedAdapterRequest> {
    prepare_history_with_stream(upstream, request, previous, false)
}

fn prepare_history_with_stream(
    upstream: WireApi,
    request: &Value,
    previous: Option<AdapterContinuationState>,
    stream: bool,
) -> AdapterResult<PreparedAdapterRequest> {
    SourceAdapter::between(WireApi::Responses, upstream)
        .unwrap()
        .prepare_request(AdapterRequestContext {
            client_wire_api: WireApi::Responses,
            request,
            model: "test",
            stream,
            reasoning_mode: MessagesReasoningMode::Adaptive,
            cache_write_ttl: CacheWriteTtl::Provider,
            previous,
            response_scope: "source-test",
            response_id_seed: "request-test",
        })
}

fn history_request(input: Value) -> Value {
    json!({
        "input": input,
        "reasoning": {"effort": "high"},
        "tools": [{"type":"function","name":"read_file","parameters":{"type":"object"}}]
    })
}

fn native_call_response(upstream: WireApi) -> Value {
    match upstream {
        WireApi::GeminiInteractions => unreachable!("native-only fixture is separate"),
        WireApi::Messages => json!({
            "id":"message-test","type":"message","role":"assistant",
            "stop_reason":"tool_use",
            "content":[
                {"type":"thinking","thinking":"Check file","signature":"synthetic-signature"},
                {"type":"text","text":"Reading"},
                {"type":"tool_use","id":"call_test","name":"read_file","input":{}}
            ]
        }),
        WireApi::Gemini => json!({"candidates":[{
            "content":{"role":"model","parts":[
                {"text":"Check file","thought":true},
                {"functionCall":{"id":"call_test","name":"read_file","args":{}},
                    "thoughtSignature":"synthetic-signature"}
            ]},"finishReason":"STOP"
        }]}),
        WireApi::ChatCompletions => json!({
            "id":"chat-test","choices":[{"finish_reason":"tool_calls","message":{
                "role":"assistant","content":"Reading","reasoning_content":"Check file",
                "tool_calls":[{"id":"call_test","type":"function",
                    "function":{"name":"read_file","arguments":"{}"}}]
            }}]
        }),
        WireApi::Responses => unreachable!(),
    }
}

fn complete_messages(
    request: PreparedAdapterRequest,
    reply: &Value,
    stream: bool,
) -> TranslatedResponse {
    if !stream {
        return request
            .translate_response_bytes(reply.to_string().as_bytes())
            .unwrap()
            .unwrap()
            .translated_response()
            .clone();
    }
    let mut bridge = request.into_stream_bridge().unwrap();
    let mut start = reply.clone();
    start["content"] = json!([]);
    start["stop_reason"] = Value::Null;
    start["usage"]
        .as_object_mut()
        .unwrap()
        .remove("output_tokens");
    let mut events = vec![json!({"type":"message_start","message":start})];
    for (index, block) in reply["content"].as_array().unwrap().iter().enumerate() {
        let mut start = block.clone();
        let deltas = match block["type"].as_str().unwrap() {
            "thinking" => {
                start["thinking"] = "".into();
                start.as_object_mut().unwrap().remove("signature");
                vec![
                    json!({"type":"thinking_delta","thinking":block["thinking"]}),
                    json!({"type":"signature_delta","signature":block["signature"]}),
                ]
            }
            "tool_use" => {
                start["input"] = json!({});
                vec![
                    json!({"type":"input_json_delta","partial_json":"{\"key\":"}),
                    json!({"type":"input_json_delta","partial_json":"\"fixture\"}"}),
                ]
            }
            "text" => {
                start["text"] = "".into();
                vec![json!({"type":"text_delta","text":block["text"]})]
            }
            other => panic!("unexpected fixture block {other}"),
        };
        events.push(json!({"type":"content_block_start","index":index,"content_block":start}));
        for delta in deltas {
            events.push(json!({"type":"content_block_delta","index":index,"delta":delta}));
        }
        events.push(json!({"type":"content_block_stop","index":index}));
    }
    events.extend([
        json!({"type":"message_delta","delta":{"stop_reason":reply["stop_reason"]},
            "usage":{"output_tokens":reply["usage"]["output_tokens"]}}),
        json!({"type":"message_stop"}),
    ]);
    for event in events {
        let event = format!(
            "event: {}\ndata: {event}\n\n",
            event["type"].as_str().unwrap()
        );
        for chunk in event.as_bytes().chunks(19) {
            bridge.push(chunk);
        }
    }
    bridge.finish();
    bridge.completed().expect("terminal message").clone()
}

#[test]
fn long_responses_history_replays_signed_messages_tool_cycle_in_json_and_sse() {
    let upstream = WireApi::Messages;
    let adapter = SourceAdapter::ResponsesToMessages;
    let first_input = json!([{"role":"user","content":"Synthetic history.\n".repeat(8_192)}]);
    let mut reply = native_call_response(upstream);
    reply["content"][2]["input"] = json!({"key":"fixture"});
    reply["usage"] = json!({"input_tokens":17,"output_tokens":5,"cache_creation_input_tokens":251});
    let answer = json!({"id":"msg_followup","type":"message","role":"assistant",
        "content":[{"type":"text","text":"Synthetic answer."}],"stop_reason":"end_turn",
        "usage":{"input_tokens":19,"output_tokens":7,"cache_read_input_tokens":251}});

    for stream in [false, true] {
        let first = prepare_history_with_stream(
            upstream,
            &history_request(first_input.clone()),
            None,
            stream,
        )
        .unwrap();
        let initial = complete_messages(first, &reply, stream);
        assert_eq!(
            initial.response_body["usage"]["input_tokens_details"]["cache_write_tokens"],
            251
        );
        let output = initial.response_body["output"].as_array().unwrap();
        let call = output
            .iter()
            .find(|item| item["type"] == "function_call")
            .unwrap();
        assert_eq!(call["name"], "read_file");
        assert_eq!(call["call_id"], "call_test");
        assert_ne!(call["id"], call["call_id"]);
        assert_eq!(call["arguments"], r#"{"key":"fixture"}"#);
        assert!(
            !initial
                .response_body
                .to_string()
                .contains("synthetic-signature")
        );

        let tool_result = json!({"type":"function_call_output","call_id":call["call_id"],
            "output":"Synthetic result."});
        let mut history = first_input.as_array().unwrap().clone();
        history.extend(output.iter().cloned());
        let state = initial.continuation;
        let mut store = AdapterContinuationStore::default();
        assert!(store.insert_if_stored("key", &initial.response_id, "source-test", state, 1));
        // Lookups ignore reasoning for comparison, but it cannot absorb a
        // later result into the saved prefix or import a foreign signature.
        let reasoning = json!({"type":"reasoning","summary":[],
            "encrypted_content":"synthetic-foreign-state"});
        for after_result in [false, true] {
            let mut next = history.clone();
            if after_result {
                next.extend([tool_result.clone(), reasoning.clone()]);
            } else {
                next.extend([reasoning.clone(), tool_result.clone()]);
            }
            let request = history_request(Value::Array(next));
            let key = adapter
                .continuation_key(WireApi::Responses, &request, "test")
                .unwrap()
                .unwrap();
            let state = store.get("key", &key, "source-test", 2).unwrap();
            let prepared = prepare_history_with_stream(upstream, &request, Some(state), stream);
            if after_result {
                assert_eq!(
                    prepared.unwrap_err(),
                    AdapterError::misplaced_continuation_reasoning()
                );
                continue;
            }
            let prepared = prepared.unwrap();
            let body = prepared.upstream_body();
            let messages = body["messages"].as_array().unwrap();
            assert_eq!(messages.len(), 3);
            assert_eq!(messages[0]["content"][0]["text"], first_input[0]["content"]);
            assert_eq!(messages[1]["content"], reply["content"]);
            assert_eq!(
                messages[2],
                json!({"role":"user","content":[{"type":"tool_result",
                    "tool_use_id":call["call_id"],"content":"Synthetic result."}]})
            );
            assert!(!body.to_string().contains("synthetic-foreign-state"));
            let mut delta = history_request(json!([tool_result]));
            delta["previous_response_id"] = initial.response_id.as_str().into();
            let parent = store
                .get("key", &initial.response_id, "source-test", 2)
                .unwrap();
            let by_id =
                prepare_history_with_stream(upstream, &delta, Some(parent), stream).unwrap();
            let provider_body = serde_json::to_vec(body).unwrap();
            assert_eq!(
                provider_body,
                serde_json::to_vec(by_id.upstream_body()).unwrap()
            );
            let full_bytes = serde_json::to_vec(&request).unwrap().len();
            let delta_bytes = serde_json::to_vec(&delta).unwrap().len();
            assert!(delta_bytes < full_bytes);
            eprintln!(
                "Messages fixture (stream={stream}): client full={full_bytes} B, delta={delta_bytes} B; provider={} B either way",
                provider_body.len()
            );
            let final_reply = complete_messages(prepared, &answer, stream).response_body;
            assert_eq!(
                final_reply["output"][0]["content"][0]["text"],
                "Synthetic answer."
            );
            assert_eq!(
                final_reply["usage"]["input_tokens_details"]["cached_tokens"],
                251
            );
        }
    }
}

#[test]
fn full_responses_history_restores_native_tool_state_on_each_bridge() {
    for upstream in [WireApi::Messages, WireApi::Gemini, WireApi::ChatCompletions] {
        let first_input = json!([{"role":"user","content":"Read the file"}]);
        let first = prepare_history(upstream, &history_request(first_input.clone()), None).unwrap();
        let response = first
            .translate_response_bytes(&serde_json::to_vec(&native_call_response(upstream)).unwrap())
            .unwrap()
            .unwrap();
        let (_, state) = response.continuation().unwrap();
        let mut store = AdapterContinuationStore::new(8, 1_000);
        store.insert(
            "key",
            response.response_id(),
            "source-test",
            state.clone(),
            1,
        );
        let mut input = first_input.as_array().unwrap().clone();
        input.extend(
            response.response_body()["output"]
                .as_array()
                .unwrap()
                .iter()
                .cloned(),
        );
        let call_id = input
            .iter()
            .find_map(|item| item.get("call_id"))
            .unwrap()
            .clone();
        input.push(json!({"type":"function_call_output","call_id":call_id,"output":"contents"}));
        let request = history_request(Value::Array(input));
        let key = SourceAdapter::between(WireApi::Responses, upstream)
            .unwrap()
            .continuation_key(WireApi::Responses, &request, "test")
            .unwrap()
            .unwrap();
        let restored = store.get("key", &key, "source-test", 2).unwrap();
        let continued = prepare_history(upstream, &request, Some(restored)).unwrap();
        let body = continued.upstream_body();
        match upstream {
            WireApi::GeminiInteractions => unreachable!("native-only fixture is separate"),
            WireApi::Messages => {
                assert_eq!(body["messages"].as_array().unwrap().len(), 3);
                assert_eq!(
                    body["messages"][1]["content"],
                    native_call_response(upstream)["content"]
                );
                assert_eq!(body["messages"][2]["content"][0]["tool_use_id"], call_id);
                assert_eq!(body["thinking"]["type"], "adaptive");
            }
            WireApi::Gemini => {
                assert_eq!(body["contents"].as_array().unwrap().len(), 3);
                assert_eq!(
                    body["contents"][1]["parts"],
                    native_call_response(upstream)["candidates"][0]["content"]["parts"]
                );
                assert_eq!(
                    body["contents"][2]["parts"][0]["functionResponse"]["id"],
                    call_id
                );
            }
            WireApi::ChatCompletions => {
                assert_eq!(body["messages"].as_array().unwrap().len(), 3);
                assert_eq!(body["messages"][1]["reasoning_content"], "Check file");
                assert_eq!(body["messages"][2]["tool_call_id"], call_id);
            }
            WireApi::Responses => unreachable!(),
        }
        assert!(store.get("other-key", &key, "source-test", 2).is_err());
        assert!(store.get("key", &key, "other-source", 2).is_err());
        assert!(store.get("key", &key, "source-test", 1_002).is_err());
    }
}

#[test]
fn streamed_custom_tool_full_history_restores_native_gemini_parts() {
    let first_input = json!([
        {"type":"message","role":"developer","content":[{"type":"input_text","text":"Synthetic instructions"}]},
        {"type":"message","role":"user","content":[{"type":"input_text","text":"Synthetic workspace"}]},
        {"type":"message","role":"user","content":[{"type":"input_text","text":"Create and edit a marker"}]}
    ]);
    let request = json!({
        "input": first_input,
        "reasoning": {"effort":"medium"},
        "tool_choice":"auto",
        "tools":[{"type":"custom","name":"apply_patch","format":{"type":"text"}}]
    });
    let first = prepare_history(WireApi::Gemini, &request, None).unwrap();
    let mut bridge = first.into_stream_bridge().unwrap();
    let native_parts = json!([
        {"text":"Starting.","thoughtSignature":"synthetic-text-signature"},
        {"functionCall":{"name":"apply_patch","args":{"input":"synthetic patch"},"id":"call_synthetic"},
            "thoughtSignature":"synthetic-call-signature"}
    ]);
    let mut upstream_parts = native_parts.as_array().unwrap().clone();
    upstream_parts.insert(0, json!({"text":""}));
    upstream_parts.push(json!({"text":""}));
    for (index, part) in upstream_parts.iter().enumerate() {
        let mut candidate = json!({"content":{"role":"model","parts":[part]}});
        if index == upstream_parts.len() - 1 {
            candidate["finishReason"] = "STOP".into();
        }
        let frame = format!("data: {}\n\n", json!({"candidates":[candidate]}));
        bridge.push(frame.as_bytes());
    }
    bridge.finish();
    let response = bridge.completed().expect("stream should complete");
    let mut store = AdapterContinuationStore::new(8, 1_000);
    store.insert(
        "key",
        &response.response_id,
        "source-test",
        response.continuation.clone(),
        1,
    );

    let mut replay = first_input.as_array().unwrap().clone();
    for mut item in response.response_body["output"].as_array().unwrap().clone() {
        if let Some(content) = item.get_mut("content").and_then(Value::as_array_mut) {
            for part in content {
                part.as_object_mut().unwrap().remove("annotations");
            }
            item.as_object_mut().unwrap().remove("status");
        }
        replay.push(item);
    }
    replay.push(json!({
        "type":"custom_tool_call_output","id":"synthetic-result",
        "call_id":"call_synthetic","output":"Synthetic patch applied"
    }));
    let mut continued_request = request.clone();
    continued_request["input"] = replay.into();
    let key = SourceAdapter::ResponsesToGemini
        .continuation_key(WireApi::Responses, &continued_request, "test")
        .unwrap()
        .unwrap();
    let state = store.get("key", &key, "source-test", 2).unwrap();
    let continued = prepare_history(WireApi::Gemini, &continued_request, Some(state)).unwrap();
    let contents = continued.upstream_body()["contents"].as_array().unwrap();
    assert_eq!(contents.len(), 3);
    assert_eq!(contents[1]["parts"], native_parts);
    assert_eq!(
        contents[2]["parts"][0]["functionResponse"],
        json!({"name":"apply_patch","id":"call_synthetic",
            "response":{"output":"Synthetic patch applied"}})
    );
}

#[test]
fn new_user_turn_migrates_visible_history_without_forwarding_foreign_ciphertext() {
    let request = history_request(json!([
        {"role":"user","content":"Old task"},
        {"type":"reasoning","encrypted_content":"synthetic-foreign-ciphertext",
            "summary":[{"type":"summary_text","text":"Public summary"}]},
        {"role":"assistant","phase":"final_answer","content":"Old answer"},
        {"role":"user","content":"New task"}
    ]));
    for upstream in [WireApi::Messages, WireApi::Gemini, WireApi::ChatCompletions] {
        let prepared = prepare_history(upstream, &request, None).unwrap();
        let body = prepared.upstream_body().to_string();
        assert!(!body.contains("synthetic-foreign-ciphertext"));
        assert!(body.contains("Public summary"));
        assert!(body.contains("Old answer"));
        assert!(body.contains("New task"));
    }
    let current = history_request(json!([
        {"role":"user","content":"Current task"},
        {"type":"reasoning","encrypted_content":"synthetic-foreign-ciphertext","summary":[]},
        {"type":"function_call","call_id":"call_test","name":"read_file","arguments":"{}"},
        {"type":"function_call_output","call_id":"call_test","output":"contents"}
    ]));
    for upstream in [WireApi::Messages, WireApi::Gemini, WireApi::ChatCompletions] {
        assert!(prepare_history(upstream, &current, None).is_err());
    }
}

#[test]
fn model_switch_does_not_hide_unresolved_historic_tool_calls() {
    let request = history_request(json!([
        {"role":"user","content":"Old task"},
        {"type":"reasoning","encrypted_content":"synthetic-foreign-ciphertext","summary":[]},
        {"type":"function_call","call_id":"call_test","name":"read_file","arguments":"{}"},
        {"role":"user","content":"New task"}
    ]));
    assert!(prepare_history(WireApi::Messages, &request, None).is_err());
}

#[test]
fn conflicting_state_cannot_replace_a_valid_response_or_its_history_alias() {
    let first = prepare_history(WireApi::Messages, &history_request(json!("Read")), None).unwrap();
    let response = first
        .translate_response_bytes(
            &serde_json::to_vec(&native_call_response(WireApi::Messages)).unwrap(),
        )
        .unwrap()
        .unwrap();
    let (_, state) = response.continuation().unwrap();
    let mut store = AdapterContinuationStore::new(8, 1_000);
    assert!(store.insert_if_stored(
        "key",
        response.response_id(),
        "source-test",
        state.clone(),
        1
    ));
    let mut conflict = state.clone();
    conflict.native_turns.get_mut(&1).unwrap()[0]["signature"] =
        "different-synthetic-signature".into();
    assert!(!store.insert_if_stored(
        "key",
        response.response_id(),
        "source-test",
        conflict.clone(),
        2
    ));
    assert_eq!(
        store
            .get("key", response.response_id(), "source-test", 3)
            .unwrap(),
        *state
    );
    assert!(store.insert_if_stored("key", "another-response", "source-test", conflict, 3));
    assert_eq!(
        store
            .get("key", state.history_key().unwrap(), "source-test", 4)
            .unwrap_err(),
        AdapterError::mismatch(crate::usage::ContinuationMismatch::AmbiguousHistory)
    );
}
