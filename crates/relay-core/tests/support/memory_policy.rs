use super::*;
use zenith_relay_core::UsageTransport;

fn background_runtime(
    upstream: &TestServer,
    events: Arc<Mutex<Vec<UsageEvent>>>,
) -> Arc<GatewayRuntime> {
    Arc::new(
        GatewayRuntime::from_pool(
            vec![source(
                "memory-source",
                upstream,
                "synthetic-upstream-key",
                10,
            )],
            vec![zenith_relay_core::RuntimeLocalKey::unrestricted(
                LocalGatewayKey {
                    id: "memory-key".into(),
                    secret: LOCAL_KEY.into(),
                },
            )],
            reference_metadata_options(),
            Arc::new(move |event| events.lock().unwrap().push(event)),
        )
        .unwrap(),
    )
}

fn memory_metadata(extraction: bool) -> Value {
    json!({
        "request_kind": if extraction { "memory" } else { "turn" },
        "thread_source": "memory_consolidation",
        "turn_trigger": "memory_consolidation"
    })
}

#[tokio::test]
async fn memory_policy_http_blocks_before_dispatch_and_preserves_chat_and_other_stage() {
    let response = json!({
        "id":"synthetic-memory", "object":"response", "status":"completed", "model":MODEL,
        "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}],
        "usage":{"input_tokens":4,"output_tokens":1,"total_tokens":5}
    });
    let (upstream, state) = spawn_upstream(vec![Reply::Json(StatusCode::OK, response); 4]).await;
    let events = Arc::new(Mutex::new(Vec::new()));
    let runtime = background_runtime(&upstream, events.clone());
    runtime.set_codex_background_tasks_enabled(false);
    let gateway = spawn(gateway::router(runtime.clone())).await;
    let client = reqwest::Client::new();
    for extraction in [true, false] {
        runtime.set_codex_memory_extraction_enabled(!extraction);
        runtime.set_codex_memory_consolidation_enabled(extraction);
        let stage = if extraction {
            "extraction"
        } else {
            "consolidation"
        };
        for stream in [false, true] {
            let rejected = client
                .post(format!("{}/v1/responses", gateway.base_url))
                .bearer_auth(LOCAL_KEY)
                .header("originator", "chatgpt desktop")
                .header(
                    "x-codex-turn-metadata",
                    memory_metadata(extraction).to_string(),
                )
                .json(&json!({"model":MODEL,"input":"synthetic memory task","stream":stream}))
                .send()
                .await
                .unwrap();
            assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
            let body: Value = rejected.json().await.unwrap();
            assert_eq!(
                body["error"]["code"],
                format!("codex_background_blocked_memory_{stage}")
            );
            assert!(body.get("output").is_none());
        }
        let allowed = client.post(format!("{}/v1/responses", gateway.base_url))
            .bearer_auth(LOCAL_KEY)
            .json(&json!({"model":MODEL,"input":"synthetic other stage","client_metadata":memory_metadata(!extraction)}))
            .send().await.unwrap();
        assert_eq!(allowed.status(), StatusCode::OK);
    }
    runtime.set_codex_memory_extraction_enabled(false);
    runtime.set_codex_memory_consolidation_enabled(false);
    for kind in ["turn", "compaction"] {
        let allowed = client.post(format!("{}/v1/responses", gateway.base_url))
            .bearer_auth(LOCAL_KEY)
            .header("originator", "chatgpt desktop")
            .json(&json!({"model":MODEL,"input":"discuss memory consolidation","client_metadata":{"request_kind":kind,"thread_source":"user"}}))
            .send().await.unwrap();
        assert_eq!(allowed.status(), StatusCode::OK);
    }
    assert_eq!(state.requests.lock().unwrap().len(), 4);
    let events = events.lock().unwrap();
    let blocked = events
        .iter()
        .filter(|event| event.http_status == 403)
        .collect::<Vec<_>>();
    assert_eq!(blocked.len(), 4);
    for event in blocked {
        assert!(!event.success);
        assert_eq!(event.total_tokens, Some(0));
        assert!(event.account_id.is_none());
        assert_eq!(
            event.error_origin(),
            Some(zenith_relay_core::ErrorOrigin::Relay)
        );
    }
    assert!(
        events
            .iter()
            .any(|event| event.error_category.as_deref() == Some("codex_memory_extraction"))
    );
    assert!(
        events
            .iter()
            .any(|event| event.error_category.as_deref() == Some("codex_memory_consolidation"))
    );
}

#[tokio::test]
async fn memory_policy_websocket_rejects_both_stages_without_upstream_or_fake_success() {
    let (upstream, state) = spawn_upstream(Vec::new()).await;
    let events = Arc::new(Mutex::new(Vec::new()));
    let runtime = background_runtime(&upstream, events.clone());
    runtime.set_codex_memory_extraction_enabled(false);
    runtime.set_codex_memory_consolidation_enabled(false);
    let gateway = spawn(gateway::router(runtime)).await;
    for extraction in [true, false] {
        let upgraded = reqwest::Client::new()
            .get(format!("{}/v1/responses", gateway.base_url))
            .bearer_auth(LOCAL_KEY)
            .upgrade()
            .send()
            .await
            .unwrap();
        let mut socket = upgraded.into_websocket().await.unwrap();
        socket.send(ClientWsMessage::Text(json!({
            "type":"response.create", "stream_id":"synthetic-stream",
            "model": if extraction { MODEL } else { "synthetic-unknown-model" },
            "input":"synthetic memory", "client_metadata":{"x-codex-turn-metadata":memory_metadata(extraction).to_string()}
        }).to_string())).await.unwrap();
        let error = receive_websocket_json(&mut socket).await;
        assert_eq!(error["type"], "error");
        assert_eq!(error["status"], 403);
        assert_eq!(error["stream_id"], "synthetic-stream");
        let stage = if extraction {
            "extraction"
        } else {
            "consolidation"
        };
        assert_eq!(
            error["error"]["code"],
            format!("codex_background_blocked_memory_{stage}")
        );
        assert_eq!(error["error"]["zenith_relay"]["origin"], "relay");
    }
    assert!(state.requests.lock().unwrap().is_empty());
    assert_eq!(events.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn disabled_title_and_activity_tasks_keep_the_same_local_response_across_transports() {
    let upstream_hits = Arc::new(AtomicUsize::new(0));
    let upstream = spawn(
        Router::new()
            .fallback(|State(hits): State<Arc<AtomicUsize>>| async move {
                hits.fetch_add(1, Ordering::Relaxed);
                StatusCode::BAD_GATEWAY
            })
            .with_state(upstream_hits.clone()),
    )
    .await;
    let events = Arc::new(Mutex::new(Vec::new()));
    let runtime = background_runtime(&upstream, events.clone());
    runtime.set_codex_background_tasks_enabled(false);
    let gateway = spawn(gateway::router(runtime)).await;
    let endpoint = format!("{}/v1/responses", gateway.base_url);
    let client = reqwest::Client::new();

    for (index, kind) in ["task_title", "activity_summary"].into_iter().enumerate() {
        let metadata = json!({"request_type": kind});
        let post = |stream| {
            client.post(endpoint.as_str()).bearer_auth(LOCAL_KEY).json(&json!({
                "model": MODEL, "input": "synthetic task", "stream": stream, "client_metadata": metadata
            }))
        };
        let plain = post(false).send().await.unwrap();
        assert_eq!(plain.status(), StatusCode::OK);
        assert_eq!(plain.headers()[CONTENT_TYPE], "application/json");
        let plain: Value = plain.json().await.unwrap();

        let stream = post(true).send().await.unwrap();
        assert_eq!(stream.status(), StatusCode::OK);
        assert_eq!(stream.headers()[CONTENT_TYPE], "text/event-stream");
        let stream = stream.text().await.unwrap();
        let event = stream
            .strip_prefix("event: response.completed\ndata: ")
            .and_then(|data| data.strip_suffix("\n\n"))
            .unwrap();
        let sse: Value = serde_json::from_str(event).unwrap();
        assert_eq!(sse["type"], "response.completed");
        assert!(sse.get("stream_id").is_none());

        let upgraded = client
            .get(endpoint.as_str())
            .bearer_auth(LOCAL_KEY)
            .upgrade()
            .send()
            .await
            .unwrap();
        let mut socket = upgraded.into_websocket().await.unwrap();
        let request = json!({
            "type":"response.create", "stream_id":"synthetic-stream", "model":MODEL,
            "input":"synthetic task", "client_metadata": metadata,
        });
        socket
            .send(ClientWsMessage::Text(request.to_string()))
            .await
            .unwrap();
        let websocket = receive_websocket_json(&mut socket).await;
        assert_eq!(websocket["type"], "response.completed");
        assert_eq!(websocket["stream_id"], "synthetic-stream");

        let events = events.lock().unwrap();
        let recorded = &events[index * 3..];
        assert_eq!(recorded.len(), 3);
        let responses = [
            (&plain, UsageTransport::Http),
            (&sse["response"], UsageTransport::Http),
            (&websocket["response"], UsageTransport::Websocket),
        ];
        for ((body, transport), event) in responses.into_iter().zip(recorded) {
            assert_eq!(
                *body,
                json!({
                    "id": format!("resp_relay_blocked_{}", event.request_id),
                    "object": "response",
                    "status": "completed",
                    "output": [],
                    "usage": {"input_tokens": 0, "output_tokens": 0, "total_tokens": 0},
                    "metadata": {"zenith_relay": {"blocked": true, "request_type": kind}}
                })
            );
            assert_eq!(event.transport, transport);
            assert_eq!(event.wire_api, WireApi::Responses);
            assert!(event.success);
            assert_eq!(event.http_status, 200);
            assert_eq!(event.total_tokens, Some(0));
            assert!(event.account_id.is_none());
            assert_eq!(
                event.error_category.as_deref(),
                Some(format!("codex_background_blocked_{kind}").as_str())
            );
        }
    }
    assert_eq!(upstream_hits.load(Ordering::Relaxed), 0);
}
