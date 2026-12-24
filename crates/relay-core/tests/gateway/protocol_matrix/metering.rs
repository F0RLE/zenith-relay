use super::*;
use zenith_relay_core::UsageTransport;

// The same usage on five wires: 13 input (4 cached), 7 output (2 thinking).
// Messages separates cache reads. Only the two Google APIs add thoughts to output.
fn input_counts(protocol: WireApi) -> Value {
    match protocol {
        WireApi::Responses => json!({"input_tokens":13,"input_tokens_details":{"cached_tokens":4}}),
        WireApi::ChatCompletions => {
            json!({"prompt_tokens":13,"prompt_tokens_details":{"cached_tokens":4}})
        }
        WireApi::Messages => json!({"input_tokens":9,"cache_read_input_tokens":4}),
        WireApi::Gemini => json!({"promptTokenCount":13,"cachedContentTokenCount":4}),
        WireApi::GeminiInteractions => json!({"total_input_tokens":13,"total_cached_tokens":4}),
    }
}

fn output_counts(protocol: WireApi) -> Value {
    match protocol {
        WireApi::Responses => {
            json!({"output_tokens":7,"output_tokens_details":{"reasoning_tokens":2},"total_tokens":20})
        }
        WireApi::ChatCompletions => {
            json!({"completion_tokens":7,"completion_tokens_details":{"reasoning_tokens":2},"total_tokens":20})
        }
        WireApi::Messages => {
            json!({"output_tokens":7,"output_tokens_details":{"thinking_tokens":2}})
        }
        WireApi::Gemini => {
            json!({"candidatesTokenCount":5,"thoughtsTokenCount":2,"totalTokenCount":20})
        }
        WireApi::GeminiInteractions => {
            json!({"total_output_tokens":5,"total_thought_tokens":2,"total_tokens":20})
        }
    }
}

fn counters(protocol: WireApi) -> Value {
    let mut usage = input_counts(protocol);
    usage
        .as_object_mut()
        .unwrap()
        .extend(output_counts(protocol).as_object().unwrap().clone());
    usage
}

pub(super) fn reply(protocol: WireApi) -> Value {
    let mut body = response_body(protocol);
    let field = if protocol == WireApi::Gemini {
        "usageMetadata"
    } else {
        "usage"
    };
    body[field] = counters(protocol);
    body
}

pub(super) fn set_counters(protocol: WireApi, scenario: Scenario, events: &mut Vec<Value>) {
    let interrupted = scenario == Scenario::Interrupted;
    match protocol {
        WireApi::Responses => {
            events[0]["response"]["usage"] = input_counts(protocol);
            events.last_mut().unwrap()["response"] = reply(protocol);
        }
        WireApi::ChatCompletions => {
            if !interrupted {
                events.last_mut().unwrap()["usage"] = Value::Null;
                events.push(json!({"id":"chat_matrix","choices":[],"usage":counters(protocol)}));
            }
        }
        WireApi::Messages => {
            events[0]["message"]["usage"] = input_counts(protocol);
            events.pop().unwrap(); // message_stop
            events.last_mut().unwrap()["usage"] = output_counts(protocol);
            if !interrupted {
                events.push(json!({"type":"message_stop"}));
            }
        }
        WireApi::GeminiInteractions => {
            let (end, steps) = events.split_last_mut().unwrap();
            steps.last_mut().unwrap()["usage"] = input_counts(protocol);
            end["interaction"]["usage"] = output_counts(protocol);
        }
        WireApi::Gemini => {
            let candidate = &mut events[0]["candidates"][0];
            if interrupted {
                candidate
                    .as_object_mut()
                    .unwrap()
                    .shift_remove("finishReason");
                events[0]["usageMetadata"] = input_counts(protocol);
            } else {
                events[0]
                    .as_object_mut()
                    .unwrap()
                    .shift_remove("usageMetadata");
                events.push(json!({"usageMetadata":counters(protocol)}));
            }
            return;
        }
    }
    if interrupted {
        events.pop().unwrap();
    }
}

fn frames(body: &str) -> Vec<Value> {
    body.replace("\r\n", "\n")
        .replace('\r', "\n")
        .split("\n\n")
        .filter_map(|frame| {
            let data = frame
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .collect::<Vec<_>>()
                .join("\n");
            match data.trim() {
                "" => None,
                "[DONE]" => Some(json!("[DONE]")),
                _ => Some(serde_json::from_str(&data).unwrap()),
            }
        })
        .collect()
}

fn successful_terminal(input: WireApi, frame: &Value) -> bool {
    match input {
        WireApi::Responses => frame["type"] == "response.completed",
        WireApi::ChatCompletions => frame == "[DONE]",
        WireApi::Messages => frame["type"] == "message_stop",
        WireApi::Gemini => frame["candidates"][0]["finishReason"] == "STOP",
        WireApi::GeminiInteractions => frame["event_type"] == "interaction.completed",
    }
}

fn assert_client_counts(input: WireApi, actual: &Value, label: &str) {
    let expected = counters(input);
    for (key, value) in expected.as_object().unwrap() {
        assert_eq!(actual.get(key), Some(value), "{label}: {key} in {actual:?}");
    }
}

fn assert_stream_counts(input: WireApi, events: &[Value], label: &str) {
    // Read only the positions a client of this protocol consumes. In particular,
    // a Responses usage snapshot on response.created cannot replace the final one.
    let mut counts = json!({});
    for event in events {
        let usage = match input {
            WireApi::Responses if successful_terminal(input, event) => &event["response"]["usage"],
            WireApi::ChatCompletions if event["choices"].as_array().is_some_and(Vec::is_empty) => {
                &event["usage"]
            }
            WireApi::Messages if event["type"] == "message_start" => &event["message"]["usage"],
            WireApi::Messages if event["type"] == "message_delta" => &event["usage"],
            WireApi::Gemini => &event["usageMetadata"],
            WireApi::GeminiInteractions if event["event_type"] == "step.stop" => &event["usage"],
            WireApi::GeminiInteractions if successful_terminal(input, event) => {
                &event["interaction"]["usage"]
            }
            _ => continue,
        };
        if let Some(fields) = usage.as_object() {
            counts.as_object_mut().unwrap().extend(fields.clone());
        }
    }
    assert_client_counts(input, &counts, label);
}

fn assert_attempt(
    event: &UsageEvent,
    input: WireApi,
    output: WireApi,
    interrupted: bool,
    label: &str,
) {
    assert_eq!(event.wire_api, input, "{label}");
    assert_eq!(event.success, !interrupted, "{label}");
    // Chat reports usage in a separate chunk after the finish reason.
    let has_input = !interrupted || output != WireApi::ChatCompletions;
    assert_eq!(event.input_tokens, has_input.then_some(13), "{label}");
    assert_eq!(event.cached_input_tokens, has_input.then_some(4), "{label}");
    assert_eq!(event.output_tokens, (!interrupted).then_some(7), "{label}");
    assert_eq!(
        event.reasoning_tokens,
        (!interrupted).then_some(2),
        "{label}"
    );
    assert_eq!(event.total_tokens, (!interrupted).then_some(20), "{label}");
}

async fn check_http(input: WireApi, output: WireApi, scenario: Scenario) {
    let (provider, observed) = matrix_provider(output, scenario).await;
    let (relay, events) = matrix_gateway(&provider, input, output).await;
    let interrupted = scenario == Scenario::Interrupted;
    let client = reqwest::Client::new();
    for streaming in [false, true] {
        if interrupted && !streaming {
            continue;
        }
        let label = format!("{input:?} -> {output:?}, stream={streaming}, cut={interrupted}");
        let mut request = request_body(input, streaming);
        if input == WireApi::ChatCompletions && streaming {
            request["stream_options"] = json!({"include_usage":true});
        }
        let response = client
            .post(format!(
                "{}{}",
                relay.base_url,
                generation_path(input, streaming)
            ))
            .bearer_auth(LOCAL_KEY)
            .json(&request)
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{label}: {body}");
        if streaming {
            let wire = frames(&body);
            let terminals = wire
                .iter()
                .filter(|e| successful_terminal(input, e))
                .count();
            assert_eq!(terminals, usize::from(!interrupted), "{label}: {wire:?}");
            if interrupted {
                assert_eq!(body.matches("Matrix reply").count(), 1, "{label}: {body}");
            } else {
                assert_stream_counts(input, &wire, &label);
            }
        } else {
            let payload: Value = serde_json::from_str(&body).unwrap();
            let field = if input == WireApi::Gemini {
                "usageMetadata"
            } else {
                "usage"
            };
            assert_client_counts(input, &payload[field], &label);
        }
        let sent = usize::from(streaming && !interrupted) + 1;
        assert_eq!(observed.requests.lock().unwrap().len(), sent, "{label}");
        let recorded = events.lock().unwrap();
        let attempts = usage_observations::physical_attempts(&recorded);
        assert_eq!(attempts.len(), sent, "{label}");
        let event = attempts.last().unwrap();
        assert_eq!(event.transport, UsageTransport::Http, "{label}");
        assert_attempt(event, input, output, interrupted, &label);
    }
}

async fn check_socket(output: WireApi, scenario: Scenario) {
    let input = WireApi::Responses;
    let interrupted = scenario == Scenario::Interrupted;
    let label = format!("Responses WS -> {output:?} SSE, cut={interrupted}");
    let (provider, observed) = matrix_provider(output, scenario).await;
    let (relay, events) = matrix_gateway(&provider, input, output).await;
    let upgraded = reqwest::Client::new()
        .get(format!("{}/v1/responses", relay.base_url))
        .bearer_auth(LOCAL_KEY)
        .upgrade()
        .send()
        .await
        .unwrap();
    assert_eq!(
        upgraded.status(),
        StatusCode::SWITCHING_PROTOCOLS,
        "{label}"
    );
    let mut socket = upgraded.into_websocket().await.unwrap();
    let request = json!({"type":"response.create","model":"matrix-model","stream_id":"matrix",
        "input":"Synthetic matrix request"});
    socket
        .send(ClientWsMessage::Text(request.to_string()))
        .await
        .unwrap();
    let mut text = String::new();
    let terminal = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(message) = socket.next().await {
            let ClientWsMessage::Text(data) = message.unwrap() else {
                continue;
            };
            let event: Value = serde_json::from_str(data.as_ref()).unwrap();
            assert_eq!(event["stream_id"], "matrix", "{label}: {event}");
            match event["type"].as_str() {
                Some("response.output_text.delta") => {
                    text.push_str(event["delta"].as_str().unwrap())
                }
                Some(
                    "response.completed" | "response.failed" | "response.incomplete" | "error",
                ) => {
                    return event;
                }
                _ => {}
            }
        }
        panic!("{label}: closed without a terminal")
    })
    .await
    .unwrap_or_else(|_| panic!("{label}: no terminal"));
    assert_eq!(text, "Matrix reply", "{label}: {terminal}");
    if interrupted {
        assert_eq!(terminal["type"], "response.failed", "{label}: {terminal}");
    } else {
        assert!(successful_terminal(input, &terminal), "{label}: {terminal}");
        assert_client_counts(input, &terminal["response"]["usage"], &label);
    }
    {
        let requests = observed.requests.lock().unwrap();
        assert_eq!(requests.len(), 1, "{label}");
        assert_eq!(requests[0].0, generation_path(output, true), "{label}");
        if output != WireApi::Gemini {
            assert_eq!(requests[0].1["stream"], true, "{label}");
        }
    }
    let recorded = events.lock().unwrap();
    let attempts = usage_observations::physical_attempts(&recorded);
    assert_eq!(attempts.len(), 1, "{label}");
    assert_eq!(attempts[0].transport, UsageTransport::Websocket, "{label}");
    assert_attempt(attempts[0], input, output, interrupted, &label);
}

#[tokio::test]
async fn gateway_usage_and_interruption_matrix() {
    println!("\nLoopback client | upstream | cache + thinking | cut without resend | WS -> SSE");
    for input in WireApi::ALL_NATIVE {
        for output in WireApi::ALL_NATIVE {
            check_http(input, output, Scenario::Metered).await;
            check_http(input, output, Scenario::Interrupted).await;
            let socket = if input == WireApi::Responses {
                check_socket(output, Scenario::Metered).await;
                check_socket(output, Scenario::Interrupted).await;
                "ok+cut"
            } else {
                "-"
            };
            println!("{input:?} | {output:?} | JSON+SSE | SSE | {socket}");
        }
    }
}
