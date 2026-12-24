use super::*;
use crate::{
    AdapterRequestContext, CacheWriteTtl, MessagesReasoningMode, PreparedAdapterRequest,
    SourceAdapter, TranslatedResponse, WireApi,
};

fn prepare_messages_stream(request: &Value, response_id_seed: &str) -> PreparedAdapterRequest {
    SourceAdapter::MessagesToResponses
        .prepare_request(AdapterRequestContext {
            client_wire_api: WireApi::Messages,
            request,
            model: "test",
            stream: true,
            reasoning_mode: MessagesReasoningMode::Adaptive,
            cache_write_ttl: CacheWriteTtl::Provider,
            previous: None,
            response_scope: "synthetic-bps",
            response_id_seed,
        })
        .unwrap()
}

fn bridge_normalized_output(
    prepared: PreparedAdapterRequest,
    normalizer: Translator,
    fragment_size: usize,
) -> (String, TranslatedResponse) {
    let mut wire = prepared.clone().into_stream_bridge().unwrap();
    let mut parsed = prepared.into_stream_bridge().unwrap();
    for event in normalizer.output {
        for chunk in encode_responses_event(event.clone()).chunks(fragment_size) {
            wire.push(chunk);
        }
        parsed.push_responses_event(event);
    }
    wire.finish();
    parsed.finish();
    let frames: Vec<_> = std::iter::from_fn(|| parsed.pop_output()).collect();
    assert_eq!(
        frames,
        std::iter::from_fn(|| wire.pop_output()).collect::<Vec<_>>()
    );
    let output = String::from_utf8(frames.into_iter().flatten().collect()).unwrap();
    let actual = parsed
        .take_completed()
        .unwrap_or_else(|| panic!("parsed event stream did not complete: {output}"));
    let expected = wire.take_completed().unwrap();
    assert_eq!(actual.response_id, expected.response_id);
    assert_eq!(actual.response_body, expected.response_body);
    assert_eq!(actual.continuation, expected.continuation);
    (output, actual)
}

#[test]
fn search_progress_without_item_events_still_completes_the_messages_tool_turn() {
    let request = json!({"max_tokens":4096,"messages":[{"role":"user","content":"Inspect a synthetic file."}],
        "tools":[{"name":"inspect","input_schema":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}}]});
    let prepared = prepare_messages_stream(&request, "synthetic-search");
    let mut normalizer = Translator::new(prepared.upstream_body().clone());
    for kind in [
        "response.web_search_call.in_progress",
        "response.web_search_call.searching",
        "response.web_search_call.completed",
    ] {
        normalizer.push(&frame(
            json!({"type":kind,"output_index":0,"item_id":"ws_synthetic"}),
        ));
    }
    normalizer.push(&frame(completed(json!([
        {"type":"web_search_call","id":"ws_synthetic","status":"completed"},
        {"type":"message","id":"msg_synthetic","role":"assistant","content":[{"type":"output_text","text":"Inspecting the file.","annotations":[]}]},
        call("inspect")
    ]))));
    let (wire, completed) = bridge_normalized_output(prepared, normalizer, 7);
    assert!(!wire.contains("event: error"), "{wire}");
    assert_eq!(wire.matches("event: message_stop").count(), 1);
    assert_eq!(wire.matches("\"type\":\"tool_use\"").count(), 1);
    assert_eq!(completed.response_body["stop_reason"], "tool_use");
}

#[test]
fn messages_write_svg_and_empty_signature_tool_result_preserve_the_conversation() {
    let request = json!({"max_tokens":4096,"messages":[{"role":"user","content":"Create a synthetic SVG."}],
        "thinking":{"type":"adaptive"},"output_config":{"effort":"max"},
        "tools":[{"name":"Write","input_schema":{"type":"object","properties":{"file_path":{"type":"string"},"content":{"type":"string"}},"required":["file_path","content"],"additionalProperties":false}}]});
    let arguments = json!({"file_path":"synthetic.svg","content":"<svg xmlns=\"http://www.w3.org/2000/svg\">\n<text>test \\ &amp; value</text>\n</svg>"});
    for incremental in [false, true] {
        let prepared = prepare_messages_stream(&request, "synthetic-write");
        let mut normalizer = Translator::new(prepared.upstream_body().clone());
        let mut write = call("Write");
        write["arguments"] = json!({"references":["Write"],"code":arguments.to_string()})
            .to_string()
            .into();
        let native = completed(json!([
            {"type":"reasoning","id":"rs_write","summary":[{"type":"summary_text","text":"Plan the file."},{"type":"summary_text","text":"Preserve SVG escaping."}],"encrypted_content":"synthetic-native-state"},
            {"type":"message","id":"msg_write","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Creating the SVG.","annotations":[]}]},
            write
        ]));
        if incremental {
            emit_unseen_output(&native["response"], &HashSet::new(), |event| {
                normalizer.push(&frame(event));
            });
        }
        normalizer.push(&frame(native.clone()));
        let (wire, completed) = bridge_normalized_output(prepared, normalizer, 7);
        assert!(!wire.contains("event: error"), "{wire}");
        assert_eq!(wire.matches("event: message_stop").count(), 1);
        assert_eq!(wire.matches("\"type\":\"tool_use\"").count(), 1);
        assert_eq!(completed.response_body["content"][3]["input"], arguments);
        let mut content = completed.response_body["content"].clone();
        for part in content.as_array_mut().unwrap() {
            if part["type"] == "thinking" {
                part["signature"] = json!("");
            }
        }
        let mut next = request.clone();
        next["messages"].as_array_mut().unwrap().extend([
            json!({"role":"assistant","content":content}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"call_1","content":"File created successfully."}]}),
        ]);
        let continued = SourceAdapter::MessagesToResponses
            .prepare_request(AdapterRequestContext {
                client_wire_api: WireApi::Messages,
                request: &next,
                model: "test",
                stream: false,
                reasoning_mode: MessagesReasoningMode::Adaptive,
                cache_write_ttl: CacheWriteTtl::Provider,
                previous: Some(completed.continuation),
                response_scope: "synthetic-bps",
                response_id_seed: "synthetic-write-next",
            })
            .unwrap();
        assert_eq!(
            continued.upstream_body()["input"][1],
            native["response"]["output"][0]
        );
        assert_eq!(continued.upstream_body()["input"][4]["call_id"], "call_1");
        assert!(!continued.upstream_body().to_string().contains("signature"));
        let answer = continued
            .translate_response_bytes(
                &serde_json::to_vec(&json!({
                    "id":"resp_write_final","status":"completed","output":[
                        {"type":"message","role":"assistant","content":[
                            {"type":"output_text","text":"The SVG is ready."}
                        ]}
                    ]
                }))
                .unwrap(),
            )
            .unwrap()
            .unwrap();
        let answer = &answer.translated_response().response_body;
        assert_eq!(answer["stop_reason"], "end_turn");
        assert_eq!(answer["content"][0]["text"], "The SVG is ready.");
    }
}

#[test]
fn reasoning_text_and_atomic_tool_complete_through_messages_bridge() {
    let request = json!({"max_tokens":4096,"messages":[{"role":"user","content":"Inspect a synthetic file."}],
        "thinking":{"type":"adaptive"},"output_config":{"effort":"high"},
        "tools":[{"name":"inspect","input_schema":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}}]});
    for incremental in [false, true] {
        let prepared = prepare_messages_stream(&request, "synthetic-request");
        let mut normalizer = Translator::new(prepared.upstream_body().clone());
        let native = completed(json!([
            {"type":"reasoning","id":"rs_synthetic","summary":[{"type":"summary_text","text":"Plan the inspection."}],"encrypted_content":"synthetic-opaque-state"},
            {"type":"message","id":"msg_synthetic","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Inspecting.","annotations":[]}]},
            call("inspect")
        ]));
        if incremental {
            emit_unseen_output(&native["response"], &HashSet::new(), |event| {
                normalizer.push(&frame(event));
            });
        }
        normalizer.push(&frame(native.clone()));
        let (wire, completed) = bridge_normalized_output(prepared, normalizer, 13);
        assert!(!wire.contains("event: error"), "{wire}");
        assert_eq!(wire.matches("event: message_stop").count(), 1);
        assert_eq!(completed.response_body["stop_reason"], "tool_use");
        assert_eq!(completed.response_body["content"][2]["id"], "call_1");
        let mut next = request.clone();
        next["messages"].as_array_mut().unwrap().extend([
            json!({"role":"assistant","content":completed.response_body["content"]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"call_1","content":"inspected"}]}),
        ]);
        next["messages"][1]["content"][0]["signature"] = json!("");
        let continued = SourceAdapter::MessagesToResponses
            .prepare_request(AdapterRequestContext {
                client_wire_api: WireApi::Messages,
                request: &next,
                model: "test",
                stream: false,
                reasoning_mode: MessagesReasoningMode::Adaptive,
                cache_write_ttl: CacheWriteTtl::Provider,
                previous: Some(completed.continuation),
                response_scope: "synthetic-bps",
                response_id_seed: "synthetic-next",
            })
            .unwrap();
        assert_eq!(
            continued.upstream_body()["input"][1],
            native["response"]["output"][0]
        );
        assert_eq!(continued.upstream_body()["input"][4]["call_id"], "call_1");
        let answer = continued.translate_response_bytes(&serde_json::to_vec(&json!({
            "id":"resp_final","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Done."}]}]
        })).unwrap()).unwrap().unwrap();
        assert_eq!(
            answer.translated_response().response_body["stop_reason"],
            "end_turn"
        );
    }
}
