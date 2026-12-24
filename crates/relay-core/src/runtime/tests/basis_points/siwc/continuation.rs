use super::*;
use futures_util::{SinkExt, StreamExt};
use reqwest_websocket::{Message, Upgrade};

#[tokio::test]
async fn siwc_web_search_activation_reconnects_once_and_preserves_continuation() {
    for prewarm in [false, true] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        let mut runtime = runtime(&siwc, &native).await;
        Arc::get_mut(&mut runtime).unwrap().diagnostics_enabled = || false;
        let (base, task) = recovery::gateway(runtime).await;
        let client = retry_admission::bounded_client();
        let mut history = Vec::new();
        let mut previous = Value::Null;
        for (turn, search) in [false, true, true, false, true].into_iter().enumerate() {
            let item = json!({"role":"user","content":format!("Synthetic turn {turn}")});
            history.push(item.clone());
            let tools = if search {
                json!([{"type":"web_search","external_web_access":false}])
            } else {
                json!([])
            };
            let mut request = json!({"model":"gpt-test","tools":tools,"input":history});
            let mut reply = super::json::completed_response();
            reply["id"] = json!(format!("resp_synthetic_search_{turn}"));
            reply["output"][0]["id"] = json!(format!("msg_synthetic_search_{turn}"));
            if prewarm && turn == 0 {
                request["prompt_cache_options"] = json!({"prewarm":true});
                reply["output"] = json!([]);
                reply["usage"] = json!({"input_tokens":4,"output_tokens":0,"total_tokens":4});
            } else if !prewarm && turn != 0 {
                request["previous_response_id"] = previous.clone();
                request["input"] = json!([item]);
            }
            *crate::poison::mutex(&siwc.state.generation_body) = reply.clone();
            let response = client
                .post(format!("{base}/v1/responses"))
                .bearer_auth("local-secret")
                .header("x-codex-session-id", "synthetic-search-transition")
                .json(&request)
                .send()
                .await
                .unwrap();
            let status = response.status();
            let body = response.json::<Value>().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["id"], reply["id"]);
            let frames = crate::poison::mutex(&siwc.state.websocket_bodies);
            assert_eq!(frames.len(), turn + 1);
            assert_eq!(
                siwc.state.websocket_requests.load(Ordering::SeqCst),
                if turn == 0 { 1 } else { 2 },
                "turn={turn}, prewarm={prewarm}"
            );
            let frame = &frames[turn];
            assert_eq!(frame["tools"], tools);
            if turn == 1 {
                assert!(frame.get("previous_response_id").is_none());
                assert_eq!(frame["input"], json!(history));
            } else if turn == 2 {
                assert_eq!(frame["previous_response_id"], previous);
                assert_eq!(frame["input"], json!([item]));
            }
            previous = body["id"].clone();
            history.extend(body["output"].as_array().unwrap().iter().cloned());
        }
        assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
        task.abort();
    }
}

#[tokio::test]
async fn siwc_http_continuation_materializes_the_owned_tool_turn_before_dispatch() {
    for stream in [false, true] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        siwc.state.stream_generations.store(true, Ordering::SeqCst);
        let call = json!({"type":"function_call","id":"fc_synthetic_siwc","name":"lookup",
            "call_id":"call_synthetic_siwc","arguments":"{}","status":"completed"});
        *crate::poison::mutex(&siwc.state.generation_body) = json!({
            "id":"resp_synthetic_siwc_first","status":"completed","model":"gpt-test",
            "output":[call]
        });
        let runtime = runtime(&siwc, &native).await;
        let (base, task) = recovery::gateway(runtime).await;
        let client = retry_admission::bounded_client();
        let tools = json!([{"type":"function","name":"lookup",
            "parameters":{"type":"object","properties":{},"additionalProperties":false}}]);
        let first_input = json!([{"role":"user","content":"Synthetic first turn"}]);
        let first = client
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(&json!({"model":"gpt-test","stream":stream,"input":first_input,"tools":tools}))
            .send()
            .await
            .unwrap();
        let first_status = first.status();
        let first_text = first.text().await.unwrap();
        assert_eq!(first_status, StatusCode::OK, "{first_text}");
        assert!(
            first_text.contains("resp_synthetic_siwc_first"),
            "{first_text}"
        );

        *crate::poison::mutex(&siwc.state.generation_body) = json!({
            "id":"resp_synthetic_siwc_next","status":"completed","model":"gpt-test",
            "output":[{"type":"message","role":"assistant","content":[{
                "type":"output_text","text":"Synthetic continued answer"
            }]}]
        });
        let result = json!({"type":"function_call_output","call_id":"call_synthetic_siwc",
            "output":"Synthetic lookup result"});
        let next = client
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(&json!({"model":"gpt-test","stream":stream,"tools":tools,
                "previous_response_id":"resp_synthetic_siwc_first","input":[result]}))
            .send()
            .await
            .unwrap();
        let status = next.status();
        let text = next.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "stream={stream}: {text}");
        assert!(text.contains("Synthetic continued answer"), "{text}");
        let bodies = crate::poison::mutex(&siwc.state.generation_bodies);
        assert_eq!(bodies.len(), 2);
        assert!(bodies[1].get("previous_response_id").is_none());
        assert_eq!(bodies[1]["input"][1], first_input[0]);
        assert_eq!(bodies[1]["input"][2], call);
        assert_eq!(bodies[1]["input"][3], result);
        assert_eq!(bodies[1]["store"], false);
        assert_eq!(bodies[1]["stream"], true);
        assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
        task.abort();
    }
}

#[tokio::test]
async fn siwc_headerless_websocket_continues_on_the_same_upstream_connection() {
    websocket_tool_continuation(false).await;
}

#[tokio::test]
async fn siwc_websocket_quota_refusal_replays_owned_tool_turn_once() {
    websocket_tool_continuation(true).await;
}

async fn websocket_tool_continuation(refuse: bool) {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    let mut runtime = runtime(&siwc, &native).await;
    if refuse {
        runtime.set_route_recovery_enabled(true);
        let settings = Arc::get_mut(&mut runtime).unwrap();
        settings.preserve_oauth_request_ownership = true;
        settings
            .account_state
            .executors
            .get_mut("synthetic-account-1")
            .unwrap()
            .transport = OAuthClientKind::Siwc.transport();
        native
            .state
            .stream_generations
            .store(true, Ordering::SeqCst);
    }
    let (base, task) = recovery::gateway(runtime).await;
    let mut socket = retry_admission::bounded_client()
        .get(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .upgrade()
        .send()
        .await
        .unwrap()
        .into_websocket()
        .await
        .unwrap();
    let first_input = json!([{"role":"user","content":"Synthetic socket first turn"}]);
    let (tool, call, output_kind) = if refuse {
        (
            json!({"type":"function","name":"lookup","parameters":{"type":"object","properties":{}}}),
            json!({"type":"function_call","id":"fc_synthetic_lookup","name":"lookup",
                "call_id":"call_synthetic_lookup","arguments":"{}","status":"completed"}),
            "function_call_output",
        )
    } else {
        (
            json!({"type":"custom","name":"edit","format":{"type":"text"}}),
            json!({"type":"custom_tool_call","id":"ctc_synthetic_edit","name":"edit",
                "call_id":"call_synthetic_edit","input":"Synthetic patch","status":"completed"}),
            "custom_tool_call_output",
        )
    };
    let result = json!({"type":output_kind,"call_id":call["call_id"],"output":"Synthetic result"});
    for turn in 0..2 {
        *crate::poison::mutex(&siwc.state.generation_body) = if turn == 0 {
            json!({"id":"resp_synthetic_siwc_ws_first","status":"completed","model":"gpt-test",
                "output":[call]})
        } else {
            json!({"id":"resp_synthetic_siwc_ws_next","status":"completed","model":"gpt-test",
            "output":[{"type":"message","role":"assistant","content":[{
                "type":"output_text","text":"Synthetic socket next answer"
            }]}]})
        };
        let mut request = json!({"type":"response.create","model":"gpt-test","input":first_input,
            "tools":[tool]});
        if turn == 1 {
            request["previous_response_id"] = json!("resp_synthetic_siwc_ws_first");
            request["input"] = json!([result]);
            if refuse {
                *crate::poison::mutex(&native.state.generation_body) =
                    super::json::completed_response();
                let failure = json!({"type":"response.failed","response":{"status":"failed",
                    "error":{"type":"invalid_request_error",
                    "code":"subscription_sharing_usage_limit_exceeded","message":"Quota exceeded"}}});
                crate::poison::mutex(&siwc.state.stream_prefixes)
                    .push_back(format!("data: {failure}\n\n").into_bytes());
            }
        }
        socket
            .send(Message::Text(request.to_string()))
            .await
            .unwrap();
        let terminal = tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(message) = socket.next().await {
                if let Message::Text(text) = message.unwrap() {
                    let event: Value = serde_json::from_str(&text).unwrap();
                    if event["type"] == "response.completed"
                        || event["type"] == "error"
                        || event["type"] == "response.failed"
                    {
                        return event;
                    }
                }
            }
            panic!("SIWC socket closed without a terminal response");
        })
        .await
        .unwrap();
        assert_eq!(
            terminal["type"],
            "response.completed",
            "turn={turn}: {terminal}; SIWC requests={}; native requests={}",
            siwc.state.generation_requests.load(Ordering::SeqCst),
            native.state.generation_requests.load(Ordering::SeqCst)
        );
    }
    assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);
    let wire = crate::poison::mutex(&siwc.state.websocket_bodies);
    assert_eq!(wire.len(), 2);
    assert_eq!(
        wire[1]["previous_response_id"],
        "resp_synthetic_siwc_ws_first"
    );
    assert_eq!(wire[1]["input"], json!([result]));
    assert!(
        wire.iter()
            .all(|body| body.get("prompt_cache_key").is_none())
    );
    let bodies = crate::poison::mutex(&siwc.state.generation_bodies);
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[1]["input"][1], first_input[0]);
    assert_eq!(bodies[1]["input"][2], call);
    assert_eq!(bodies[1]["input"][3], result);
    let fallback = crate::poison::mutex(&native.state.generation_bodies);
    assert_eq!(fallback.len(), usize::from(refuse));
    if refuse {
        assert!(fallback[0].get("previous_response_id").is_none());
        assert_eq!(fallback[0]["input"], bodies[1]["input"]);
    }
    task.abort();
}

#[tokio::test]
async fn siwc_websocket_keeps_standalone_context_across_tool_turns() {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    let input = json!({"role":"user","content":"Synthetic first turn"});
    let context = json!({"type":"function_call_output","id":"fco_synthetic_context",
        "name":"snapshot","namespace":"workspace","output":"Synthetic external context",
        "internal_chat_message_metadata_passthrough":{"turn_id":"synthetic"}});
    let opaque = json!({"type":"reasoning","id":"rs_synthetic","summary":[],
        "encrypted_content":"synthetic-cipher"});
    let call = json!({"type":"function_call","id":"fc_synthetic","call_id":"call_synthetic",
        "name":"lookup","arguments":"{}","status":"completed"});
    let result = json!({"type":"function_call_output","call_id":"call_synthetic",
        "output":"Synthetic result"});
    let replies = [
        json!({"id":"resp_context","status":"completed","model":"gpt-test","output":[opaque, call]}),
        json!({"id":"resp_continued","status":"completed","model":"gpt-test",
            "output":[{"type":"message","role":"assistant",
                "content":[{"type":"output_text","text":"Synthetic answer"}]}]}),
    ];
    let (base, task) = recovery::gateway(runtime(&siwc, &native).await).await;
    let mut socket = retry_admission::bounded_client()
        .get(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .header("x-codex-session-id", "synthetic-context-session")
        .upgrade()
        .send()
        .await
        .unwrap()
        .into_websocket()
        .await
        .unwrap();
    let mut request = json!({"type":"response.create","model":"gpt-test","input":[input, context],
        "tools":[{"type":"function","name":"lookup","parameters":{"type":"object"}}]});
    for (turn, reply) in replies.iter().enumerate() {
        *crate::poison::mutex(&siwc.state.generation_body) = reply.clone();
        if turn == 1 {
            request["previous_response_id"] = replies[0]["id"].clone();
            request["input"] = json!([result]);
        }
        socket
            .send(Message::Text(request.to_string()))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while let Some(message) = socket.next().await {
                if let Message::Text(text) = message.unwrap() {
                    let event: Value = serde_json::from_str(&text).unwrap();
                    assert_ne!(event["type"], "error", "{event}");
                    if event["type"] == "response.completed" {
                        assert_eq!(event["response"]["id"], reply["id"]);
                        return;
                    }
                }
            }
            panic!("missing synthetic completion");
        })
        .await
        .unwrap();
    }
    let sent = crate::poison::mutex(&siwc.state.generation_bodies);
    assert_eq!(sent.len(), 2);
    assert_eq!(
        &sent[1]["input"].as_array().unwrap()[1..],
        &[input, context, opaque, call, result.clone()],
    );
    let wire = crate::poison::mutex(&siwc.state.websocket_bodies);
    assert_eq!(wire.len(), 2);
    assert_eq!(wire[1]["previous_response_id"], "resp_context");
    assert_eq!(wire[1]["input"], json!([result]));
    assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);
    assert_eq!(
        siwc.state.http_generation_requests.load(Ordering::SeqCst),
        0
    );
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
    task.abort();
}

#[tokio::test]
async fn siwc_named_websocket_lanes_keep_separate_predecessors() {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    let runtime = runtime(&siwc, &native).await;
    runtime.set_codex_websockets_enabled(false);
    let (base, task) = recovery::gateway(runtime).await;
    let mut socket = retry_admission::bounded_client()
        .get(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .header("x-codex-session-id", "synthetic-shared-header")
        .upgrade()
        .send()
        .await
        .unwrap()
        .into_websocket()
        .await
        .unwrap();
    let input = json!({"role":"user","content":"Synthetic first turn"});
    let answer = json!({"type":"message","id":"msg_synthetic","role":"assistant",
        "content":[{"type":"output_text","text":"Synthetic answer"}]});
    let appended = json!({"role":"user","content":"Synthetic next turn"});
    for turn in 0..2 {
        for lane in ["left", "right"] {
            let id = format!("synthetic-{lane}-{turn}");
            *crate::poison::mutex(&siwc.state.generation_body) = json!({
                "id":id, "status":"completed","model":"gpt-test","output":[answer]
            });
            let mut request = json!({"type":"response.create","stream_id":lane,
                "model":"gpt-test","input":[input]});
            if turn == 1 {
                request["input"] = json!([input, answer, appended]);
            }
            socket
                .send(Message::Text(request.to_string()))
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(3), async {
                while let Some(message) = socket.next().await {
                    if let Message::Text(text) = message.unwrap() {
                        let event: Value = serde_json::from_str(&text).unwrap();
                        assert_ne!(event["type"], "error", "{event}");
                        if event["type"] == "response.completed" {
                            assert_eq!(event["stream_id"], lane);
                            assert_eq!(event["response"]["id"], id);
                            return;
                        }
                    }
                }
                panic!("missing synthetic completion");
            })
            .await
            .unwrap();
        }
    }
    assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 2);
    let wire = crate::poison::mutex(&siwc.state.websocket_bodies);
    assert_eq!(wire.len(), 4);
    assert!(wire.iter().all(|body| body.get("stream_id").is_none()));
    assert!(
        wire[..2]
            .iter()
            .all(|body| body.get("previous_response_id").is_none())
    );
    assert_eq!(wire[2]["previous_response_id"], "synthetic-left-0");
    assert_eq!(wire[3]["previous_response_id"], "synthetic-right-0");
    assert!(
        wire[2..]
            .iter()
            .all(|body| body["input"] == json!([appended]))
    );
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
    task.abort();
}

#[tokio::test]
async fn siwc_continuation_cannot_bypass_missing_foreign_or_wrong_model_replay() {
    for (stored_key, stored_model, expected) in [
        (None, "gpt-test", "adapter_continuation_missing"),
        (
            Some("other-key"),
            "gpt-test",
            "adapter_continuation_missing",
        ),
        (
            Some("key-1"),
            "other-model",
            "adapter_continuation_mismatch",
        ),
    ] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        let runtime = runtime(&siwc, &native).await;
        let now = crate::unix_time_ms();
        let route = runtime
            .executor_route(
                "synthetic-account-0",
                "gpt-test",
                &Default::default(),
                &[crate::WireApi::Responses],
                false,
            )
            .unwrap();
        runtime.bind_response_route_affinity(Some("resp_synthetic_saved"), &route, now);
        if let Some(key) = stored_key {
            runtime.capture_native_responses_replay(
                key,
                "synthetic-account-0",
                &json!({"input":[{"role":"user","content":"Synthetic original context"}]}),
                stored_model,
                &json!({"id":"resp_synthetic_saved","status":"completed",
                    "output":[]}),
                now,
            );
        }
        let (base, task) = recovery::gateway(runtime).await;
        let response = retry_admission::bounded_client()
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(&json!({"model":"gpt-test","input":"Synthetic next turn",
                "previous_response_id":"resp_synthetic_saved"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = response.json::<Value>().await.unwrap();
        assert_eq!(body["error"]["code"], expected, "{body}");
        assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 0);
        assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
        task.abort();
    }
}
