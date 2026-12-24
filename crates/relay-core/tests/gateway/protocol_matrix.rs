use super::*;
use axum::http::Uri;

#[path = "protocol_matrix/metering.rs"]
mod metering;

#[derive(Clone, Copy, PartialEq)]
enum Scenario {
    Plain,
    Metered,
    Interrupted,
}

#[derive(Clone)]
struct MatrixUpstream {
    protocol: WireApi,
    scenario: Scenario,
    requests: Arc<Mutex<Vec<(String, Value)>>>,
}

fn generation_path(protocol: WireApi, streaming: bool) -> &'static str {
    match (protocol, streaming) {
        (WireApi::GeminiInteractions, _) => "/v1beta/interactions",
        (WireApi::Responses, _) => "/v1/responses",
        (WireApi::ChatCompletions, _) => "/v1/chat/completions",
        (WireApi::Messages, _) => "/v1/messages",
        (WireApi::Gemini, false) => "/v1beta/models/matrix-model:generateContent",
        (WireApi::Gemini, true) => "/v1beta/models/matrix-model:streamGenerateContent",
    }
}

fn request_body(protocol: WireApi, streaming: bool) -> Value {
    let mut request = match protocol {
        WireApi::GeminiInteractions => json!({"input":"Synthetic matrix request","store":false}),
        WireApi::Responses => json!({
            "input":"Synthetic matrix request",
            "store":false,
            "include":["reasoning.encrypted_content"],
            "prompt_cache_key":"synthetic-cache-key",
            "client_metadata":{"source":"synthetic-client"},
            "reasoning":null,
            "text":{"format":{"type":"text"}}
        }),
        WireApi::ChatCompletions | WireApi::Messages => {
            json!({"messages":[{"role":"user","content":"Synthetic matrix request"}],"max_tokens":32})
        }
        WireApi::Gemini => {
            json!({"contents":[{"role":"user","parts":[{"text":"Synthetic matrix request"}]}]})
        }
    };
    if protocol != WireApi::Gemini {
        request["model"] = "matrix-model".into();
        request["stream"] = streaming.into();
    }
    if protocol == WireApi::Messages {
        request["system"] = "Synthetic root instruction.".into();
        request["messages"]
            .as_array_mut()
            .unwrap()
            .push(json!({"role":"system","content":"Synthetic initial attachment."}));
    }
    request
}

fn response_body(protocol: WireApi) -> Value {
    match protocol {
        WireApi::GeminiInteractions => {
            json!({"id":"interaction_matrix","status":"completed","model":"matrix-model","steps":[
                {"type":"model_output","content":[{"type":"text","text":"Matrix reply"}]}
            ],"usage":{"total_input_tokens":13,"total_output_tokens":5,"total_thought_tokens":2,"total_tokens":20}})
        }
        WireApi::Responses => json!({
            "id":"resp_matrix","object":"response","status":"completed","model":"matrix-model",
            "output":[{"type":"message","id":"msg_matrix","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Matrix reply","annotations":[]}]}],
            "usage":{"input_tokens":13,"output_tokens":7,"total_tokens":20}
        }),
        WireApi::ChatCompletions => json!({
            "id":"chat_matrix","object":"chat.completion","model":"matrix-model",
            "choices":[{"index":0,"message":{"role":"assistant","content":"Matrix reply"},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":13,"completion_tokens":7,"total_tokens":20}
        }),
        WireApi::Messages => json!({
            "id":"msg_matrix","type":"message","role":"assistant","model":"matrix-model",
            "content":[{"type":"text","text":"Matrix reply"}],"stop_reason":"end_turn",
            "usage":{"input_tokens":13,"output_tokens":7}
        }),
        WireApi::Gemini => json!({
            "candidates":[{"index":0,"content":{"role":"model","parts":[{"text":"Matrix reply"}]},"finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":13,"candidatesTokenCount":5,"thoughtsTokenCount":2,"totalTokenCount":20}
        }),
    }
}

fn stream_events(protocol: WireApi) -> Vec<Value> {
    match protocol {
        WireApi::GeminiInteractions => vec![
            json!({"event_type":"interaction.created","interaction":{"id":"interaction_matrix","status":"in_progress","model":"matrix-model"}}),
            json!({"event_type":"step.start","index":0,"step":{"type":"model_output"}}),
            json!({"event_type":"step.delta","index":0,"delta":{"type":"text","text":"Matrix reply"}}),
            json!({"event_type":"step.stop","index":0,"usage":{"total_input_tokens":13}}),
            json!({"event_type":"interaction.completed","interaction":{"id":"interaction_matrix","status":"completed",
                "usage":{"total_output_tokens":5,"total_thought_tokens":2,"total_tokens":20}
            }}),
        ],
        WireApi::Responses => vec![
            json!({"type":"response.created","response":{"id":"resp_matrix","output":[]}}),
            json!({"type":"response.output_item.added","output_index":0,"item":{"type":"message","id":"msg_matrix","role":"assistant","content":[]}}),
            json!({"type":"response.content_part.added","output_index":0,"content_index":0,"part":{"type":"output_text","text":"","annotations":[]}}),
            json!({"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":"Matrix reply"}),
            json!({"type":"response.completed","response":response_body(protocol)}),
        ],
        WireApi::ChatCompletions => vec![
            json!({"id":"chat_matrix","choices":[{"index":0,"delta":{"role":"assistant","content":"Matrix reply"},"finish_reason":null}]}),
            json!({"id":"chat_matrix","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":13,"completion_tokens":7,"total_tokens":20}}),
        ],
        WireApi::Messages => vec![
            json!({"type":"message_start","message":{"id":"msg_matrix","role":"assistant","model":"matrix-model","content":[],"usage":{"input_tokens":13}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Matrix reply"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":7}}),
            json!({"type":"message_stop"}),
        ],
        WireApi::Gemini => vec![response_body(protocol)],
    }
}

fn stream_body(protocol: WireApi, scenario: Scenario) -> String {
    let mut events = stream_events(protocol);
    if scenario != Scenario::Plain {
        metering::set_counters(protocol, scenario, &mut events);
    }
    let mut body = events
        .iter()
        .enumerate()
        .map(|(index, event)| {
            let (ending, blank) = match index % 4 {
                0 => ("\r", "\r"),
                1 => ("\n", "\r"),
                2 => ("\r\n", "\r\n"),
                _ => ("\n", "\n"),
            };
            let data = serde_json::to_string_pretty(event)
                .unwrap()
                .lines()
                .map(|line| format!("data: {line}{ending}"))
                .collect::<String>();
            format!("{data}{blank}")
        })
        .collect::<String>();
    if protocol == WireApi::ChatCompletions && scenario != Scenario::Interrupted {
        body.push_str("data: [DONE]\n\n");
    }
    body
}

async fn upstream(
    State(state): State<MatrixUpstream>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response<Body> {
    let expected_key = match state.protocol {
        WireApi::Messages => headers
            .get("x-api-key")
            .and_then(|value| value.to_str().ok()),
        WireApi::Gemini | WireApi::GeminiInteractions => headers
            .get("x-goog-api-key")
            .and_then(|value| value.to_str().ok()),
        _ => headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer ")),
    };
    assert_eq!(expected_key, Some(SOURCE_KEY));
    let streaming = body.get("stream").and_then(Value::as_bool).unwrap_or(false)
        || uri.path().ends_with(":streamGenerateContent");
    assert_eq!(uri.path(), generation_path(state.protocol, streaming));
    if state.protocol == WireApi::Gemini && streaming {
        assert_eq!(uri.query(), Some("alt=sse"));
    }
    state
        .requests
        .lock()
        .unwrap()
        .push((uri.path().to_owned(), body));
    if streaming {
        let chunks = stream_body(state.protocol, state.scenario)
            .as_bytes()
            .chunks(11)
            .map(|bytes| Ok::<_, Infallible>(Bytes::copy_from_slice(bytes)))
            .collect::<Vec<_>>();
        Response::builder()
            .header(CONTENT_TYPE, "text/event-stream")
            .body(Body::from_stream(stream::iter(chunks)))
            .unwrap()
    } else if state.scenario == Scenario::Metered {
        Json(metering::reply(state.protocol)).into_response()
    } else {
        Json(response_body(state.protocol)).into_response()
    }
}

#[tokio::test]
async fn chat_pdf_reaches_native_and_converted_upstreams_without_extraction() {
    for output in WireApi::ALL {
        let (provider, observed) = matrix_provider(output, Scenario::Plain).await;
        let mut source = RuntimeSource::unrestricted(ProviderSource {
            id: "pdf-source".into(),
            name: "Synthetic PDF source".into(),
            base_url: format!(
                "{}/{}",
                provider.base_url,
                if output == WireApi::Gemini {
                    "v1beta"
                } else {
                    "v1"
                }
            ),
            api_key: SOURCE_KEY.into(),
            proxy_url: None,
            wire_api: output,
            models: vec!["matrix-model".into()],
        });
        source.protocol_bindings = vec![SourceProtocolBinding {
            wire_api: WireApi::ChatCompletions,
            adapter: SourceAdapter::between(WireApi::ChatCompletions, output).unwrap(),
            reasoning_mode: MessagesReasoningMode::Disabled,
            cache_write_ttl: Default::default(),
            model_ids: vec!["matrix-model".into()],
        }];
        let runtime = GatewayRuntime::from_pool(
            vec![source],
            vec![RuntimeLocalKey::unrestricted(LocalGatewayKey {
                id: "pdf-key".into(),
                secret: LOCAL_KEY.into(),
            })],
            GatewayRuntimeOptions::default(),
            Arc::new(|_| {}),
        )
        .unwrap();
        let relay = spawn(gateway::router(Arc::new(runtime))).await;
        for streaming in [false, true] {
            let response = reqwest::Client::new()
                .post(format!("{}/v1/chat/completions", relay.base_url))
                .bearer_auth(LOCAL_KEY)
                .json(&json!({"model":"matrix-model","stream":streaming,"messages":[{"role":"user","content":[{"type":"file","file":{"filename":"synthetic.pdf","file_data":"data:application/pdf;base64,JVBERi0xLjc="}}]}]}))
                .send().await.unwrap();
            let status = response.status();
            let body = response.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "Chat -> {output:?}: {body}");
            assert!(body.contains("Matrix reply"));
        }
        let requests = observed.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let (data_path, filename_path, expected_data) = match output {
            WireApi::GeminiInteractions => {
                unreachable!("Interactions has no PDF filename field")
            }
            WireApi::ChatCompletions => (
                "/messages/0/content/0/file/file_data",
                "/messages/0/content/0/file/filename",
                "data:application/pdf;base64,JVBERi0xLjc=",
            ),
            WireApi::Responses => (
                "/input/0/content/0/file_data",
                "/input/0/content/0/filename",
                "data:application/pdf;base64,JVBERi0xLjc=",
            ),
            WireApi::Messages => (
                "/messages/0/content/0/source/data",
                "/messages/0/content/0/title",
                "JVBERi0xLjc=",
            ),
            WireApi::Gemini => (
                "/contents/0/parts/0/inlineData/data",
                "/contents/0/parts/0/inlineData/displayName",
                "JVBERi0xLjc=",
            ),
        };
        for (_, body) in requests.iter() {
            assert_eq!(
                body.pointer(data_path).and_then(Value::as_str),
                Some(expected_data),
                "{output:?}: {body}"
            );
            assert_eq!(
                body.pointer(filename_path).and_then(Value::as_str),
                Some("synthetic.pdf"),
                "{output:?}: {body}"
            );
        }
    }
}

async fn matrix_provider(output: WireApi, scenario: Scenario) -> (TestServer, MatrixUpstream) {
    let observed = MatrixUpstream {
        protocol: output,
        scenario,
        requests: Arc::default(),
    };
    let provider = spawn(
        Router::new()
            .fallback(post(upstream))
            .with_state(observed.clone()),
    )
    .await;
    (provider, observed)
}

async fn matrix_gateway(
    provider: &TestServer,
    input: WireApi,
    output: WireApi,
) -> (TestServer, Arc<Mutex<Vec<UsageEvent>>>) {
    let mut source = RuntimeSource::unrestricted(ProviderSource {
        id: "matrix-source".into(),
        name: "Synthetic provider".into(),
        base_url: format!(
            "{}/{}",
            provider.base_url,
            match output {
                WireApi::GeminiInteractions => "v1beta/interactions",
                WireApi::Gemini => "v1beta",
                _ => "v1",
            }
        ),
        api_key: SOURCE_KEY.into(),
        proxy_url: None,
        wire_api: output,
        models: vec!["matrix-model".into()],
    });
    source.protocol_bindings = vec![SourceProtocolBinding {
        wire_api: input,
        adapter: SourceAdapter::between(input, output).unwrap(),
        reasoning_mode: MessagesReasoningMode::Adaptive,
        cache_write_ttl: Default::default(),
        model_ids: vec!["matrix-model".into()],
    }];
    let events = Arc::new(Mutex::new(Vec::<UsageEvent>::new()));
    let sink = events.clone();
    let runtime = GatewayRuntime::from_pool(
        vec![source],
        vec![RuntimeLocalKey::unrestricted(LocalGatewayKey {
            id: "matrix-key".into(),
            secret: LOCAL_KEY.into(),
        })],
        GatewayRuntimeOptions::default(),
        Arc::new(move |event| sink.lock().unwrap().push(event)),
    )
    .unwrap();
    let relay = spawn(gateway::router(Arc::new(runtime))).await;
    (relay, events)
}

#[tokio::test]
async fn all_twenty_five_routes_execute_json_and_sse_with_actual_upstream_usage() {
    for output in WireApi::ALL_NATIVE {
        let (provider, observed) = matrix_provider(output, Scenario::Plain).await;
        for input in WireApi::ALL_NATIVE {
            let (relay, events) = matrix_gateway(&provider, input, output).await;
            for streaming in [false, true] {
                let response = reqwest::Client::new()
                    .post(format!(
                        "{}{}",
                        relay.base_url,
                        generation_path(input, streaming)
                    ))
                    .bearer_auth(LOCAL_KEY)
                    .json(&request_body(input, streaming))
                    .send()
                    .await
                    .unwrap();
                let status = response.status();
                let body = response.text().await.unwrap();
                assert_eq!(
                    status,
                    StatusCode::OK,
                    "{input:?} -> {output:?} stream={streaming}: {body}"
                );
                assert!(
                    body.contains("Matrix reply"),
                    "{input:?} -> {output:?}: {body}"
                );
                assert!(
                    !body.contains("adapter_upstream"),
                    "{input:?} -> {output:?}: {body}"
                );
                if input == WireApi::Messages && output == WireApi::Gemini {
                    let requests = observed.requests.lock().unwrap();
                    let (_, request) = requests.last().unwrap();
                    assert_eq!(
                        request["systemInstruction"]["parts"],
                        json!([
                            {"text":"Synthetic root instruction."},
                            {"text":"Synthetic initial attachment."}
                        ])
                    );
                    assert_eq!(
                        request["contents"],
                        json!([
                            {"role":"user","parts":[{"text":"Synthetic matrix request"}]}
                        ])
                    );
                }
                if streaming {
                    if input == output {
                        assert_eq!(
                            body,
                            stream_body(output, Scenario::Plain),
                            "native {input:?}"
                        );
                    }
                    let terminal = match input {
                        WireApi::GeminiInteractions => "completed",
                        WireApi::Responses => "response.completed",
                        WireApi::ChatCompletions => "[DONE]",
                        WireApi::Messages => "message_stop",
                        WireApi::Gemini => "STOP",
                    };
                    assert!(body.contains(terminal), "{input:?} -> {output:?}: {body}");
                }
            }
            {
                let events = events.lock().unwrap();
                assert_eq!(events.len(), 2, "{input:?} -> {output:?}");
                for event in events.iter() {
                    assert!(
                        event.success,
                        "{input:?} -> {output:?}: {:?}",
                        event.error_category
                    );
                    assert_eq!(event.wire_api, input);
                    assert_eq!(event.input_tokens, Some(13));
                    assert_eq!(event.output_tokens, Some(7));
                    assert_eq!(event.cached_input_tokens, None);
                }
            }
            if input == WireApi::Responses && output != WireApi::Responses {
                let sends_before = observed.requests.lock().unwrap().len();
                for streaming in [false, true] {
                    let response = reqwest::Client::new()
                        .post(format!("{}/v1/responses", relay.base_url))
                        .bearer_auth(LOCAL_KEY)
                        .json(&json!({
                            "model":"matrix-model", "stream":streaming,
                            "input":[{"role":"user","content":"Synthetic input","status":false}]
                        }))
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{output:?}");
                    let error: Value = response.json().await.unwrap();
                    assert_eq!(error["error"]["code"], "adapter_invalid_request");
                    assert_eq!(error["error"]["param"], "input.status");
                }
                assert_eq!(observed.requests.lock().unwrap().len(), sends_before);
            }
        }
        assert_eq!(
            observed.requests.lock().unwrap().len(),
            WireApi::ALL_NATIVE.len() * 2
        );
    }
}
