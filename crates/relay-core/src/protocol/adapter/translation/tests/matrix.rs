use super::*;
use serde_json::json;

#[test]
fn all_protocol_paths_include_each_instruction_and_history_text_once() {
    const POLICY_A: &str = "SYNTHETIC_INITIAL_POLICY_SENTINEL";
    const POLICY_B: &str = "SYNTHETIC_ADDITIONAL_POLICY_SENTINEL";
    const QUESTION: &str = "SYNTHETIC_QUESTION_SENTINEL";
    const ANSWER: &str = "SYNTHETIC_ANSWER_SENTINEL";
    const NEXT: &str = "SYNTHETIC_NEXT_SENTINEL";
    for client in WireApi::ALL_NATIVE {
        let request = match client {
            WireApi::GeminiInteractions => json!({
                "model":"test","system_instruction":format!("{POLICY_A}\n\n{POLICY_B}"),"input":[
                    {"type":"user_input","content":[{"type":"text","text":QUESTION}]},
                    {"type":"model_output","content":[{"type":"text","text":ANSWER}]},
                    {"type":"user_input","content":[{"type":"text","text":NEXT}]}
                ]
            }),
            WireApi::Responses => json!({"model":"test","instructions":POLICY_A,"input":[
                {"role":"developer","content":POLICY_B},
                {"role":"user","content":QUESTION},{"role":"assistant","content":ANSWER},{"role":"user","content":NEXT}
            ]}),
            WireApi::ChatCompletions => json!({"model":"test","messages":[
                {"role":"system","content":POLICY_A},{"role":"developer","content":POLICY_B},
                {"role":"user","content":QUESTION},{"role":"assistant","content":ANSWER},{"role":"user","content":NEXT}
            ]}),
            WireApi::Messages => json!({"model":"test","max_tokens":64,"system":[
                {"type":"text","text":POLICY_A},{"type":"text","text":POLICY_B}
            ],"messages":[{"role":"user","content":QUESTION},{"role":"assistant","content":ANSWER},{"role":"user","content":NEXT}]}),
            WireApi::Gemini => {
                json!({"systemInstruction":{"parts":[{"text":POLICY_A},{"text":POLICY_B}]},"contents":[
                    {"role":"user","parts":[{"text":QUESTION}]},{"role":"model","parts":[{"text":ANSWER}]},{"role":"user","parts":[{"text":NEXT}]}
                ]})
            }
        };
        let original = request.clone();
        for upstream in WireApi::ALL_NATIVE {
            let prepared = prepare(client, upstream, &request, false);
            let serialized = prepared.upstream_body().to_string();
            for text in [POLICY_A, POLICY_B, QUESTION, ANSWER, NEXT] {
                assert_eq!(
                    serialized.matches(text).count(),
                    1,
                    "{client:?} -> {upstream:?}: {text}"
                );
            }
        }
        assert_eq!(request, original);
    }
}

pub(super) fn prepare_portable_tool_history(
    client: WireApi,
    upstream: WireApi,
    stream: bool,
) -> crate::PreparedAdapterRequest {
    let capabilities = crate::model_metadata::ModelCapabilities {
        reasoning: Some(false),
        ..Default::default()
    };
    SourceAdapter::between(client, upstream)
        .unwrap()
        .prepare_request_with_capabilities(
            AdapterRequestContext {
                client_wire_api: client,
                request: &tool_history(client),
                model: "test",
                stream,
                reasoning_mode: MessagesReasoningMode::Disabled,
                cache_write_ttl: CacheWriteTtl::Provider,
                previous: None,
                response_scope: "source-test",
                response_id_seed: "request-test",
            },
            &capabilities,
        )
        .unwrap_or_else(|error| panic!("{client:?} -> {upstream:?}: {error}"))
}

#[test]
fn all_twenty_five_request_and_json_contracts() {
    for client in WireApi::ALL_NATIVE {
        for upstream in WireApi::ALL_NATIVE {
            let request = input(client);
            let prepared = prepare(client, upstream, &request, false);
            let body = prepared.upstream_body();
            let key = match upstream {
                WireApi::Responses | WireApi::GeminiInteractions => "input",
                WireApi::Gemini => "contents",
                _ => "messages",
            };
            assert!(body.get(key).is_some(), "{client:?} -> {upstream:?}");
            let translated = prepared
                .translate_response_bytes(&serde_json::to_vec(&output(upstream)).unwrap())
                .unwrap();
            if client == upstream {
                assert!(translated.is_none());
                continue;
            }
            let translated = translated.unwrap();
            let text = match client {
                WireApi::GeminiInteractions => translated
                    .response_body()
                    .pointer("/steps/0/content/0/text"),
                WireApi::Responses => translated
                    .response_body()
                    .pointer("/output/0/content/0/text"),
                WireApi::ChatCompletions => translated
                    .response_body()
                    .pointer("/choices/0/message/content"),
                WireApi::Messages => translated.response_body().pointer("/content/0/text"),
                WireApi::Gemini => translated
                    .response_body()
                    .pointer("/candidates/0/content/parts/0/text"),
            };
            assert_eq!(
                text.and_then(Value::as_str),
                Some("Hi"),
                "{client:?} -> {upstream:?}"
            );
        }
    }
}

#[test]
fn protocol_matrix_adapter_contracts() {
    println!("\nAdapter client | upstream | image/schema/effort | PDF | cache TTL");
    let schema = json!({"type":"object","properties":{"caption":{"type":"string"}},"required":["caption"],"additionalProperties":false});
    for client in WireApi::ALL_NATIVE {
        let request = match client {
            WireApi::GeminiInteractions => json!({
                "model":"test","input":[{"type":"user_input","content":[{"type":"image","mime_type":"image/png","data":"AA=="}]}],
                "response_format":{"type":"text","mime_type":"application/json","schema":schema},
                "generation_config":{"max_output_tokens":128,"thinking_level":"high"}
            }),
            WireApi::Responses => {
                json!({"input":[{"role":"user","content":[{"type":"input_image","image_url":"data:image/png;base64,AA=="}]}],"max_output_tokens":128,"text":{"format":{"type":"json_schema","name":"caption","schema":schema}},"reasoning":{"effort":"high"}})
            }
            WireApi::ChatCompletions => {
                json!({"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,AA=="}}]}],"max_completion_tokens":128,"response_format":{"type":"json_schema","json_schema":{"name":"caption","schema":schema}},"reasoning_effort":"high"})
            }
            WireApi::Messages => {
                json!({"messages":[{"role":"user","content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"AA=="}}]}],"max_tokens":128,"output_config":{"format":{"type":"json_schema","schema":schema},"effort":"high"},"thinking":{"type":"adaptive"}})
            }
            WireApi::Gemini => {
                json!({"contents":[{"role":"user","parts":[{"inlineData":{"mimeType":"image/png","data":"AA=="}}]}],"generationConfig":{"maxOutputTokens":128,"responseMimeType":"application/json","responseJsonSchema":schema,"thinkingConfig":{"thinkingLevel":"high"}}})
            }
        };
        for upstream in WireApi::ALL_NATIVE {
            let adapter = SourceAdapter::between(client, upstream).expect("declared adapter");
            assert_eq!(adapter.is_passthrough(), client == upstream);
            let (image, format, tokens, effort, expected_image) = match upstream {
                WireApi::GeminiInteractions => (
                    "/input/0/content/0/data",
                    "/response_format/schema",
                    "/generation_config/max_output_tokens",
                    "/generation_config/thinking_level",
                    "AA==",
                ),
                WireApi::Responses => (
                    "/input/0/content/0/image_url",
                    "/text/format/schema",
                    "/max_output_tokens",
                    "/reasoning/effort",
                    "data:image/png;base64,AA==",
                ),
                WireApi::ChatCompletions => (
                    "/messages/0/content/0/image_url/url",
                    "/response_format/json_schema/schema",
                    "/max_completion_tokens",
                    "/reasoning_effort",
                    "data:image/png;base64,AA==",
                ),
                WireApi::Messages => (
                    "/messages/0/content/0/source/data",
                    "/output_config/format/schema",
                    "/max_tokens",
                    "/output_config/effort",
                    "AA==",
                ),
                WireApi::Gemini => (
                    "/contents/0/parts/0/inlineData/data",
                    "/generationConfig/responseJsonSchema",
                    "/generationConfig/maxOutputTokens",
                    "/generationConfig/thinkingConfig/thinkingLevel",
                    "AA==",
                ),
            };
            for stream in [false, true] {
                let prepared = prepare(client, upstream, &request, stream);
                let body = prepared.upstream_body();
                let label = format!("{client:?} -> {upstream:?}, stream={stream}");
                assert_eq!(body.pointer(image), Some(&json!(expected_image)), "{label}");
                assert_eq!(body.pointer(format), Some(&schema), "{label}");
                assert_eq!(body.pointer(tokens), Some(&json!(128)), "{label}");
                assert_eq!(body.pointer(effort), Some(&json!("high")), "{label}");
            }
            let pdf = super::documents::check_pdf(client, upstream);
            let ttl = if upstream == WireApi::Messages {
                check_cache_write_ttl(client);
                "5m+1h"
            } else {
                "-"
            };
            println!("{client:?} | {upstream:?} | JSON+SSE | {pdf} | {ttl}");
        }
    }
}

fn check_cache_write_ttl(client: WireApi) {
    let request = input(client);
    for stream in [false, true] {
        for (ttl, expected) in [
            (CacheWriteTtl::FiveMinutes, "5m"),
            (CacheWriteTtl::OneHour, "1h"),
        ] {
            let prepared = SourceAdapter::between(client, WireApi::Messages)
                .expect("every client protocol has a Claude bridge")
                .prepare_request(AdapterRequestContext {
                    client_wire_api: client,
                    request: &request,
                    model: "test",
                    stream,
                    reasoning_mode: MessagesReasoningMode::Adaptive,
                    cache_write_ttl: ttl,
                    previous: None,
                    response_scope: "source-test",
                    response_id_seed: "cache-test",
                })
                .unwrap();
            let body = prepared.upstream_body();
            let cache_ttl = body
                .pointer("/messages/0/content/0/cache_control/ttl")
                .and_then(Value::as_str);
            assert_eq!(cache_ttl, Some(expected), "{client:?} -> Messages");
        }
    }
}

#[test]
fn native_messages_cache_ttl_keeps_automatic_and_explicit_breakpoints_consistent() {
    let request = json!({
        "model":"test",
        "max_tokens":64,
        "cache_control":{"type":"ephemeral","ttl":"5m","scope":"workspace"},
        "system":[{"type":"text","text":"policy","cache_control":{"type":"ephemeral","ttl":"5m","scope":"workspace"}}],
        "tools":[{"name":"lookup","input_schema":{"type":"object"}}],
        "messages":[
            {"role":"user","content":"first"},
            {"role":"assistant","content":[
                {"type":"thinking","thinking":"synthetic","signature":"opaque"},
                {"type":"text","text":"reply"}
            ]},
            {"role":"user","content":"next"}
        ]
    });
    for explicit in [false, true] {
        let mut request = request.clone();
        if !explicit {
            request["system"][0]
                .as_object_mut()
                .unwrap()
                .shift_remove("cache_control");
        } else {
            request["tools"][0]["cache_control"] = json!({"type":"ephemeral","scope":"workspace"});
            request["messages"][1]["content"][1]["cache_control"] =
                json!({"type":"ephemeral","ttl":"5m","scope":"workspace"});
        }
        let prepared = SourceAdapter::Native
            .prepare_request(AdapterRequestContext {
                client_wire_api: WireApi::Messages,
                request: &request,
                model: "test",
                stream: false,
                reasoning_mode: MessagesReasoningMode::Adaptive,
                cache_write_ttl: CacheWriteTtl::OneHour,
                previous: None,
                response_scope: "source-test",
                response_id_seed: "cache-test",
            })
            .unwrap();
        let mut expected = request;
        expected["cache_control"]["ttl"] = json!("1h");
        if explicit {
            expected["system"][0]["cache_control"]["ttl"] = json!("1h");
            expected["tools"][0]["cache_control"]["ttl"] = json!("1h");
            expected["messages"][1]["content"][1]["cache_control"]["ttl"] = json!("1h");
        }
        assert_eq!(prepared.upstream_body(), &expected);
    }
}

#[test]
fn all_twenty_five_stream_contracts_handle_fragmented_frames_and_completion() {
    for client in WireApi::ALL_NATIVE {
        for upstream in WireApi::ALL_NATIVE {
            let request = input(client);
            let prepared = prepare(client, upstream, &request, true);
            let Some(mut bridge) = prepared.into_stream_bridge() else {
                assert_eq!(client, upstream);
                continue;
            };
            for chunk in sse(upstream).chunks(7) {
                bridge.push(chunk);
            }
            bridge.finish();
            assert!(bridge.is_terminal(), "{client:?} -> {upstream:?}");
            assert!(bridge.completed().is_some(), "{client:?} -> {upstream:?}");
            let mut output = Vec::new();
            while let Some(bytes) = bridge.pop_output() {
                output.extend(bytes);
            }
            let output = String::from_utf8(output).unwrap();
            assert!(output.contains("Hi"));
            assert!(
                !output.contains("adapter_upstream_stream_invalid"),
                "{client:?} -> {upstream:?}"
            );
        }
    }
}
#[test]
fn every_stream_conversion_emits_text_before_completion() {
    for client in WireApi::ALL_NATIVE {
        for upstream in WireApi::ALL_NATIVE {
            let prepared = prepare(client, upstream, &input(client), true);
            let Some(mut bridge) = prepared.into_stream_bridge() else {
                assert_eq!(client, upstream);
                continue;
            };
            let mut pending = sse(upstream);
            let mut output = Vec::new();
            while let Some(frame) = crate::protocol::take_sse_event(&mut pending) {
                for chunk in frame.chunks(7) {
                    bridge.push(chunk);
                }
                while let Some(bytes) = bridge.pop_output() {
                    output.extend(bytes);
                }
                if String::from_utf8_lossy(&output).contains("Hi") {
                    break;
                }
            }
            assert!(
                String::from_utf8_lossy(&output).contains("Hi"),
                "{client:?} -> {upstream:?}"
            );
            assert!(!bridge.is_terminal(), "{client:?} -> {upstream:?}");
            assert!(bridge.completed().is_none(), "{client:?} -> {upstream:?}");
        }
    }
}

// Read only client-visible starts and deltas. The completed snapshot can be
// correct even when the deltas assigned an argument to the wrong call.
fn assert_streamed_calls(client: WireApi, frames: &[Value], label: &str) {
    if client == WireApi::Gemini {
        let calls = frames
            .iter()
            .filter_map(|frame| frame.pointer("/candidates/0/content/parts")?.as_array())
            .flatten()
            .filter_map(|part| part.get("functionCall"))
            .collect::<Vec<_>>();
        assert_eq!(
            calls,
            [
                &json!({"id":"call_new_0","name":"lookup","args":{"value":0}}),
                &json!({"id":"call_new_1","name":"lookup","args":{"value":1}})
            ],
            "{label}"
        );
        return;
    }

    let mut arguments = Vec::<String>::new();
    let mut append = |index: &Value, id: &Value, name: &Value, delta: &Value| {
        let index = index.as_u64().unwrap() as usize;
        if !id.is_null() {
            assert_eq!(index, arguments.len(), "{label}");
            assert_eq!(id, &format!("call_new_{index}"), "{label}");
            assert_eq!(name, "lookup", "{label}");
            arguments.push(String::new());
        }
        if let Some(fragment) = delta.as_str() {
            arguments[index].push_str(fragment);
        }
    };
    for frame in frames {
        match client {
            WireApi::Responses => match frame["type"].as_str() {
                Some("response.output_item.added") => append(
                    &frame["output_index"],
                    &frame["item"]["call_id"],
                    &frame["item"]["name"],
                    &frame["item"]["arguments"],
                ),
                Some("response.function_call_arguments.delta") => append(
                    &frame["output_index"],
                    &Value::Null,
                    &Value::Null,
                    &frame["delta"],
                ),
                _ => {}
            },
            WireApi::ChatCompletions => {
                if let Some(calls) = frame["choices"][0]["delta"]["tool_calls"].as_array() {
                    for call in calls {
                        append(
                            &call["index"],
                            &call["id"],
                            &call["function"]["name"],
                            &call["function"]["arguments"],
                        );
                    }
                }
            }
            WireApi::Messages if frame.get("index").is_some() => append(
                &frame["index"],
                &frame["content_block"]["id"],
                &frame["content_block"]["name"],
                &frame["delta"]["partial_json"],
            ),
            WireApi::GeminiInteractions if frame.get("index").is_some() => append(
                &frame["index"],
                &frame["step"]["id"],
                &frame["step"]["name"],
                &frame["delta"]["arguments"],
            ),
            _ => {}
        }
    }
    assert_eq!(arguments.len(), 2, "{label}");
    for (index, raw) in arguments.iter().enumerate() {
        assert_eq!(
            serde_json::from_str::<Value>(raw).ok(),
            Some(json!({"value":index})),
            "{label}: call {index}: {raw}"
        );
    }
}

#[test]
fn protocol_matrix_every_stream_conversion_keeps_tool_ids_order_arguments_and_actual_usage() {
    for client in WireApi::ALL_NATIVE {
        for upstream in WireApi::ALL_NATIVE {
            let Some(mut bridge) =
                prepare_portable_tool_history(client, upstream, true).into_stream_bridge()
            else {
                continue;
            };
            for chunk in tool_stream(upstream).chunks(3) {
                bridge.push(chunk);
            }
            bridge.finish();
            let completed = bridge
                .completed()
                .unwrap_or_else(|| panic!("{client:?} -> {upstream:?}"));
            let result = response::decode(client, &completed.response_body, "test").unwrap();
            let calls = result
                .blocks
                .iter()
                .filter_map(|block| match block {
                    Block::ToolCall {
                        id,
                        name,
                        arguments,
                    } => Some((
                        id.as_str(),
                        name.as_str(),
                        serde_json::from_str::<Value>(arguments).unwrap(),
                    )),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                calls,
                [
                    ("call_new_0", "lookup", json!({"value":0})),
                    ("call_new_1", "lookup", json!({"value":1}))
                ],
                "{client:?} -> {upstream:?}"
            );
            assert_eq!(
                (result.usage.input, result.usage.output),
                (Some(11), Some(7))
            );
            let events = std::iter::from_fn(|| bridge.pop_output())
                .filter_map(|frame| {
                    let data = crate::protocol::sse_data(&frame);
                    (data.as_ref() != b"[DONE]").then(|| serde_json::from_slice(&data).unwrap())
                })
                .collect::<Vec<Value>>();
            let label = format!("{client:?} -> {upstream:?}");
            assert!(!events.iter().any(|e| e.get("error").is_some()), "{label}");
            assert_streamed_calls(client, &events, &label);
        }
    }
}
#[test]
fn unsupported_parameters_fail_before_transport_but_native_extensions_survive() {
    for client in WireApi::ALL_NATIVE {
        let mut value = input(client);
        value["provider_extension"] = json!({"must_preserve":true});
        let native = prepare(client, client, &value, false);
        assert_eq!(
            native.upstream_body()["provider_extension"],
            value["provider_extension"]
        );
        for upstream in WireApi::ALL_NATIVE {
            if client == upstream || client == WireApi::Responses {
                continue;
            }
            let error = TranslationRequest::prepare(
                AdapterRequestContext {
                    client_wire_api: client,
                    request: &value,
                    model: "test",
                    stream: false,
                    reasoning_mode: MessagesReasoningMode::Adaptive,
                    cache_write_ttl: CacheWriteTtl::Provider,
                    previous: None,
                    response_scope: "source",
                    response_id_seed: "request",
                },
                upstream,
                None,
            )
            .unwrap_err();
            assert_eq!(
                error.code(),
                crate::error_codes::ADAPTER_PARAMETER_UNSUPPORTED
            );
        }
    }
}
#[test]
fn absent_usage_remains_unknown() {
    let usage = response::usage(
        WireApi::ChatCompletions,
        &json!({"usage":{"completion_tokens":7}}),
    );
    for protocol in WireApi::ALL_NATIVE {
        let value = response::usage_value(protocol, &usage);
        assert!(value.get("input_tokens").is_none());
        assert!(value.get("prompt_tokens").is_none());
        assert!(value.get("promptTokenCount").is_none());
        assert!(value.get("total_tokens").is_none());
        assert!(value.get("totalTokenCount").is_none());
        assert!(value.get("total_input_tokens").is_none());
    }
}
#[test]
fn all_twenty_five_paths_preserve_multi_turn_tool_history_and_instructions() {
    for client in WireApi::ALL_NATIVE {
        for upstream in WireApi::ALL_NATIVE {
            let prepared = prepare_portable_tool_history(client, upstream, false);
            let mut request = decode::request(upstream, prepared.upstream_body())
                .unwrap_or_else(|error| panic!("{client:?} -> {upstream:?}: {error}"));
            decode::resolve_tool_history(&mut request.messages).unwrap();
            let blocks = request
                .messages
                .iter()
                .flat_map(|message| &message.blocks)
                .collect::<Vec<_>>();
            for expected in ["call_first", "call_second"] {
                assert!(blocks.iter().any(|block| matches!(block, Block::ToolCall { id, name, .. } if id == expected && name == "lookup")), "{client:?} -> {upstream:?}");
                assert!(
                    blocks.iter().any(
                        |block| matches!(block, Block::ToolResult { id, .. } if id == expected)
                    ),
                    "{client:?} -> {upstream:?}"
                );
            }
            assert!(
                request.instructions.is_some()
                    || request
                        .messages
                        .iter()
                        .any(|message| message.role == Role::System)
            );
            assert_eq!(request.tools[0].name, "lookup");
        }
    }
}
