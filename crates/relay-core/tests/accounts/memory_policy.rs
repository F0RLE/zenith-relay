use super::*;
use zenith_relay_core::CodexMemoryStage::{self, Consolidation, Extraction};
use zenith_relay_core::UsageTransport;

const MEMORY_STAGES: [(CodexMemoryStage, &str); 2] =
    [(Extraction, "extraction"), (Consolidation, "consolidation")];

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

fn memory_metadata(stage: CodexMemoryStage) -> Value {
    json!({
        "request_kind": match stage {
            Extraction => "memory",
            Consolidation => "turn",
        },
        "thread_source": "memory_consolidation",
        "turn_trigger": "memory_consolidation"
    })
}

async fn connect_responses_socket(
    client: &reqwest::Client,
    endpoint: &str,
) -> reqwest_websocket::WebSocket {
    client
        .get(endpoint)
        .bearer_auth(LOCAL_KEY)
        .upgrade()
        .send()
        .await
        .unwrap()
        .into_websocket()
        .await
        .unwrap()
}

fn assert_blocked_completion(
    response: &Value,
    event: &UsageEvent,
    kind: &str,
    transport: UsageTransport,
) {
    assert_eq!(
        *response,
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
    assert!(event.candidate_id.is_none());
    assert_eq!(
        event.error_category.as_deref(),
        Some(format!("codex_background_blocked_{kind}").as_str())
    );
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
    for (stage, stage_name) in MEMORY_STAGES {
        let other_stage = match stage {
            Extraction => Consolidation,
            Consolidation => Extraction,
        };
        runtime.set_codex_memory_enabled(stage, false);
        runtime.set_codex_memory_enabled(other_stage, true);
        for stream in [false, true] {
            let rejected = client
                .post(format!("{}/v1/responses", gateway.base_url))
                .bearer_auth(LOCAL_KEY)
                .header("originator", "chatgpt desktop")
                .header("x-codex-turn-metadata", memory_metadata(stage).to_string())
                .json(&json!({"model":MODEL,"input":"synthetic memory task","stream":stream}))
                .send()
                .await
                .unwrap();
            assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
            let body: Value = rejected.json().await.unwrap();
            assert_eq!(
                body["error"]["code"],
                format!("codex_background_blocked_memory_{stage_name}")
            );
            assert!(body.get("output").is_none());
        }
        let allowed = client.post(format!("{}/v1/responses", gateway.base_url))
            .bearer_auth(LOCAL_KEY)
            .json(&json!({"model":MODEL,"input":"synthetic other stage","client_metadata":memory_metadata(other_stage)}))
            .send().await.unwrap();
        assert_eq!(allowed.status(), StatusCode::OK);
    }
    for (stage, _) in MEMORY_STAGES {
        runtime.set_codex_memory_enabled(stage, false);
    }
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
    for (stage, _) in MEMORY_STAGES {
        runtime.set_codex_memory_enabled(stage, false);
    }
    let gateway = spawn(gateway::router(runtime)).await;
    let client = reqwest::Client::new();
    let endpoint = format!("{}/v1/responses", gateway.base_url);
    for (stage, stage_name) in MEMORY_STAGES {
        let mut socket = connect_responses_socket(&client, &endpoint).await;
        socket.send(ClientWsMessage::Text(json!({
            "type":"response.create", "stream_id":"synthetic-stream",
            "model": if stage == Extraction { MODEL } else { "synthetic-unknown-model" },
            "input":"synthetic memory", "client_metadata":{"x-codex-turn-metadata":memory_metadata(stage).to_string()}
        }).to_string())).await.unwrap();
        let error = receive_websocket_json(&mut socket).await;
        assert_eq!(error["type"], "error");
        assert_eq!(error["status"], 403);
        assert_eq!(error["stream_id"], "synthetic-stream");
        assert_eq!(
            error["error"]["code"],
            format!("codex_background_blocked_memory_{stage_name}")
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

        let mut socket = connect_responses_socket(&client, &endpoint).await;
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
            assert_blocked_completion(body, event, kind, transport);
        }
    }
    assert_eq!(upstream_hits.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn disabled_background_tasks_preserve_live_websocket_continuation() {
    let (upstream, state) = spawn_replayable_websocket_upstream().await;
    let events = Arc::new(Mutex::new(Vec::new()));
    let runtime = background_runtime(&upstream, events.clone());
    let gateway = spawn(gateway::router(runtime.clone())).await;
    let endpoint = format!("{}/v1/responses", gateway.base_url);
    let mut socket = connect_responses_socket(&reqwest::Client::new(), &endpoint).await;

    let create =
        |input| json!({"type":"response.create", "stream_id":"chat", "model":MODEL, "input":input});
    socket
        .send(ClientWsMessage::Text(create("first turn").to_string()))
        .await
        .unwrap();
    let first = receive_websocket_completion(&mut socket).await;
    let first_id = first["response"]["id"].as_str().unwrap();
    assert_eq!(first_id, "replayable-ws-response");
    runtime.set_codex_background_tasks_enabled(false);

    for kind in ["task_title", "activity_summary"] {
        let mut blocked = create("synthetic background task");
        blocked["client_metadata"] = json!({"request_type": kind});
        socket
            .send(ClientWsMessage::Text(blocked.to_string()))
            .await
            .unwrap();
        let completed = receive_websocket_json(&mut socket).await;
        assert_eq!(completed["type"], "response.completed");
        assert_eq!(completed["stream_id"], "chat");
        assert_eq!(state.requests.lock().unwrap().len(), 1);
        let events = events.lock().unwrap();
        let code = format!("codex_background_blocked_{kind}");
        let mut blocked = events
            .iter()
            .filter(|event| event.error_category.as_deref() == Some(code.as_str()));
        assert_blocked_completion(
            &completed["response"],
            blocked.next().unwrap(),
            kind,
            UsageTransport::Websocket,
        );
        assert!(blocked.next().is_none());
    }

    let mut follow_up = create("second turn");
    follow_up["previous_response_id"] = json!(first_id);
    socket
        .send(ClientWsMessage::Text(follow_up.to_string()))
        .await
        .unwrap();
    let second = receive_websocket_completion(&mut socket).await;
    assert_eq!(second["response"]["id"], fixture_response_id(first_id, 1));
    let requests = state.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1]["previous_response_id"], first_id);
    assert_eq!(state.headers.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn disabled_background_task_on_http_fallback_retains_websocket_usage() {
    let (upstream, state) = spawn_upstream(vec![successful_sse_reply(); 2]).await;
    let events = Arc::new(Mutex::new(Vec::new()));
    let runtime = background_runtime(&upstream, events.clone());
    runtime.set_codex_background_tasks_enabled(false);
    let gateway = spawn(gateway::router(runtime)).await;
    let endpoint = format!("{}/v1/responses", gateway.base_url);
    let mut socket = connect_responses_socket(&reqwest::Client::new(), &endpoint).await;

    let chat = json!({
        "type":"response.create", "stream_id":"chat", "model":MODEL, "input":"synthetic turn"
    });
    socket
        .send(ClientWsMessage::Text(chat.to_string()))
        .await
        .unwrap();
    receive_websocket_completion(&mut socket).await;

    let kind = "activity_summary";
    let mut blocked = chat.clone();
    blocked["client_metadata"] = json!({"request_type": kind});
    socket
        .send(ClientWsMessage::Text(blocked.to_string()))
        .await
        .unwrap();
    let completed = receive_websocket_json(&mut socket).await;
    assert_eq!(completed["type"], "response.completed");
    assert_eq!(completed["stream_id"], "chat");
    {
        let events = events.lock().unwrap();
        let blocked = events
            .iter()
            .filter(|event| event.source_id == "relay")
            .collect::<Vec<_>>();
        assert_eq!(blocked.len(), 1);
        assert_blocked_completion(
            &completed["response"],
            blocked[0],
            kind,
            UsageTransport::Websocket,
        );
    }
    assert_eq!(state.requests.lock().unwrap().len(), 1);

    socket
        .send(ClientWsMessage::Text(chat.to_string()))
        .await
        .unwrap();
    receive_websocket_completion(&mut socket).await;
    assert_eq!(state.requests.lock().unwrap().len(), 2);
}
