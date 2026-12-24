use super::*;

// Two calls to the same function must keep their own payloads, even in reverse order.
fn assert_chain(messages: &[Message], round: usize, label: &str) {
    let mut calls = Vec::new();
    let mut results = Vec::new();
    for block in messages.iter().flat_map(|message| &message.blocks) {
        match block {
            Block::ToolCall {
                id,
                name,
                arguments,
            } => {
                let index = calls.len();
                assert_eq!(
                    id,
                    &format!("call_round_{}_{}", index / 2, index % 2),
                    "{label}"
                );
                assert_eq!(name, "lookup", "{label}");
                assert_eq!(
                    serde_json::from_str::<Value>(arguments).unwrap(),
                    json!({"value":index % 2}),
                    "{label}: {id}"
                );
                calls.push(id);
            }
            Block::ToolResult {
                id,
                name,
                content,
                is_error,
                ..
            } => {
                assert!(!is_error, "{label}: {id}");
                assert_eq!(name, "lookup", "{label}");
                let [Block::Text(text)] = content.as_slice() else {
                    panic!("{label}: expected one result for {id}");
                };
                let expected = format!("result:{id}");
                if text != &expected {
                    // Gemini functionResponse wraps scalar outputs in an object.
                    assert_eq!(
                        serde_json::from_str::<Value>(text).ok(),
                        Some(json!({"output":expected})),
                        "{label}: {id}: {text}"
                    );
                }
                results.push(id);
            }
            _ => {}
        }
    }
    assert_eq!(calls.len(), round * 2, "{label}");
    assert_eq!(results.len(), calls.len(), "{label}");
    let (pairs, _) = calls.as_chunks::<2>();
    let (returned, _) = results.as_chunks::<2>();
    for (pair, result) in pairs.iter().zip(returned) {
        assert_eq!(result, &[pair[1], pair[0]], "{label}");
    }
}

#[test]
fn protocol_matrix_every_adapter_preserves_long_parallel_tool_chains_and_reversed_results() {
    let capabilities = crate::model_metadata::ModelCapabilities {
        reasoning: Some(false),
        interleaved_system: Some(true),
        ..Default::default()
    };
    println!("\nClient | upstream | six rounds of parallel calls + reversed results");
    for client in WireApi::ALL_NATIVE {
        for upstream in WireApi::ALL_NATIVE
            .into_iter()
            .filter(|upstream| *upstream != client)
        {
            for streaming in [false, true] {
                let adapter = SourceAdapter::between(client, upstream).unwrap();
                let mut request = input(client);
                if client == WireApi::Messages {
                    request["system"] = "Synthetic root policy.".into();
                    request["messages"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"role":"system","content":"Synthetic initial attachment."}));
                }
                request["tools"] = tool_history(client)["tools"].clone();
                let mut previous = None;
                for round in 0..=6 {
                    let prepared = adapter.prepare_request_with_capabilities(AdapterRequestContext {
                        client_wire_api: client, request: &request, model: "test", stream: streaming,
                        reasoning_mode: MessagesReasoningMode::Disabled,
                        cache_write_ttl: CacheWriteTtl::Provider, previous,
                        response_scope: "long-chain-test", response_id_seed: &format!("round-{round}"),
                    }, &capabilities).unwrap_or_else(|error| panic!("{client:?} -> {upstream:?}, stream={streaming}, round={round}: {error}"));
                    let mut decoded = decode::request(upstream, prepared.upstream_body()).unwrap();
                    decode::resolve_tool_history(&mut decoded.messages).unwrap();
                    let inline_messages = upstream == WireApi::Messages
                        && matches!(client, WireApi::Responses | WireApi::ChatCompletions);
                    if inline_messages {
                        let notices = prepared.upstream_body()["messages"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .filter(|message| message["role"] == "system")
                            .collect::<Vec<_>>();
                        assert_eq!(notices.len(), round);
                        for (index, notice) in notices.iter().enumerate() {
                            assert_eq!(
                                notice["content"][0]["text"],
                                format!("Synthetic instruction {index}")
                            );
                        }
                    }
                    if client == WireApi::Messages && upstream == WireApi::GeminiInteractions {
                        assert_eq!(
                            prepared.upstream_body()["system_instruction"],
                            "Synthetic root policy.\n\nSynthetic initial attachment."
                        );
                    } else if client == WireApi::Messages {
                        assert_eq!(
                            decoded
                                .messages
                                .iter()
                                .filter(|message| message.role == Role::System)
                                .flat_map(|message| &message.blocks)
                                .collect::<Vec<_>>(),
                            vec![
                                &Block::Text("Synthetic root policy.".into()),
                                &Block::Text("Synthetic initial attachment.".into()),
                            ]
                        );
                    }
                    let label =
                        format!("{client:?} -> {upstream:?}, stream={streaming}, round={round}");
                    assert_chain(&decoded.messages, round, &label);
                    let final_round = round == 6;
                    let completed = if streaming {
                        let bytes = if final_round {
                            sse(upstream)
                        } else {
                            tool_stream(upstream)
                        };
                        let wire = String::from_utf8(bytes)
                            .unwrap()
                            .replace("call_new_", &format!("call_round_{round}_"));
                        let mut bridge = prepared.into_stream_bridge().unwrap();
                        for fragment in wire.as_bytes().chunks(3) {
                            bridge.push(fragment);
                        }
                        bridge.finish();
                        bridge
                            .completed()
                            .unwrap_or_else(|| panic!("{client:?} -> {upstream:?}, round={round}"))
                            .clone()
                    } else {
                        let payload = if final_round {
                            output(upstream)
                        } else {
                            super::architecture::tool_reply(upstream)
                        };
                        let payload = payload
                            .to_string()
                            .replace("call_new_", &format!("call_round_{round}_"));
                        prepared
                            .translate_response_bytes(payload.as_bytes())
                            .unwrap()
                            .unwrap()
                            .translated_response()
                            .clone()
                    };
                    let reply = response::decode(client, &completed.response_body, "test").unwrap();
                    // The JSON tool fixtures for Chat, Messages and Gemini have no counters.
                    // Never borrow a previous round's usage or report missing data as zero.
                    let expected_usage = if final_round {
                        (Some(3), Some(2))
                    } else if streaming
                        || matches!(upstream, WireApi::Responses | WireApi::GeminiInteractions)
                    {
                        (Some(11), Some(7))
                    } else {
                        (None, None)
                    };
                    assert_eq!(
                        (reply.usage.input, reply.usage.output),
                        expected_usage,
                        "{label}"
                    );
                    if final_round {
                        assert!(
                            reply
                                .blocks
                                .iter()
                                .any(|block| matches!(block, Block::Text(text) if text == "Hi"))
                        );
                    } else {
                        request = super::architecture::append_tool_results(
                            client, request, &completed, true,
                        );
                        if inline_messages {
                            let field = if client == WireApi::Responses {
                                "input"
                            } else {
                                "messages"
                            };
                            request[field].as_array_mut().unwrap().push(json!({
                                "role":"system", "content":format!("Synthetic instruction {round}")
                            }));
                        }
                    }
                    previous = Some(completed.continuation);
                }
            }
            println!("{client:?} | {upstream:?} | JSON+SSE");
        }
    }
}
