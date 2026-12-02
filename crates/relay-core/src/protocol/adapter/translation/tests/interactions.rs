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
    assert!(!translated.translated_response().continuation.is_reusable());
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
