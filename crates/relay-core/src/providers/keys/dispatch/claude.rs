use super::*;
use desktop::{append_result, signed_call, tool_request};

const MESSAGES: WireApi = WireApi::Messages;
const AUTH: [KeyConnector; 2] = [
    KeyConnector::Anthropic,
    KeyConnector::Partner(partner::Provider::Claude),
];

fn supplier(connector: KeyConnector) -> ProviderSource {
    let endpoint = partner::Provider::Claude.hosted_endpoint().unwrap();
    source(connector, &endpoint, MESSAGES)
}

fn scoped(wire: WireApi, body: &str) -> HostedTextRequest {
    let uri = hosted_text_path(wire, MODEL, false)
        .unwrap()
        .parse()
        .unwrap();
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &[42; 32]);
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("x-session-id", "fixture-dialog".parse().unwrap());
    HostedTextRequest::parse_http(&uri, body.as_bytes(), &key, &headers).unwrap()
}

#[tokio::test]
async fn qualified_responses_conversion_preserves_native_usage_tools_and_stream_boundaries() {
    let responses = WireApi::Responses;
    let mut tool = reply(MESSAGES);
    tool["stop_reason"] = "tool_use".into();
    tool["content"] = json!([{"type":"tool_use","id":"toolu_x","name":"status","input":{}}]);
    let (client, peer) = auth_fixture::serve(
        [
            ("application/json", tool.to_string()),
            ("text/event-stream", sse(MESSAGES, false, reply(MESSAGES))),
            ("text/event-stream", "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_test\",\"model\":\"other\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[]}}\n\n".into()),
        ]
        .map(|(mime, body)| {
            (
                "api.anthropic.com".into(),
                "POST /v1/messages?beta=true".into(),
                200,
                mime,
                body,
            )
        })
        .into(),
    )
    .await;
    assert!(HostedTextRuntime::for_client(supplier(AUTH[0]), client.clone(), responses).is_err());
    let history = HostedConversionHistory::default();
    let runtime = HostedTextRuntime::for_client(supplier(AUTH[1]), client.clone(), responses)
        .unwrap()
        .with_conversion_history(&history);
    let mut first = hosted_probe_body(responses, MODEL, "status?", 64, false);
    first["tools"] =
        json!([{"type":"function","name":"status","parameters":{"type":"object","properties":{}}}]);
    let body = first.to_string();
    let (mut small, request, once) = admitted(responses, false, "small", &body);
    small.max_input_bytes = 1;
    assert!(runtime.execute(&small, request, &once).await.is_err());
    assert!(!once.0.load(Ordering::SeqCst));
    let (mut small, request, once) = admitted(responses, false, "overhead", &body);
    // The portable tool declaration fits, but the OAuth envelope does not.
    small.max_input_bytes = 300;
    assert!(body.len() < small.max_input_bytes);
    assert!(matches!(
        runtime.execute(&small, request, &once).await,
        Err(HostedExecutionError::InvalidRequest)
    ));
    assert!(!once.0.load(Ordering::SeqCst));
    let first_text = scoped(responses, &body);
    let (mut attempt, request, once) = admitted(
        responses,
        false,
        "first",
        std::str::from_utf8(first_text.body()).unwrap(),
    );
    attempt.body_binding = first_text.body_binding();
    let mut result = runtime.execute(&attempt, request, &once).await.unwrap();
    assert!(once.0.load(Ordering::SeqCst));
    assert_eq!(result.usage.billable(), [Some(8), Some(2), Some(1)]);
    assert_eq!(result.body["object"], "response");
    let call = &result.body["output"][0];
    assert_eq!(call["type"], "function_call");
    assert_eq!(call["name"], "status");
    // The caller sends portable history, never the native provider state.
    first["input"] = json!([
        {"role":"user","content":"status?"},
        {"type":"function_call","call_id":call["call_id"],"name":"status","arguments":call["arguments"]},
        {"type":"function_call_output","call_id":call["call_id"],"output":"ready"}
    ]);
    first["stream"] = true.into();
    let body = first.to_string();
    let runtime = HostedTextRuntime::for_client(supplier(AUTH[1]), client, responses)
        .unwrap()
        .with_conversion_history(&history);
    let text = scoped(responses, &body);
    // The worker receives the canonical bytes signed by HTTP admission.
    let canonical = std::str::from_utf8(text.body()).unwrap();
    assert!(!history.target(&text, "fixture", "key", 1).unwrap().found());
    for case in [
        "unsettled",
        "missing-dialog",
        "workspace",
        "key",
        "authority",
        "replacement",
    ] {
        let (mut attempt, request, once) = admitted(responses, true, case, canonical);
        if case != "missing-dialog" {
            attempt.body_binding = text.body_binding();
        }
        match case {
            "unsettled" | "missing-dialog" => (),
            "workspace" => attempt.workspace_id = "other".into(),
            "key" => attempt.key_id = "other".into(),
            "authority" => attempt.authority_revision += 1,
            _ => attempt.provider_revision = Some(2),
        }
        let error = runtime
            .start_stream(
                &attempt,
                request,
                &once,
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .err();
        assert_eq!(
            error,
            Some(HostedExecutionError::ResponseContinuationUnavailable),
            "{case}"
        );
        assert!(!once.0.load(Ordering::SeqCst));
        if case == "unsettled" {
            result.conversion_commit.take().unwrap().commit();
        }
    }
    let target = history.target(&text, "fixture", "key", 1).unwrap();
    let endpoint = supplier(AUTH[1]).base_url;
    assert!(target.matches("source", 1, &endpoint));
    assert!(!target.matches("other", 1, &endpoint));
    assert!(!target.matches("source", 2, &endpoint));
    assert!(!target.matches("source", 1, "https://other.invalid"));
    for id in ["second", "wrong-model"] {
        let (mut attempt, request, once) = admitted(responses, true, id, canonical);
        attempt.body_binding = text.body_binding();
        let mut stream = runtime
            .start_stream(
                &attempt,
                request,
                &once,
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert!(once.0.load(Ordering::SeqCst));
        if id == "wrong-model" {
            assert!(stream.next_frame().await.is_err());
            continue;
        }
        let mut output = Vec::new();
        let mut terminal = None;
        while let Some(frame) = stream.next_frame().await.unwrap() {
            output.extend(frame.bytes);
            if let HostedStreamObservation::Terminal { usage, .. } = frame.observation {
                assert!(terminal.replace(usage.billable()).is_none());
            }
        }
        assert_eq!(terminal, Some(result.usage.billable()));
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("response.output_text.delta"));
        assert!(output.contains("response.completed"));
        assert!(!output.contains("message_start"));
    }
    let sent = peer.await.unwrap();
    assert_eq!(sent.len(), 3);
    let payload: Value = serde_json::from_slice(&sent[1].body).unwrap();
    assert!(payload["messages"].to_string().contains("tool_result"));
    assert!(payload.get("input").is_none());
    assert_eq!(payload["max_tokens"], 64);
}

fn vision_request() -> Value {
    let mut body = tool_request(MESSAGES);
    body["messages"][0]["content"] = json!([
        {"type":"image","source":{"type":"base64","media_type":"image/png",
            "data":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="}},
        {"type":"text","text":"Describe the image."}
    ]);
    body["output_config"] = json!({"format":{"type":"json_schema","schema":{
        "type":"object","properties":{"value":{"type":"string"}},"required":["value"],
        "additionalProperties":false
    }}});
    body
}

#[tokio::test]
async fn image_reservation_and_structured_output_survive_the_direct_send_fence() {
    let mut reply = reply(MESSAGES);
    reply["content"] = json!([{"type":"text","text":r#"{"value":"fixture"}"#}]);
    for connector in AUTH {
        let (client, peer) = auth_fixture::serve(vec![(
            "api.anthropic.com".into(),
            "POST /v1/messages?beta=true".into(),
            200,
            "application/json",
            reply.to_string(),
        )])
        .await;
        let runtime = HostedTextRuntime::new(supplier(connector), client).unwrap();
        let body = vision_request().to_string();
        let (mut attempt, request, once) = admitted(MESSAGES, false, "small", &body);
        assert!(matches!(
            runtime.execute(&attempt, request, &once).await,
            Err(HostedExecutionError::InvalidRequest)
        ));
        assert!(!once.0.load(Ordering::SeqCst));
        let (_, request, once) = admitted(MESSAGES, false, "image", &body);
        attempt.max_input_bytes = 100_000;
        let got = runtime.execute(&attempt, request, &once).await.unwrap();
        assert!(once.0.load(Ordering::SeqCst));
        assert_eq!(got.body, reply);
        assert_eq!(got.usage.billable(), [Some(8), Some(2), Some(1)]);
        let sent = peer.await.unwrap();
        assert_eq!(sent.len(), 1);
        if connector == KeyConnector::Anthropic {
            assert_eq!(sent[0].body, body.as_bytes());
        } else {
            let parsed: Value = serde_json::from_slice(&sent[0].body).unwrap();
            assert!(
                parsed["system"][0]["text"]
                    .as_str()
                    .unwrap()
                    .starts_with("x-anthropic-billing-header:")
            );
            assert!(parsed["metadata"]["user_id"].is_string());
        }
        assert_eq!(sent[0].headers.matches("structured-outputs-").count(), 1);
    }
}

fn tool_stream() -> String {
    let mut start = reply(MESSAGES);
    start["content"] = json!([]);
    start["stop_reason"] = Value::Null;
    [
        json!({"type":"message_start","message":start}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"synthetic"}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"signed-fixture"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_2","name":"lookup","input":{}}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"n\":9}"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":7}}),
        json!({"type":"message_stop"}),
    ]
    .iter()
    .map(|event| format!("data: {event}\n\n"))
    .collect()
}

#[tokio::test]
async fn qualified_chat_conversion_keeps_streamed_call_for_a_settled_json_follow_up() {
    let wire = WireApi::ChatCompletions;
    let (client, peer) = auth_fixture::serve(
        [
            ("text/event-stream", tool_stream()),
            ("application/json", reply(MESSAGES).to_string()),
        ]
        .map(|(mime, body)| {
            (
                "api.anthropic.com".into(),
                "POST /v1/messages?beta=true".into(),
                200,
                mime,
                body,
            )
        })
        .into(),
    )
    .await;
    let history = HostedConversionHistory::default();
    assert!(HostedTextRuntime::for_client(supplier(AUTH[0]), client.clone(), wire).is_err());
    let native = HostedTextRuntime::new(supplier(AUTH[1]), client.clone()).unwrap();
    let runtime = HostedTextRuntime::for_client(supplier(AUTH[1]), client, wire)
        .unwrap()
        .with_conversion_history(&history);
    let mut turn = hosted_probe_body(wire, MODEL, "Find", 64, true);
    turn["tools"] = json!([{"type":"function","function":{"name":"lookup","parameters":{
        "type":"object","properties":{"n":{"type":"integer"}}
    }}}]);
    let first = turn.to_string();
    let (attempt, request, once) = admitted(wire, true, "wrong-wire", &first);
    let deadline = Instant::now() + Duration::from_secs(10);
    assert!(
        native
            .start_stream(&attempt, request, &once, deadline)
            .await
            .is_err()
    );
    assert!(!once.0.load(Ordering::SeqCst));
    let (mut attempt, request, once) = admitted(wire, true, "stream", &first);
    attempt.body_binding = scoped(wire, &first).body_binding();
    let mut stream = runtime
        .start_stream(&attempt, request, &once, deadline)
        .await
        .unwrap();
    let mut output = Vec::new();
    let mut billed = None;
    while let Some(frame) = stream.next_frame().await.unwrap() {
        output.extend(frame.bytes);
        if let HostedStreamObservation::Terminal { usage, .. } = frame.observation {
            assert!(billed.replace(usage.billable()).is_none());
        }
    }
    assert_eq!(billed, Some([Some(8), Some(2), Some(7)]));
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains("chat.completion.chunk") && output.contains("lookup"));
    assert!(!output.contains("signed-fixture") && !output.contains("total_tokens"));
    assert_eq!(output.matches("data: [DONE]").count(), 1);
    let call = &stream.converted_response().unwrap()["choices"][0]["message"]["tool_calls"][0];
    assert_eq!(call["function"]["arguments"], r#"{"n":9}"#);
    turn["stream"] = false.into();
    turn["messages"] = json!([
        {"role":"user","content":"Find"},
        {"role":"assistant","content":null,"tool_calls":[call]},
        {"role":"tool","tool_call_id":call["id"],"content":"ready"}
    ]);
    let body = turn.to_string();
    let text = scoped(wire, &body);
    let target = || history.target(&text, "fixture", "key", 1).unwrap();
    assert!(!target().found());
    stream.take_conversion_commit().unwrap().commit();
    assert!(stream.take_conversion_commit().is_none());
    assert!(target().matches("source", 1, &supplier(AUTH[1]).base_url));
    let (mut attempt, request, once) = admitted(wire, false, "result", &body);
    attempt.body_binding = text.body_binding();
    let result = runtime.execute(&attempt, request, &once).await.unwrap();
    assert_eq!(result.body["choices"][0]["message"]["content"], "OK");
    assert_eq!(result.usage.billable(), [Some(8), Some(2), Some(1)]);
    let sent = peer.await.unwrap();
    assert_eq!(sent.len(), 2);
    let payload: Value = serde_json::from_slice(&sent[1].body).unwrap();
    let messages = payload["messages"].to_string();
    assert!(messages.contains("signed-fixture"));
    assert!(messages.contains("tool_result") && messages.contains("toolu_2"));
}

#[tokio::test]
async fn hosted_key_and_grant_preserve_signed_tool_history_and_stream_bytes() {
    for connector in AUTH {
        let frames = tool_stream();
        let signed = signed_call();
        let (client, peer) = auth_fixture::serve(
            [
                ("application/json", signed.to_string()),
                ("text/event-stream", frames.clone()),
                ("application/json", reply(MESSAGES).to_string()),
            ]
            .map(|(mime, body)| {
                (
                    "api.anthropic.com".into(),
                    "POST /v1/messages?beta=true".into(),
                    200,
                    mime,
                    body,
                )
            })
            .into(),
        )
        .await;
        let runtime = HostedTextRuntime::new(supplier(connector), client).unwrap();
        let mut turn = tool_request(MESSAGES);
        turn["tool_choice"] = json!({"type":"auto"});
        turn["thinking"] = json!({"type":"adaptive"});
        turn["output_config"] = json!({"effort":"high"});
        let first = turn.to_string();
        let (attempt, request, once) = admitted(MESSAGES, false, "first", &first);
        let got = runtime.execute(&attempt, request, &once).await.unwrap();
        assert!(once.0.load(Ordering::SeqCst));
        assert_eq!(got.body, signed);
        append_result(MESSAGES, &mut turn, &got.body);
        turn["stream"] = true.into();
        let second = turn.to_string();
        let (attempt, request, once) = admitted(MESSAGES, true, "next", &second);
        let mut stream = runtime
            .start_stream(
                &attempt,
                request,
                &once,
                Instant::now() + Duration::from_secs(10),
            )
            .await
            .unwrap();
        let mut observed = vec![];
        let mut terminal = None;
        while let Some(frame) = stream.next_frame().await.unwrap() {
            observed.extend_from_slice(&frame.bytes);
            if let HostedStreamObservation::Terminal { kind, usage, .. } = frame.observation {
                assert_eq!(kind, HostedTerminalKind::Completed);
                assert!(terminal.replace(usage.billable()).is_none());
            }
        }
        assert_eq!(terminal, Some([Some(8), Some(2), Some(7)]));
        assert!(once.0.load(Ordering::SeqCst));
        assert_eq!(observed, frames.as_bytes());
        let history = turn["messages"].clone();
        let messages = turn["messages"].as_array_mut().unwrap();
        messages.push(json!({"role":"assistant","content":[
            {"type":"thinking","thinking":"synthetic","signature":"signed-fixture"},
            {"type":"tool_use","id":"toolu_2","name":"lookup","input":{"n":9}}]}));
        messages.push(json!({"role":"user","content":[
            {"type":"tool_result","tool_use_id":"toolu_2","content":"done"}]}));
        turn["stream"] = false.into();
        let last = turn.to_string();
        let (attempt, request, once) = admitted(MESSAGES, false, "last", &last);
        let got = runtime.execute(&attempt, request, &once).await.unwrap();
        assert_eq!(got.body, reply(MESSAGES));
        assert!(once.0.load(Ordering::SeqCst));
        let sent = peer.await.unwrap();
        assert_eq!(sent.len(), 3);
        for item in &sent {
            let headers = item.headers.to_ascii_lowercase();
            assert_eq!(headers.matches("anthropic-beta:").count(), 1);
            assert_eq!(headers.matches("effort-2025-11-24").count(), 1);
            assert_eq!(
                headers.contains("oauth-"),
                connector != KeyConnector::Anthropic
            );
            assert!(!headers.contains("synthetic-client"));
        }
        let next: Value = serde_json::from_slice(&sent[1].body).unwrap();
        let last: Value = serde_json::from_slice(&sent[2].body).unwrap();
        if connector == KeyConnector::Anthropic {
            assert_eq!(next["messages"], history);
            assert_eq!(last, turn);
        } else {
            assert_eq!(
                next["messages"].as_array().unwrap().len(),
                history.as_array().unwrap().len()
            );
            assert!(
                next["system"][0]["text"]
                    .as_str()
                    .unwrap()
                    .starts_with("x-anthropic-billing-header:")
            );
            assert!(last["metadata"]["user_id"].is_string());
            assert_eq!(last["messages"].as_array().unwrap().len(), 5);
        }
    }
}

#[test]
fn count_uses_the_selected_credential_and_cannot_move_to_a_compatible_host() {
    let uri = "/v1/messages/count_tokens?beta=true".parse().unwrap();
    let mut body = vision_request();
    let fields = body.as_object_mut().unwrap();
    fields.shift_remove("max_tokens");
    fields.shift_remove("stream");
    let input = body.to_string();
    let count = HostedTokenCount::parse(
        MESSAGES,
        &uri,
        input.clone().into(),
        Some("token-counting-2024-11-01, structured-outputs-2025-12-15"),
    )
    .unwrap();
    let client = reqwest::Client::new();
    for connector in AUTH {
        let mut source = supplier(connector);
        let request = count.request(&client, &source).unwrap();
        assert_eq!(request.url().path(), "/v1/messages/count_tokens");
        assert_eq!(request.url().query(), Some("beta=true"));
        if connector == KeyConnector::Anthropic {
            assert_eq!(
                request.body().unwrap().as_bytes().unwrap(),
                input.as_bytes()
            );
        } else {
            let parsed: Value =
                serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
            assert!(
                parsed["system"][0]["text"]
                    .as_str()
                    .unwrap()
                    .starts_with("x-anthropic-billing-header:")
            );
            assert!(parsed["metadata"]["user_id"].is_string());
        }
        let headers = request.headers();
        let key = connector == KeyConnector::Anthropic;
        assert_eq!(headers.contains_key("x-api-key"), key);
        assert_eq!(headers.contains_key("authorization"), !key);
        let beta = headers["anthropic-beta"].to_str().unwrap();
        assert_eq!(beta.contains("oauth-"), !key);
        assert_eq!(beta.matches("token-counting-").count(), 1);
        assert_eq!(beta.matches("structured-outputs-").count(), 1);
        source.base_url = "https://other.test/v1/messages".into();
        assert!(count.request(&client, &source).is_none());
    }
}

#[tokio::test]
async fn supplier_tools_and_unqualified_destinations_never_consume_a_claim() {
    for direct in [true, false] {
        let mut source = supplier(KeyConnector::Anthropic);
        let mut turn = tool_request(MESSAGES);
        if direct {
            turn["tools"] = json!([{"type":"web_search_20250305","name":"web_search"}]);
        } else {
            source.base_url = "https://other.test/v1/messages".into();
        }
        let runtime = HostedTextRuntime::new(source, reqwest::Client::new())
            .unwrap()
            .with_transport(Arc::new(LostExchange(
                std::io::ErrorKind::ConnectionRefused,
                AtomicBool::new(false),
            )));
        let body = turn.to_string();
        let (attempt, request, once) = admitted(MESSAGES, false, "invalid", &body);
        assert!(matches!(
            runtime.execute(&attempt, request, &once).await,
            Err(HostedExecutionError::InvalidRequest)
        ));
        assert!(!once.0.load(Ordering::SeqCst));
    }
}
