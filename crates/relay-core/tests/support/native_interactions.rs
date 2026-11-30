use super::*;

#[tokio::test]
async fn converted_interactions_resumes_tools_on_the_original_route() {
    let observed = Arc::new(Mutex::new(Vec::<Value>::new()));
    let captured = observed.clone();
    let provider = spawn(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            captured.lock().unwrap().push(body.clone());
            async move {
                let resumed = body["messages"].as_array().unwrap().iter().any(|message| message["role"] == "tool");
                if resumed {
                    return Json(json!({"id":"chat_next","choices":[{"index":0,"message":{"role":"assistant","content":"Synthetic answer"},
                        "finish_reason":"stop"}],"usage":{"prompt_tokens":8,"completion_tokens":1,"total_tokens":9}})).into_response();
                }
                let tool = |id, value| json!({"type":"function","id":id,"function":{"name":"lookup","arguments":format!("{{\"value\":{value}}}")}});
                let calls = [tool("call_a", 1), tool("call_b", 2)];
                let usage = json!({"prompt_tokens":3,"completion_tokens":2,"total_tokens":5});
                if body["stream"] != true {
                    return Json(json!({"id":"chat_first","choices":[{"index":0,"message":{"role":"assistant","tool_calls":calls},"finish_reason":"tool_calls"}],"usage":usage})).into_response();
                }
                let mut call_deltas = calls.clone();
                for (i, call) in call_deltas.iter_mut().enumerate() {
                    call["index"] = i.into();
                }
                let stream = [
                    json!({"id":"chat_first","choices":[{"index":0,"delta":{"role":"assistant","tool_calls":call_deltas},"finish_reason":null}]}),
                    json!({"id":"chat_first","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
                    json!({"id":"chat_first","choices":[],"usage":usage}),
                ].iter().map(|event| format!("data: {event}\n\n")).collect::<String>();
                Response::builder().header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(format!("{stream}data: [DONE]\n\n"))).unwrap()
            }
        }),
    )).await;
    let runtime = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(ProviderSource {
            id: "chat-source".into(),
            name: "Synthetic Chat source".into(),
            base_url: format!("{}/v1/chat/completions", provider.base_url),
            api_key: SOURCE_KEY.into(),
            proxy_url: None,
            wire_api: WireApi::ChatCompletions,
            models: vec!["interactions-test".into(), "other-model".into()],
        })],
        [("local-a", LOCAL_KEY), ("local-b", "other-local-key")]
            .into_iter()
            .map(|(id, secret)| {
                RuntimeLocalKey::unrestricted(LocalGatewayKey {
                    id: id.into(),
                    secret: secret.into(),
                })
            })
            .collect(),
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    let gateway = spawn(gateway::router(Arc::new(runtime))).await;
    let client = reqwest::Client::new();
    let url = format!("{}/v1beta/interactions", gateway.base_url);
    for streaming in [false, true] {
        let first = client
            .post(&url)
            .header("x-goog-api-key", LOCAL_KEY)
            .json(&json!({
                "model":"interactions-test","stream":streaming,"input":"Synthetic question",
                "tools":[{"type":"function","name":"lookup","parameters":{"type":"object"}}]
            }))
            .send()
            .await
            .unwrap();
        let status = first.status();
        let wire = first.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{wire}");
        let interaction: Value = if streaming {
            assert!(wire.contains("event: step.start"));
            assert!(wire.contains("call_a") && wire.contains("call_b"));
            wire.lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .find(|event| event["event_type"] == "interaction.completed")
                .unwrap()["interaction"]
                .clone()
        } else {
            serde_json::from_str(&wire).unwrap()
        };
        assert_eq!(interaction["status"], "requires_action");
        assert_eq!(interaction["usage"]["total_tokens"], 5);
        let next = json!({
            "model":"interactions-test","previous_interaction_id":interaction["id"],"input":[
                {"type":"function_result","call_id":"call_b","result":"Second"},
                {"type":"function_result","call_id":"call_a","result":"First"}
            ]
        });
        for (secret, request) in [
            ("other-local-key", next.clone()),
            (LOCAL_KEY, {
                let mut changed = next.clone();
                changed["model"] = "other-model".into();
                changed
            }),
        ] {
            let response = client
                .post(&url)
                .header("x-goog-api-key", secret)
                .json(&request)
                .send()
                .await
                .unwrap();
            assert!(!response.status().is_success());
        }
        let response = client
            .post(&url)
            .header("x-goog-api-key", LOCAL_KEY)
            .json(&next)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let answer: Value = response.json().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["steps"][0]["content"][0]["text"], "Synthetic answer");
    }
    let requests = observed.lock().unwrap();
    assert_eq!(requests.len(), 4);
    for followup in [&requests[1], &requests[3]] {
        assert!(followup.get("previous_interaction_id").is_none());
        assert_eq!(followup["messages"][1]["tool_calls"][0]["id"], "call_a");
        assert_eq!(followup["messages"][1]["tool_calls"][1]["id"], "call_b");
        assert_eq!(
            followup["messages"][2],
            json!({"role":"tool","tool_call_id":"call_b","content":"Second"})
        );
        assert_eq!(
            followup["messages"][3],
            json!({"role":"tool","tool_call_id":"call_a","content":"First"})
        );
    }
}

#[tokio::test]
async fn native_interactions_preserves_tools_and_scopes_json_and_sse_continuations() {
    for first_stream in [false, true] {
        for next_stream in [false, true] {
            let observed = Arc::new(Mutex::new(Vec::new()));
            let captured = observed.clone();
            let upstream = spawn(Router::new().route("/v1beta/interactions", post(move |headers:HeaderMap, Json(body):Json<Value>| {
                assert_eq!(headers.get("x-goog-api-key").unwrap(), SOURCE_KEY);
                assert!(headers.get(AUTHORIZATION).is_none());
                captured.lock().unwrap().push(body.clone());
                async move {
                    let resumed = body.get("previous_interaction_id").is_some();
                    let id = if resumed {"interaction-next"} else {"interaction-first"};
                    let outputs = if resumed {json!([{"type":"text","text":"Synthetic final answer"}])} else {json!([
                        {"type":"function_call","id":"call-a","name":"lookup","arguments":{"value":1}},
                        {"type":"function_call","id":"call-b","name":"lookup","arguments":{"value":2}}
                    ])};
                    let status = if resumed {"completed"} else {"requires_action"};
                    let usage = json!({"total_input_tokens":3,"total_output_tokens":2,"total_thought_tokens":1,"total_cached_tokens":0,"total_tokens":6});
                    let response = json!({"id":id,"model":"interactions-test","status":status,"outputs":outputs,"usage":usage});
                    if body["stream"] == true {
                        let mut events = vec![json!({"event_type":"interaction.created","interaction":{"id":id,"status":"in_progress"}})];
                        for (index, output) in outputs.as_array().unwrap().iter().enumerate() {
                            events.push(json!({"event_type":"step.start","index":index,"step":output}));
                            events.push(json!({"event_type":"step.stop","index":index}));
                        }
                        events.push(json!({"event_type":"interaction.status_update","interaction_id":id,"status":status}));
                        events.push(json!({"event_type":"interaction.completed","interaction":{"id":id,"status":status,"usage":usage}}));
                        Response::builder().header(CONTENT_TYPE,"text/event-stream").body(Body::from(events.iter().map(|event|format!("data: {event}\r\n\r\n")).collect::<String>())).unwrap()
                    } else { Json(response).into_response() }
                }
            }))).await;
            let events = Arc::new(Mutex::new(Vec::new()));
            let sink = events.clone();
            let source = ProviderSource {
                id: "native-interactions".into(),
                name: "Synthetic Interactions".into(),
                base_url: format!("{}/v1beta/interactions", upstream.base_url),
                api_key: SOURCE_KEY.into(),
                proxy_url: None,
                wire_api: WireApi::GeminiInteractions,
                models: vec!["interactions-test".into(), "other-model".into()],
            };
            let runtime = Arc::new(
                GatewayRuntime::from_pool(
                    vec![RuntimeSource::unrestricted(source)],
                    vec![
                        RuntimeLocalKey::unrestricted(LocalGatewayKey {
                            id: "local-a".into(),
                            secret: LOCAL_KEY.into(),
                        }),
                        RuntimeLocalKey::unrestricted(LocalGatewayKey {
                            id: "local-b".into(),
                            secret: "other-local-key".into(),
                        }),
                    ],
                    GatewayRuntimeOptions::default(),
                    Arc::new(move |event| sink.lock().unwrap().push(event)),
                )
                .unwrap(),
            );
            let gateway = spawn(gateway::router(runtime)).await;
            let client = reqwest::Client::new();
            let url = format!("{}/v1beta/interactions", gateway.base_url);
            let original = json!({"model":"interactions-test","input":"Synthetic task","stream":first_stream,
                "generation_config":{"seed":9007199254740993_u64},"tools":[{"type":"function","name":"lookup","parameters":{"type":"object","properties":{"value":{"type":"integer"}}}}]});
            let first = client
                .post(&url)
                .bearer_auth(LOCAL_KEY)
                .json(&original)
                .send()
                .await
                .unwrap();
            let status = first.status();
            let text = first.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{text}");
            assert!(
                text.contains("interaction-first"),
                "first_stream={first_stream} next_stream={next_stream} response={text}"
            );
            let next = json!({"model":"interactions-test","previous_interaction_id":"interaction-first","stream":next_stream,
                "input":[{"type":"function_result","call_id":"call-b","result":"second"},{"type":"function_result","call_id":"call-a","result":"first"}],"tools":original["tools"]});
            let response = client
                .post(&url)
                .bearer_auth(LOCAL_KEY)
                .json(&next)
                .send()
                .await
                .unwrap();
            let status = response.status();
            let text = response.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{text}");
            assert!(text.contains("interaction-next"), "{text}");
            for (secret, mut invalid) in [
                ("other-local-key", next.clone()),
                (LOCAL_KEY, next.clone()),
                (
                    LOCAL_KEY,
                    json!({"model":"interactions-test","input":"x","background":true}),
                ),
            ] {
                if secret == LOCAL_KEY && invalid.get("previous_interaction_id").is_some() {
                    invalid["model"] = "other-model".into();
                }
                let response = client
                    .post(&url)
                    .bearer_auth(secret)
                    .json(&invalid)
                    .send()
                    .await
                    .unwrap();
                let status = response.status();
                let text = response.text().await.unwrap();
                assert!(
                    !status.is_success(),
                    "unexpected foreign/background continuation: first_stream={first_stream} next_stream={next_stream} model={} background={} foreign_key={} body={text}",
                    invalid["model"],
                    invalid["background"],
                    secret != LOCAL_KEY
                );
            }
            let requests = observed.lock().unwrap();
            assert_eq!(requests.len(), 2);
            assert_eq!(requests[0]["input"], original["input"]);
            assert_eq!(requests[0]["tools"], original["tools"]);
            assert_eq!(
                requests[0]["generation_config"],
                original["generation_config"]
            );
            assert_eq!(requests[1]["input"], next["input"]);
            assert_eq!(requests[1]["previous_interaction_id"], "interaction-first");
            let ledger = events.lock().unwrap();
            let successes = ledger
                .iter()
                .filter(|event| event.success)
                .collect::<Vec<_>>();
            assert_eq!(successes.len(), 2, "{ledger:?}");
            assert!(
                successes
                    .iter()
                    .all(|event| event.wire_api == WireApi::GeminiInteractions
                        && event.input_tokens == Some(3)
                        && event.output_tokens == Some(3)
                        && event.reasoning_tokens == Some(1)
                        && event.cached_input_tokens == Some(0))
            );
        }
    }
}

#[tokio::test]
async fn long_decode_resumes_from_json_or_an_unterminated_sse_checkpoint() {
    const TOKEN: &str = "synthetic.resume+/=opaque";
    for (streaming, store) in [(false, false), (false, true), (true, false), (true, true)] {
        let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
        let observed = calls.clone();
        let upstream = spawn(Router::new().route(
            "/v1/interactions",
            post(move |Json(body): Json<Value>| {
                observed.lock().unwrap().push(body.clone());
                async move {
                    let usage = json!({"total_input_tokens":5,"total_output_tokens":3,
                        "total_cached_tokens":2,"total_thought_tokens":1,"total_tokens":9});
                    match (body["input"].as_str(), body["continuation_token"].is_null()) {
                        (Some("pause"), true) if body["stream"] == true => {
                            let created = json!({"event_type":"interaction.created",
                                "interaction":{"id":"interaction-pause","status":"in_progress"}});
                            let checkpoint = json!({"event_type":"interaction.status_update",
                                "interaction_id":"interaction-pause","status":"in_progress",
                                "continuation_token":TOKEN,"usage":usage});
                            let events = format!(
                                "event: interaction.created\ndata: {created}\n\nevent: interaction.status_update\ndata: {checkpoint}\n\n"
                            );
                            ([("content-type", "text/event-stream")], events).into_response()
                        }
                        (Some("pause"), true) => Json(json!({"id":"interaction-pause",
                            "status":"requires_continuation","continuation_token":TOKEN,
                            "steps":[],"usage":usage})).into_response(),
                        _ => Json(json!({"id":if body["continuation_token"].is_null() {
                                "interaction-other"
                            } else {
                                "interaction-resumed"
                            }, "status":"completed","steps":[],"usage":usage})).into_response(),
                    }
                }
            }),
        ))
        .await;
        let events = Arc::new(Mutex::new(Vec::<UsageEvent>::new()));
        let sink = events.clone();
        let runtime = GatewayRuntime::from_pool(
            vec![RuntimeSource::unrestricted(ProviderSource {
                id: "long-decode".into(),
                name: "Synthetic Interactions".into(),
                base_url: format!("{}/v1/interactions", upstream.base_url),
                api_key: SOURCE_KEY.into(),
                proxy_url: None,
                wire_api: WireApi::GeminiInteractions,
                models: vec!["interaction-model".into(), "other-model".into()],
            })],
            [("owner", LOCAL_KEY), ("other", "other-local-key")]
                .into_iter()
                .map(|(id, secret)| {
                    RuntimeLocalKey::unrestricted(LocalGatewayKey {
                        id: id.into(),
                        secret: secret.into(),
                    })
                })
                .collect(),
            GatewayRuntimeOptions::default(),
            Arc::new(move |event| sink.lock().unwrap().push(event)),
        )
        .unwrap();
        let gateway = spawn(gateway::router(Arc::new(runtime))).await;
        let url = format!("{}/v1/interactions", gateway.base_url);
        let client = reqwest::Client::new();
        let submit = |secret: &str, body: Value| {
            client
                .post(&url)
                .header("x-goog-api-key", secret)
                .json(&body)
                .send()
        };
        let stored = submit(LOCAL_KEY, json!({"model":"other-model","input":"first"}))
            .await
            .unwrap();
        assert_eq!(
            stored.json::<Value>().await.unwrap()["id"],
            "interaction-other"
        );
        let paused = submit(
            LOCAL_KEY,
            json!({"model":"interaction-model","input":"pause","stream":streaming,"store":store}),
        )
        .await
        .unwrap();
        let status = paused.status();
        let text = paused.text().await.unwrap();
        assert_eq!(
            status,
            StatusCode::OK,
            "stream={streaming}, store={store}: {text}"
        );
        assert!(text.contains(TOKEN), "{text}");
        if streaming {
            assert!(
                text.contains("event: error") && text.contains(r#""event_type":"error""#),
                "{text}"
            );
        } else {
            assert!(text.contains("requires_continuation"), "{text}");
        }
        let interrupted = events.lock().unwrap().last().unwrap().clone();
        assert!(!interrupted.success);
        assert_eq!(interrupted.input_tokens, Some(5));
        assert_eq!(interrupted.output_tokens, Some(4));
        assert_eq!(interrupted.cached_input_tokens, Some(2));
        assert_eq!(interrupted.reasoning_tokens, Some(1));
        let mut next =
            json!({"model":"interaction-model","continuation_token":TOKEN,"store":store});
        if store {
            next["previous_interaction_id"] = "interaction-pause".into();
        } else {
            next["input"] = "pause".into();
        }
        for (secret, invalid, expected) in [
            ("other-local-key", next.clone(), StatusCode::CONFLICT),
            (
                LOCAL_KEY,
                json!({"model":"other-model","continuation_token":TOKEN}),
                StatusCode::BAD_REQUEST,
            ),
            (
                LOCAL_KEY,
                json!({"model":"interaction-model","continuation_token":TOKEN,"previous_interaction_id":"interaction-other"}),
                StatusCode::BAD_REQUEST,
            ),
            (
                LOCAL_KEY,
                json!({"model":"interaction-model","continuation_token":TOKEN,"previous_interaction_id":"unobserved-interaction"}),
                StatusCode::CONFLICT,
            ),
        ] {
            let response = submit(secret, invalid).await.unwrap();
            let status = response.status();
            assert_eq!(status, expected, "{}", response.text().await.unwrap());
        }
        if !store {
            let response = submit(
                LOCAL_KEY,
                json!({"model":"interaction-model","continuation_token":TOKEN,"previous_interaction_id":"interaction-pause"}),
            )
            .await
            .unwrap();
            assert_eq!(response.status(), StatusCode::CONFLICT);
        }
        let response = submit(LOCAL_KEY, next.clone()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.json::<Value>().await.unwrap()["id"],
            "interaction-resumed"
        );
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert_eq!(calls[2]["continuation_token"], TOKEN);
        assert_eq!(
            calls[2]["previous_interaction_id"],
            next["previous_interaction_id"]
        );
        assert_eq!(calls[2]["input"], next["input"]);
        assert_eq!(calls[2]["store"], store);
    }
}
