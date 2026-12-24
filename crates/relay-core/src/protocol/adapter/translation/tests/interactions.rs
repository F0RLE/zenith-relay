use super::*;

fn frames(events: &[Value]) -> Vec<u8> {
    events
        .iter()
        .map(|event| {
            format!(
                "event: {}\r\ndata: {event}\r\n\r\n",
                event["event_type"].as_str().unwrap()
            )
        })
        .collect::<String>()
        .into_bytes()
}

fn signed_steps() -> Value {
    json!([
        {"type":"thought","signature":"opaque-test-signature","summary":[{"type":"text","text":"A summary"}]},
        {"type":"function_call","name":"lookup","id":"call_one","arguments":{"value":1}}
    ])
}

fn signed_events() -> Vec<Value> {
    vec![
        json!({"event_type":"interaction.created","interaction":{"id":"provider_interaction","status":"in_progress"}}),
        json!({"event_type":"step.start","index":0,"step":{"type":"thought"}}),
        json!({"event_type":"step.delta","index":0,"delta":{"type":"thought_summary","content":{"type":"text","text":"A summary"}}}),
        json!({"event_type":"step.delta","index":0,"delta":{"type":"thought_signature","signature":"opaque-test-signature"}}),
        json!({"event_type":"step.stop","index":0,"usage":{"total_input_tokens":11,"total_cached_tokens":4}}),
        json!({"event_type":"step.start","index":1,"step":{"type":"function_call","name":"lookup","id":"call_one","arguments":{}}}),
        json!({"event_type":"step.delta","index":1,"delta":{"type":"arguments_delta","arguments":"{\"value\":"}}),
        json!({"event_type":"step.delta","index":1,"delta":{"type":"arguments_delta","arguments":"1}"}}),
        json!({"event_type":"step.stop","index":1}),
        json!({"event_type":"interaction.status_update","status":"requires_action","interaction_id":"provider_interaction"}),
        json!({"event_type":"interaction.completed","interaction":{"id":"provider_interaction","status":"requires_action","usage":{
            "total_output_tokens":7,"total_thought_tokens":3,"total_tokens":21
        }}}),
    ]
}

#[test]
fn interactions_schema_rejections_identify_tool_parameters_or_output_format() {
    let schema = json!({
        "type":"object",
        "properties":{"label":{"type":"string","maxLength":24}},
        "required":["label"]
    });
    for (request, parameter, chat_path) in [
        (
            json!({"input":"Test","tools":[{"type":"function","name":"lookup","parameters":schema}]}),
            "tools[].parameters",
            "/tools/0/function/parameters",
        ),
        (
            json!({"input":"Test","text":{"format":{"type":"json_schema","name":"result","schema":schema}}}),
            "response_format.schema",
            "/response_format/json_schema/schema",
        ),
    ] {
        for stream in [false, true] {
            let error = try_convert(
                WireApi::Responses,
                WireApi::GeminiInteractions,
                &request,
                stream,
            )
            .unwrap_err();
            assert_eq!(
                error.code(),
                crate::error_codes::ADAPTER_PARAMETER_UNSUPPORTED
            );
            assert_eq!(error.parameter(), Some(parameter));
            let prepared = prepare(
                WireApi::Responses,
                WireApi::ChatCompletions,
                &request,
                stream,
            );
            assert_eq!(prepared.upstream_body().pointer(chat_path), Some(&schema));
        }
    }
}

#[test]
fn interaction_tool_continuation_replays_original_signed_steps_with_late_usage() {
    for streaming in [false, true] {
        let adapter =
            SourceAdapter::between(WireApi::Responses, WireApi::GeminiInteractions).unwrap();
        let mut request = json!({
            "input":"Check the value","tools":[{"type":"function","name":"lookup","parameters":{"type":"object"}}]
        });
        let prepared = prepare(
            WireApi::Responses,
            WireApi::GeminiInteractions,
            &request,
            streaming,
        );
        let completed = if streaming {
            let mut bridge = prepared.into_stream_bridge().unwrap();
            let events = signed_events();
            for chunk in frames(&events[..events.len() - 1]).chunks(5) {
                bridge.push(chunk);
            }
            assert!(!bridge.is_terminal());
            for chunk in frames(&events[events.len() - 1..]).chunks(3) {
                bridge.push(chunk);
            }
            bridge.completed().unwrap().clone()
        } else {
            prepared.translate_response_bytes(&serde_json::to_vec(&json!({
                "id":"provider_interaction","status":"requires_action","steps":signed_steps(),
                "usage":{"total_input_tokens":11,"total_cached_tokens":4,"total_output_tokens":7,"total_thought_tokens":3,"total_tokens":21}
            })).unwrap()).unwrap().unwrap().translated_response().clone()
        };
        let body = &completed.response_body;
        assert_eq!(body["output"][1]["type"], "function_call");
        assert_eq!(body["output"][1]["call_id"], "call_one");
        assert_ne!(body["output"][1]["id"], "call_one");
        assert_eq!(body["usage"]["input_tokens_details"]["cached_tokens"], 4);
        assert_eq!(body["usage"]["output_tokens"], 10);
        assert_eq!(
            body["usage"]["output_tokens_details"]["reasoning_tokens"],
            3
        );
        assert_eq!(body["usage"]["total_tokens"], 21);
        assert!(!body.to_string().contains("opaque-test-signature"));

        request["previous_response_id"] = completed.response_id.into();
        request["input"] =
            json!([{"type":"function_call_output","call_id":"call_one","output":"result"}]);
        let followup = adapter
            .prepare_request(AdapterRequestContext {
                client_wire_api: WireApi::Responses,
                request: &request,
                model: "test",
                stream: streaming,
                reasoning_mode: MessagesReasoningMode::Adaptive,
                cache_write_ttl: CacheWriteTtl::Provider,
                previous: Some(completed.continuation),
                response_scope: "source-test",
                response_id_seed: "followup",
            })
            .unwrap();
        let upstream = followup.upstream_body();
        assert_eq!(upstream["store"], false);
        assert!(upstream.get("previous_interaction_id").is_none());
        let history = upstream["input"].as_array().unwrap();
        assert_eq!(
            &history[1..3],
            signed_steps().as_array().unwrap().as_slice()
        );
        assert_eq!(history[3]["call_id"], "call_one");
        assert_eq!(history[3]["result"], "result");
    }
}

#[test]
fn interaction_stream_does_not_complete_after_eof_error_or_conflicting_snapshot() {
    for failure in [
        None,
        Some(json!({"event_type":"error","error":{"code":"synthetic","message":"Test error"}})),
        Some(json!({"event_type":"interaction.completed","interaction":{
            "id":"provider_interaction","status":"requires_action","steps":[
                {"type":"function_call","name":"lookup","id":"call_one","arguments":{"value":999}}
            ]
        }})),
    ] {
        let client = WireApi::Responses;
        let mut request = input(client);
        request["tools"] = tool_history(client)["tools"].clone();
        let mut bridge = prepare(client, WireApi::GeminiInteractions, &request, true)
            .into_stream_bridge()
            .unwrap();
        let mut events = signed_events();
        events.pop();
        events.extend(failure);
        bridge.push(&frames(&events));
        bridge.finish();
        assert!(bridge.is_terminal());
        assert!(bridge.completed().is_none());
        let stream = std::iter::from_fn(|| bridge.pop_output())
            .flatten()
            .collect::<Vec<_>>();
        let stream = String::from_utf8(stream).unwrap();
        assert!(stream.contains("event: response.failed"));
        assert!(!stream.contains("event: response.completed"));
    }
}

#[test]
fn interaction_delta_and_stop_require_an_open_step_index() {
    let client = WireApi::Responses;
    let prefix = frames(&[
        json!({"event_type":"interaction.created","interaction":{"id":"test","status":"in_progress"}}),
        json!({"event_type":"step.start","index":0,"step":{"type":"model_output"}}),
        json!({"event_type":"step.delta","index":0,"delta":{"type":"text","text":"Hi"}}),
        json!({"event_type":"step.stop","index":0}),
    ]);
    for event_type in ["step.delta", "step.stop"] {
        for index in [None, Some(json!("0")), Some(json!(1)), Some(json!(0))] {
            let mut bridge = prepare(client, WireApi::GeminiInteractions, &input(client), true)
                .into_stream_bridge()
                .unwrap();
            bridge.push(&prefix);
            assert!(!bridge.is_terminal());
            let mut event = json!({"event_type":event_type});
            if let Some(index) = index {
                event["index"] = index;
            }
            if event_type == "step.delta" {
                event["delta"] = json!({"type":"text","text":"Unexpected"});
            }
            bridge.push(&frames(&[event]));
            assert!(bridge.is_terminal());
            assert!(bridge.completed().is_none());
            let stream = std::iter::from_fn(|| bridge.pop_output())
                .flatten()
                .collect::<Vec<_>>();
            assert!(
                String::from_utf8(stream)
                    .unwrap()
                    .contains("interaction.steps")
            );
        }
    }
}

#[test]
fn google_tool_results_preserve_media_json_payload_and_call_identity() {
    let pdf = "JVBERi0xLjQK";
    let image = "AA==";
    let payload = json!({"error":{"reason":"partial"}});
    let gemini = json!({
        "tools":[{"functionDeclarations":[{"name":"lookup","parametersJsonSchema":{"type":"object"}}]}],
        "contents":[
            {"role":"user","parts":[{"text":"Inspect attachments"}]},
            {"role":"model","parts":[{"functionCall":{"name":"lookup","id":"call_media","args":{}}}]},
            {"role":"user","parts":[{"functionResponse":{
                "name":"lookup","id":"call_media","response":payload,"parts":[
                    {"inlineData":{"mimeType":"image/png","data":image}},
                    {"inlineData":{"mimeType":"application/pdf","data":pdf}}
                ]
            }}]}
        ]
    });
    let convert = |client, target, request: &Value, stream| {
        SourceAdapter::between(client, target)
            .unwrap()
            .prepare_request_with_capabilities(
                AdapterRequestContext {
                    client_wire_api: client,
                    request,
                    model: "test",
                    stream,
                    reasoning_mode: MessagesReasoningMode::Disabled,
                    cache_write_ttl: CacheWriteTtl::Provider,
                    previous: None,
                    response_scope: "source-test",
                    response_id_seed: "media-test",
                },
                &crate::model_metadata::ModelCapabilities {
                    reasoning: Some(false),
                    ..Default::default()
                },
            )
            .unwrap()
    };
    for streaming in [false, true] {
        let prepared = convert(
            WireApi::Gemini,
            WireApi::GeminiInteractions,
            &gemini,
            streaming,
        );
        let result = &prepared.upstream_body()["input"][2];
        assert_eq!(
            result,
            &json!({"type":"function_result","name":"lookup","call_id":"call_media","is_error":true,
                "result":[{"type":"text","text":payload.to_string()},
                    {"type":"image","mime_type":"image/png","data":image},
                    {"type":"document","mime_type":"application/pdf","data":pdf}
                ]
            })
        );
        let restored = convert(
            WireApi::GeminiInteractions,
            WireApi::Gemini,
            prepared.upstream_body(),
            streaming,
        );
        let result = &restored.upstream_body()["contents"][2]["parts"][0]["functionResponse"];
        let original = &gemini["contents"][2]["parts"][0]["functionResponse"];
        assert_eq!(result["id"], original["id"]);
        assert_eq!(result["name"], original["name"]);
        assert_eq!(result["parts"], original["parts"]);
        assert_eq!(result["response"]["error"], payload.to_string());
    }
}

fn restore_stateless(
    upstream: WireApi,
    request: &Value,
    previous: &AdapterContinuationState,
) -> AdapterResult<crate::PreparedAdapterRequest> {
    let client = WireApi::GeminiInteractions;
    SourceAdapter::between(client, upstream)
        .unwrap()
        .prepare_request(AdapterRequestContext {
            client_wire_api: client,
            request,
            model: "test",
            stream: request["stream"].as_bool().unwrap_or(false),
            reasoning_mode: MessagesReasoningMode::Adaptive,
            cache_write_ttl: CacheWriteTtl::Provider,
            previous: Some(previous.clone()),
            response_scope: "fixture",
            response_id_seed: "next",
        })
}

#[test]
fn stateless_tool_replay_requires_full_history_and_never_restores_by_id() {
    let client = WireApi::GeminiInteractions;
    let upstream = WireApi::Gemini;
    let mut request = tool_history(client);
    request["store"] = json!(false);
    let mut initial = request.clone();
    initial["input"].as_array_mut().unwrap().truncate(1);
    let mut answer = output(upstream);
    answer["candidates"][0]["content"]["parts"] = json!([{
        "functionCall":{"id":"call_first","name":"lookup","args":{"value":1}},
        "thoughtSignature":"c2lnbmVk"
    }]);
    let first = prepare(client, upstream, &initial, false)
        .translate_response(&answer)
        .unwrap()
        .unwrap();
    let crate::protocol::AdapterResponse::Translated(first) = first;
    let state = first.continuation.interaction_tool_replay().unwrap();
    assert!(!state.is_reusable());
    assert!(state.portable_history.is_none());
    assert_eq!(state.native_turns.len(), 1);
    let restore = |value: &Value| restore_stateless(upstream, value, &state);
    request["input"].as_array_mut().unwrap().truncate(3);
    let next = restore(&request).unwrap();
    assert_eq!(
        next.upstream_body()["contents"][1]["parts"][0]["thoughtSignature"],
        "c2lnbmVk"
    );
    let mut by_id = request.clone();
    by_id["previous_interaction_id"] = json!(first.response_id);
    assert!(restore(&by_id).is_err());
    request["input"][0]["content"][0]["text"] = json!("other conversation");
    assert!(restore(&request).is_err());
}

#[test]
fn stateless_chat_replays_only_the_matching_assistant_tool_turns() {
    let client = WireApi::GeminiInteractions;
    let upstream = WireApi::ChatCompletions;
    let mut request = tool_history(client);
    request["store"] = false.into();
    request
        .as_object_mut()
        .unwrap()
        .remove("system_instruction");
    let mut initial = request.clone();
    initial["input"].as_array_mut().unwrap().truncate(1);
    let restore = |value: &Value, previous: &AdapterContinuationState| {
        restore_stateless(upstream, value, previous)
    };
    let reply = |prepared: crate::PreparedAdapterRequest, index: usize, thought: &str| {
        let call = &request["input"][index];
        let mut answer = output(upstream);
        answer["choices"][0] = json!({"index":0,"finish_reason":"tool_calls","message":{
            "role":"assistant","content":null,"reasoning_content":thought,
            "tool_calls":[{"type":"function","id":call["id"],"function":{
                "name":call["name"],"arguments":call["arguments"].to_string()
            }}]
        }});
        let crate::protocol::AdapterResponse::Translated(first) =
            prepared.translate_response(&answer).unwrap().unwrap();
        assert_eq!(first.response_body["steps"][0]["type"], "function_call");
        assert!(!first.response_body.to_string().contains(thought));
        let state = first.continuation.interaction_tool_replay().unwrap();
        assert!(!state.is_reusable() && state.portable_history.is_none());
        let saved = serde_json::to_string(&state).unwrap();
        assert!(!saved.contains("Check the test value") && !saved.contains("found"));
        state
    };
    let mut next = request.clone();
    next["input"].as_array_mut().unwrap().truncate(3);
    let first = reply(prepare(client, upstream, &initial, false), 1, "private-1");
    let prepared = restore(&next, &first).unwrap();
    assert_eq!(
        prepared.upstream_body()["messages"][1]["reasoning_content"],
        "private-1"
    );
    let second = reply(prepared, 3, "private-2");
    let last = restore(&request, &second).unwrap();
    let messages = &last.upstream_body()["messages"];
    assert_eq!(messages.as_array().unwrap().len(), 5);
    for (i, id, thought) in [
        (1, "call_first", "private-1"),
        (3, "call_second", "private-2"),
    ] {
        assert_eq!(messages[i]["reasoning_content"], thought);
        assert_eq!(messages[i]["tool_calls"][0]["id"], id);
        assert_eq!(messages[i + 1]["tool_call_id"], id);
    }
    let mut text = output(upstream);
    text["choices"][0]["message"]["reasoning_content"] = json!("not-a-tool-thought");
    let crate::protocol::AdapterResponse::Translated(answer) =
        last.translate_response(&text).unwrap().unwrap();
    let after = answer.continuation.interaction_tool_replay().unwrap();
    let saved = serde_json::to_string(&after).unwrap();
    assert!(!saved.contains("not-a-tool-thought") && !saved.contains("found"));
    assert_eq!(after.native_turns, second.native_turns);
    let mut continued = request.clone();
    continued["input"].as_array_mut().unwrap().extend([
        answer.response_body["steps"][0].clone(),
        json!({"type":"user_input","content":"Next"}),
    ]);
    let later = restore(&continued, &after).unwrap();
    let messages = &later.upstream_body()["messages"];
    assert_eq!(messages[1]["reasoning_content"], "private-1");
    assert_eq!(messages[3]["reasoning_content"], "private-2");
    assert!(messages[5].get("reasoning_content").is_none());
    let mut forged = continued.clone();
    forged["input"].as_array_mut().unwrap().insert(
        5,
        json!({"type":"thought","summary":[{"type":"text","text":"not issued"}]}),
    );
    let replay = restore(&forged, &after).unwrap();
    assert_eq!(replay.upstream_body(), later.upstream_body());
    continued["input"][5]["content"][0]["text"] = json!("rewritten");
    assert!(restore(&continued, &after).is_err());
    text["choices"][0]["finish_reason"] = json!("length");
    let crate::protocol::AdapterResponse::Translated(incomplete) = restore(&request, &second)
        .unwrap()
        .translate_response(&text)
        .unwrap()
        .unwrap();
    assert!(incomplete.continuation.interaction_tool_replay().is_none());
    let mut changed = request.clone();
    changed["input"][2]["result"] = json!("different");
    assert!(restore(&changed, &second).is_err());
    let mut promoted = request.clone();
    promoted["store"] = true.into();
    assert!(restore(&promoted, &second).is_err());
    let mut misplaced = second;
    let later = misplaced.native_turns.remove(&3).unwrap();
    misplaced.native_turns.insert(1, later);
    assert!(restore(&request, &misplaced).is_err());
}

#[test]
fn switching_to_stateless_chat_keeps_issued_calls_but_not_the_transcript() {
    let client = WireApi::GeminiInteractions;
    let upstream = WireApi::ChatCompletions;
    let mut request = tool_history(client);
    request["store"] = true.into();
    request["input"].as_array_mut().unwrap().truncate(1);
    let mut answer = output(upstream);
    answer["choices"][0] = json!({"index":0,"finish_reason":"tool_calls","message":{
        "role":"assistant","content":null,"reasoning_content":"issued",
        "tool_calls":[{"type":"function","id":"call_first","function":{
            "name":"lookup","arguments":"{\"value\":1}"
        }}]
    }});
    let crate::protocol::AdapterResponse::Translated(first) =
        prepare(client, upstream, &request, false)
            .translate_response(&answer)
            .unwrap()
            .unwrap();
    assert!(first.continuation.is_reusable());
    let mut next = request.clone();
    next["store"] = false.into();
    next["previous_interaction_id"] = json!(first.response_id);
    next["input"] = json!([{"type":"function_result","call_id":"call_first","result":"found"}]);
    let prepared = restore_stateless(upstream, &next, &first.continuation).unwrap();
    assert_eq!(
        prepared.upstream_body()["messages"][2]["reasoning_content"],
        "issued"
    );
    let crate::protocol::AdapterResponse::Translated(second) = prepared
        .translate_response(&output(upstream))
        .unwrap()
        .unwrap();
    let state = second.continuation.interaction_tool_replay().unwrap();
    assert!(!state.is_reusable() && state.portable_history.is_none());
    assert!(!serde_json::to_string(&state).unwrap().contains("found"));
    request["store"] = false.into();
    request["input"].as_array_mut().unwrap().extend([
        first.response_body["steps"][0].clone(),
        next["input"][0].clone(),
        second.response_body["steps"][0].clone(),
        json!({"type":"user_input","content":"Next"}),
    ]);
    let replay = restore_stateless(upstream, &request, &state).unwrap();
    assert_eq!(
        replay.upstream_body()["messages"][2]["reasoning_content"],
        "issued"
    );
    request["previous_interaction_id"] = json!(second.response_id);
    assert!(restore_stateless(upstream, &request, &state).is_err());
}

#[test]
fn streamed_chat_downgrade_advances_replay_only_on_completion() {
    let client = WireApi::GeminiInteractions;
    let upstream = WireApi::ChatCompletions;
    let mut request = tool_history(client);
    request["store"] = true.into();
    request["input"].as_array_mut().unwrap().truncate(1);
    let mut first = prepare(client, upstream, &request, true)
        .into_stream_bridge()
        .unwrap();
    first.push(b"data: {\"id\":\"chat_tools\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"issued\"}}]}\n\n");
    first.push(&tool_stream(upstream));
    first.finish();
    let first = first.completed().unwrap();
    let calls = first.response_body["steps"].as_array().unwrap();
    assert_eq!(calls.len(), 2);
    let results: Vec<_> = calls
        .iter()
        .map(|call| json!({"type":"function_result","call_id":call["id"],"result":"found"}))
        .collect();
    let mut next = request.clone();
    next["store"] = false.into();
    next["stream"] = true.into();
    next["previous_interaction_id"] = json!(first.response_id);
    next["input"] = json!(results);
    let resume = || {
        restore_stateless(upstream, &next, &first.continuation)
            .unwrap()
            .into_stream_bridge()
            .unwrap()
    };
    let wire = sse(upstream);
    let mut cut = resume();
    cut.push(wire.strip_suffix(b"data: [DONE]\n\n").unwrap());
    cut.finish();
    assert!(cut.completed().is_none());
    let mut complete = resume();
    complete.push(&wire);
    complete.finish();
    let answer = complete.completed().unwrap();
    let state = answer.continuation.interaction_tool_replay().unwrap();
    assert!(!state.is_reusable() && state.portable_history.is_none());
    assert_eq!(state.native_turns.len(), 1);
    assert!(!serde_json::to_string(&state).unwrap().contains("found"));

    request["store"] = false.into();
    let history = request["input"].as_array_mut().unwrap();
    history.extend_from_slice(calls);
    history.extend(results);
    history.push(json!({"type":"thought","summary":[{"type":"text","text":"not issued"}]}));
    history.extend_from_slice(answer.response_body["steps"].as_array().unwrap());
    history.push(json!({"type":"user_input","content":"Next"}));
    let replay = restore_stateless(upstream, &request, &state).unwrap();
    let messages = &replay.upstream_body()["messages"];
    assert_eq!(messages[2]["reasoning_content"], "issued");
    assert!(messages[5].get("reasoning_content").is_none());
    assert!(!messages.to_string().contains("not issued"));
    request["input"][3]["result"] = json!("different");
    assert!(restore_stateless(upstream, &request, &state).is_err());
}

#[test]
fn stateless_streamed_chat_calls_cannot_acquire_client_reasoning() {
    let client = WireApi::GeminiInteractions;
    let upstream = WireApi::ChatCompletions;
    let mut request = tool_history(client);
    request["store"] = false.into();
    request["input"].as_array_mut().unwrap().truncate(1);
    let mut partial = architecture::tool_reply(upstream);
    partial["choices"][0]["finish_reason"] = json!("length");
    let crate::protocol::AdapterResponse::Translated(incomplete) =
        prepare(client, upstream, &request, false)
            .translate_response(&partial)
            .unwrap()
            .unwrap();
    assert!(incomplete.continuation.interaction_tool_replay().is_none());

    let mut stream = prepare(client, upstream, &request, true)
        .into_stream_bridge()
        .unwrap();
    stream.push(&tool_stream(upstream));
    stream.finish();
    let completed = stream.completed().unwrap();
    let previous = completed.continuation.interaction_tool_replay().unwrap();
    let input = request["input"].as_array_mut().unwrap();
    input.push(json!({"type":"thought","summary":[{"type":"text","text":"not issued"}]}));
    let calls = completed.response_body["steps"].as_array().unwrap();
    input.extend_from_slice(calls);
    for call in calls {
        input.push(json!({"type":"function_result","call_id":call["id"],"result":"ok"}));
    }
    let next = restore_stateless(upstream, &request, &previous).unwrap();
    let assistant = &next.upstream_body()["messages"][2];
    assert_eq!(assistant["tool_calls"].as_array().unwrap().len(), 2);
    assert!(assistant.get("reasoning_content").is_none());
    assert!(!next.upstream_body().to_string().contains("not issued"));
}

#[test]
fn converted_interactions_store_false_has_no_reusable_id() {
    let client = WireApi::GeminiInteractions;
    let mut request = input(client);
    request["store"] = false.into();
    let prepared = prepare(client, WireApi::ChatCompletions, &request, false);
    let translated = prepared
        .translate_response_bytes(&serde_json::to_vec(&output(WireApi::ChatCompletions)).unwrap())
        .unwrap()
        .unwrap();
    let state = &translated.translated_response().continuation;
    assert!(!state.is_reusable());
    assert!(state.interaction_tool_replay().is_none());
    request["previous_interaction_id"] = translated.response_body()["id"].clone();
    assert_eq!(
        try_convert(client, WireApi::ChatCompletions, &request, false)
            .unwrap_err()
            .code(),
        AdapterError::continuation_missing().code()
    );
}

#[test]
fn interactions_keeps_legacy_call_metadata_and_ordered_summary_items() {
    let mut request = input(WireApi::Responses);
    request["tools"] = tool_history(WireApi::Responses)["tools"].clone();
    let mut bridge = prepare(
        WireApi::Responses,
        WireApi::GeminiInteractions,
        &request,
        true,
    )
    .into_stream_bridge()
    .unwrap();
    let summary = json!([{"type":"text","text":"First"},{"type":"text","text":"Second"}]);
    let call =
        json!({"type":"function_call","id":"call_legacy","name":"lookup","arguments":{"value":7}});
    let events = [
        json!({"event_type":"interaction.start","interaction":{"id":"legacy","status":"in_progress"}}),
        json!({"event_type":"content.start","index":0,"content":{"type":"thought"}}),
        json!({"event_type":"content.delta","index":0,"delta":{"type":"thought_summary","content":summary[0]}}),
        json!({"event_type":"content.delta","index":0,"delta":{"type":"thought_summary","content":summary[1]}}),
        json!({"event_type":"content.delta","index":0,"delta":{"type":"thought_signature","signature":"synthetic-thought"}}),
        json!({"event_type":"content.stop","index":0}),
        json!({"event_type":"content.start","index":1,"content":{"type":"function_call"}}),
        json!({"event_type":"content.delta","index":1,"delta":{"type":"function_call","id":"call_legacy"}}),
        json!({"event_type":"content.delta","index":1,"delta":{"type":"function_call","name":"lookup","arguments":{"value":7}}}),
        json!({"event_type":"content.stop","index":1}),
        json!({"event_type":"interaction.status_update","interaction_id":"legacy","status":"requires_action"}),
        json!({"event_type":"interaction.complete","interaction":{"id":"legacy","status":"requires_action","outputs":[
            {"type":"thought","summary":[{"type":"text","text":"First","annotations":null},summary[1]],"signature":"synthetic-thought"},
            call
        ]}}),
    ];
    bridge.push(&frames(&events));
    let complete = bridge.completed().unwrap();
    assert_eq!(
        complete.response_body["output"][0]["summary"][0]["text"],
        "First"
    );
    assert_eq!(
        complete.response_body["output"][1]["summary"][0]["text"],
        "Second"
    );
    assert_eq!(
        complete.response_body["output"][2]["call_id"],
        "call_legacy"
    );
    assert_eq!(
        complete.continuation.native_turns[&1][0]["summary"],
        events[11]["interaction"]["outputs"][0]["summary"]
    );
}

#[test]
fn interactions_tool_results_distinguish_text_content_parts_and_objects() {
    let history = |result| {
        json!([
            {"type":"user_input","content":"Check the value"},
            {"type":"function_call","id":"call_one","name":"lookup","arguments":{}},
            {"type":"function_result","call_id":"call_one","result":result}
        ])
    };
    let object = json!({"value":9007199254740993_u64});
    let text = json!(object.to_string());
    let parts = json!([{"type":"text","text":text}]);
    for (result, expected) in [
        (text.clone(), json!({"output":text})),
        (parts.clone(), json!({"output":text})),
        (object.clone(), object.clone()),
    ] {
        let request = json!({"input":history(result)});
        let mut decoded = decode::request(WireApi::GeminiInteractions, &request).unwrap();
        decode::resolve_tool_history(&mut decoded.messages).unwrap();
        let body = encode::request(
            &decoded,
            WireApi::Gemini,
            "test",
            false,
            &BTreeMap::new(),
            MessagesReasoningMode::Disabled,
            None,
        )
        .unwrap();
        assert_eq!(
            body["contents"][2]["parts"][0]["functionResponse"]["response"],
            expected
        );
    }
    let responses = |output| {
        json!({"input":[
            {"role":"user","content":"Check the value"},
            {"type":"function_call","call_id":"call_one","name":"lookup","arguments":"{}"},
            {"type":"function_call_output","call_id":"call_one","output":output}
        ]})
    };
    for (output, expected) in [
        (text.clone(), text.clone()),
        (json!([{"type":"input_text","text":text}]), parts),
        (object.clone(), object),
    ] {
        let mut decoded = decode::request(WireApi::Responses, &responses(output)).unwrap();
        decode::resolve_tool_history(&mut decoded.messages).unwrap();
        let body = encode::request(
            &decoded,
            WireApi::GeminiInteractions,
            "test",
            false,
            &BTreeMap::new(),
            MessagesReasoningMode::Disabled,
            None,
        )
        .unwrap();
        assert_eq!(body["input"][2]["result"], expected);
        assert_eq!(body["input"][2]["name"], "lookup");
    }
}

#[test]
fn interactions_emits_one_complete_summary_item_for_foreign_text_fragments() {
    let request =
        json!({"input":"Synthetic prompt","generation_config":{"thinking_summaries":"auto"}});
    let mut bridge = prepare(
        WireApi::GeminiInteractions,
        WireApi::Responses,
        &request,
        true,
    )
    .into_stream_bridge()
    .unwrap();
    let item = json!({"type":"reasoning","id":"rs_test","summary":[]});
    let completed_item = json!({"type":"reasoning","id":"rs_test","summary":[{"type":"summary_text","text":"One summary"}]});
    for event in [
        json!({"type":"response.created","response":{"id":"resp_test","output":[]}}),
        json!({"type":"response.output_item.added","output_index":0,"item":item}),
        json!({"type":"response.reasoning_summary_part.added","output_index":0,"summary_index":0,"part":{"type":"summary_text","text":""}}),
        json!({"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":0,"delta":"One "}),
        json!({"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":0,"delta":"summary"}),
        json!({"type":"response.reasoning_summary_text.done","output_index":0,"summary_index":0,"text":"One summary"}),
        json!({"type":"response.reasoning_summary_part.done","output_index":0,"summary_index":0,"part":completed_item["summary"][0]}),
        json!({"type":"response.output_item.done","output_index":0,"item":completed_item}),
        json!({"type":"response.completed","response":{"id":"resp_test","status":"completed","output":[completed_item]}}),
    ] {
        bridge.push(format!("data: {event}\n\n").as_bytes());
    }
    let complete = bridge.completed().unwrap();
    assert_eq!(
        complete.response_body["steps"][0]["summary"][0]["text"],
        "One summary"
    );
    let events = std::iter::from_fn(|| bridge.pop_output())
        .map(|frame| serde_json::from_slice::<Value>(&crate::protocol::sse_data(&frame)).unwrap())
        .filter_map(|event| {
            (event["delta"]["type"] == "thought_summary").then(|| event["delta"]["content"].clone())
        })
        .collect::<Vec<_>>();
    assert_eq!(events, [json!({"type":"text","text":"One summary"})]);
}
