use super::*;

#[tokio::test]
async fn messages_overload_after_output_keeps_partial_tokens_and_never_replays() {
    let frames = [
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"type\":\"message\",\"id\":\"synthetic\",\"model\":\"gpt-p2\",\"role\":\"assistant\",\"content\":[],\"usage\":{\"input_tokens\":5,\"cache_read_input_tokens\":10,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"partial answer\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":null,\"stop_sequence\":null},\"usage\":{\"output_tokens\":7}}\n\n",
        "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Synthetic overload\"}}\n\n",
    ];
    for coalesced in [false, true] {
        let upstream = spawn(Router::new().route(
            "/v1/messages",
            post(move || async move {
                let body = if coalesced {
                    Body::from(frames.concat())
                } else {
                    Body::from_stream(stream::unfold(0, move |index| async move {
                        let frame = frames.get(index)?;
                        tokio::time::sleep(Duration::from_millis(10)).await;
                        Some((
                            Ok::<_, io::Error>(Bytes::from_static(frame.as_bytes())),
                            index + 1,
                        ))
                    }))
                };
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(body)
                    .unwrap()
            }),
        ))
        .await;
        let (reserve, reserve_state) = spawn_upstream(
            "second-key",
            vec![response_reply("must-not-repeat", "no-store")],
        )
        .await;
        let (gateway, events) = spawn_gateway(
            vec![
                source_with_protocol(
                    "first",
                    &upstream,
                    "first-key",
                    &[MODEL],
                    10,
                    WireApi::Messages,
                ),
                source("second", &reserve, "second-key", &[MODEL], 0),
            ],
            vec![local_key("key", LOCAL_KEY, None)],
            3,
        )
        .await;

        let response = request(&gateway, true).await;
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body.matches("partial answer").count(), 1, "{body}");
        assert!(body.contains("event: response.failed\n"), "{body}");
        assert!(!body.contains("response.completed"), "{body}");
        assert!(reserve_state.requests.lock().unwrap().is_empty());
        let events = events.lock().unwrap();
        let attempts = usage_observations::physical_attempts(&events);
        assert_eq!(attempts.len(), 1);
        let event = &attempts[0];
        assert!(!event.success);
        assert_eq!(event.input_tokens, Some(15));
        assert_eq!(event.cached_input_tokens, Some(10));
        assert_eq!(event.output_tokens, Some(7));
        assert_eq!(event.error_category.as_deref(), Some("upstream_overloaded"));
        let error = event.upstream_error.as_ref().unwrap();
        assert_eq!(error.http_status, Some(200));
        assert_eq!(error.error_type.as_deref(), Some("overloaded_error"));
    }
}

#[tokio::test]
async fn automatic_adapter_candidate_shares_the_execution_budget() {
    let (chat_server, chat_state) =
        spawn_upstream("chat-key", vec![overload_reply("retry-budget", None)]).await;
    let (responses_server, responses_state) = spawn_upstream(
        "responses-key",
        vec![response_reply("responses-wins", "winner")],
    )
    .await;
    let chat = source_with_protocol(
        "chat",
        &chat_server,
        "chat-key",
        &[MODEL],
        10,
        WireApi::ChatCompletions,
    );
    let (gateway, events) = spawn_gateway(
        vec![
            chat,
            source("responses", &responses_server, "responses-key", &[MODEL], 0),
        ],
        vec![local_key("key", LOCAL_KEY, None)],
        1,
    )
    .await;

    let response = reqwest::Client::new()
        .post(format!("{}/v1/responses", gateway.base_url))
        .bearer_auth(LOCAL_KEY)
        .json(&json!({
            "model": MODEL,
            "input": "hello"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let chat_requests = chat_state.requests.lock().unwrap();
    assert_eq!(chat_requests.len(), 1);
    assert_eq!(chat_requests[0].path, "/v1/chat/completions");
    drop(chat_requests);
    assert!(responses_state.requests.lock().unwrap().is_empty());
    let events = events.lock().unwrap();
    let events = usage_observations::physical_attempts(&events);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].attempt, 1);
    assert_eq!(events[0].source_id, "chat");
    assert!(!events[0].success);
}

#[tokio::test]
async fn truncated_prelude_transport_failure_does_not_replay_unknown_work() {
    let (source_a, state_a) = spawn_upstream(
        "a-key",
        vec![Reply::Stream {
            chunks: vec![
                StreamChunk::Data("data: {\"type\":\"response.created\""),
                StreamChunk::Error,
            ],
            cache_control: "loser",
        }],
    )
    .await;
    let (source_b, state_b) = spawn_upstream(
        "b-key",
        vec![Reply::Stream {
            chunks: vec![
                StreamChunk::Data("data: {\"type\":\"response."),
                StreamChunk::Data("created\"}\n\n"),
                StreamChunk::Data("data: [DONE]\n\n"),
            ],
            cache_control: "winner",
        }],
    )
    .await;
    let (gateway, events) = spawn_gateway(
        vec![
            source("a", &source_a, "a-key", &[MODEL], 10),
            source("b", &source_b, "b-key", &[MODEL], 0),
        ],
        vec![local_key("key", LOCAL_KEY, None)],
        3,
    )
    .await;

    let response = request(&gateway, true).await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let body = response.text().await.unwrap();
    assert!(!body.contains("response.created"));
    assert!(!body.contains("response.failed"));
    assert!(!body.contains("[DONE]"));
    assert_eq!(state_a.requests.lock().unwrap().len(), 1);
    assert!(state_b.requests.lock().unwrap().is_empty());
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert!(!events[0].success);
    assert_eq!(
        events[0].error_category.as_deref(),
        Some("upstream_transport")
    );
}

#[tokio::test]
async fn streaming_relayed_subscription_limit_does_not_pause_the_api_key_globally() {
    let (source_a, _) = spawn_upstream(
        "a-key",
        vec![Reply::Stream {
            chunks: vec![StreamChunk::Data(
                "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"type\":\"usage_limit_reached\",\"resets_in_seconds\":120}}}\n\n",
            )],
            cache_control: "limited",
        }],
    )
    .await;
    let (source_b, _) = spawn_upstream(
        "b-key",
        vec![Reply::Stream {
            chunks: vec![
                StreamChunk::Data("data: {\"type\":\"response.created\"}\n\n"),
                StreamChunk::Data("data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_winner\",\"status\":\"completed\",\"output\":[]}}\n\n"),
            ],
            cache_control: "winner",
        }],
    )
    .await;
    let (gateway, events) = spawn_gateway(
        vec![
            source("a", &source_a, "a-key", &[MODEL], 10),
            source("b", &source_b, "b-key", &[MODEL], 0),
        ],
        vec![local_key("key", LOCAL_KEY, None)],
        3,
    )
    .await;

    let response = request(&gateway, true).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CACHE_CONTROL], "winner");
    let _ = response.text().await.unwrap();

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let events = events.lock().unwrap();
    assert_eq!(
        events[0].error_category.as_deref(),
        Some("upstream_quota_exhausted")
    );
    assert_eq!(events[0].cooldown_scope.as_deref(), Some(MODEL));
    assert!(
        events[0]
            .retry_at_ms
            .is_some_and(|retry_at| retry_at < now_ms + 10_000)
    );
    assert!(events[1].success);
}

#[tokio::test]
async fn streaming_connect_refusal_before_send_allows_one_fallback() {
    // Reserve without listening: no HTTP request could reach the first origin.
    let closed = tokio::net::TcpSocket::new_v4().unwrap();
    closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let (second, observed) = spawn_upstream(
        "b-key",
        vec![Reply::Stream {
            chunks: vec![StreamChunk::Data(
                "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_winner\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":4,\"output_tokens\":1,\"total_tokens\":5}}}\n\n",
            )],
            cache_control: "winner",
        }],
    )
    .await;
    let mut first = source("a", &second, "a-key", &[MODEL], 10);
    first.source.base_url = format!("http://{}/v1", closed.local_addr().unwrap());
    let (gateway, events) = spawn_gateway(
        vec![first, source("b", &second, "b-key", &[MODEL], 0)],
        vec![local_key("key", LOCAL_KEY, None)],
        2,
    )
    .await;
    let reply = request(&gateway, true).await;
    assert_eq!(reply.status(), StatusCode::OK);
    let text = reply.text().await.unwrap();
    assert_eq!(text.matches("response.completed").count(), 1);
    assert_eq!(observed.requests.lock().unwrap().len(), 1);
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert!(!events[0].success && events[0].total_tokens.is_none());
    assert!(events[1].success);
    assert_eq!(events[1].total_tokens, Some(5));
}

#[tokio::test]
async fn streaming_plan_entitlement_failure_falls_back_without_blocking_the_account() {
    let (source_a, _) = spawn_upstream(
        "a-key",
        vec![Reply::Stream {
            chunks: vec![StreamChunk::Data(
                "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"usage_not_included\"}}}\n\n",
            )],
            cache_control: "limited",
        }],
    )
    .await;
    let (source_b, _) = spawn_upstream(
        "b-key",
        vec![Reply::Stream {
            chunks: vec![StreamChunk::Data("data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_winner\",\"status\":\"completed\",\"output\":[]}}\n\n")],
            cache_control: "winner",
        }],
    )
    .await;
    let (gateway, events) = spawn_gateway(
        vec![
            source("a", &source_a, "a-key", &[MODEL], 10),
            source("b", &source_b, "b-key", &[MODEL], 0),
        ],
        vec![local_key("key", LOCAL_KEY, None)],
        3,
    )
    .await;

    let response = request(&gateway, true).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CACHE_CONTROL], "winner");
    let _ = response.text().await.unwrap();

    let events = events.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].http_status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(
        events[0].error_category.as_deref(),
        Some("upstream_usage_not_included")
    );
    assert_eq!(events[0].cooldown_scope.as_deref(), Some("*"));
    assert!(events[1].success);
}

#[tokio::test]
async fn streaming_generic_gateway_rejection_does_not_try_fallback() {
    let (source_a, state_a) = spawn_upstream(
        "a-key",
        vec![Reply::Stream {
            chunks: vec![StreamChunk::Data(
                "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"bad_request\",\"message\":\"Zenith AI request is invalid. Check the model, messages, tools, and parameters.\"}}}\n\n",
            )],
            cache_control: "rejected",
        }],
    )
    .await;
    let (source_b, state_b) = spawn_upstream(
        "b-key",
        vec![Reply::Stream {
            chunks: vec![StreamChunk::Data("data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_fallback\",\"status\":\"completed\",\"output\":[]}}\n\n")],
            cache_control: "fallback",
        }],
    )
    .await;
    let (gateway, events) = spawn_gateway(
        vec![
            source("a", &source_a, "a-key", &[MODEL], 10),
            source("b", &source_b, "b-key", &[MODEL], 0),
        ],
        vec![local_key("key", LOCAL_KEY, None)],
        3,
    )
    .await;

    let response = request(&gateway, true).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = response.text().await.unwrap();
    assert!(body.contains("Zenith AI request is invalid"), "body={body}");
    assert!(!body.contains("resp_fallback"), "body={body}");
    assert_eq!(state_a.requests.lock().unwrap().len(), 1);
    assert!(state_b.requests.lock().unwrap().is_empty());

    let events = events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].error_category.as_deref(),
        Some("upstream_invalid_request")
    );
    assert!(events[0].cooldown_scope.is_none());
}

#[tokio::test]
async fn bridged_messages_prelude_returns_one_safe_terminal_error() {
    let (upstream, state) = spawn_upstream(
        "messages-key",
        vec![Reply::Stream {
            chunks: vec![
                StreamChunk::Data(
                    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_gateway_error\",\"usage\":{\"input_tokens\":1}}}\n\n",
                ),
                StreamChunk::Data(
                    "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"api_error\",\"code\":\"service_unavailable\",\"message\":\"Zenith AI service is temporarily unavailable. Please retry later.\"}}\n\n",
                ),
            ],
            cache_control: "messages",
        }],
    )
    .await;
    let messages = source_with_protocol(
        "messages",
        &upstream,
        "messages-key",
        &[MODEL],
        0,
        WireApi::Messages,
    );
    let (gateway, events) =
        spawn_gateway(vec![messages], vec![local_key("key", LOCAL_KEY, None)], 3).await;

    let response = request(&gateway, true).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = response.text().await.unwrap();
    assert!(!body.contains("response.created"), "body={body}");
    assert!(body.contains("service_unavailable"), "body={body}");
    assert!(
        body.contains("Zenith AI service is temporarily unavailable. Please retry later."),
        "body={body}"
    );
    assert!(
        !body.contains("adapter_upstream_stream_invalid"),
        "body={body}"
    );
    assert_eq!(state.requests.lock().unwrap().len(), 1);

    let events = events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert!(!events[0].success);
    assert_eq!(
        events[0].error_category.as_deref(),
        Some("upstream_unavailable")
    );
}

#[tokio::test]
async fn complete_prelude_transport_failure_does_not_replay_unknown_work() {
    let (source_a, state_a) = spawn_upstream(
        "a-key",
        vec![Reply::Stream {
            chunks: vec![
                StreamChunk::Data("data: {\"type\":\"response.created\"}\n\n"),
                StreamChunk::Error,
            ],
            cache_control: "first",
        }],
    )
    .await;
    let (source_b, state_b) = spawn_upstream(
        "b-key",
        vec![Reply::Stream {
            chunks: vec![StreamChunk::Data("data: [DONE]\n\n")],
            cache_control: "winner",
        }],
    )
    .await;
    let (gateway, events) = spawn_gateway(
        vec![
            source("a", &source_a, "a-key", &[MODEL], 10),
            source("b", &source_b, "b-key", &[MODEL], 0),
        ],
        vec![local_key("key", LOCAL_KEY, None)],
        3,
    )
    .await;

    let response = request(&gateway, true).await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let body = response.text().await.unwrap();
    assert!(!body.contains("response.created"));
    assert!(!body.contains("response.failed"));
    assert!(!body.contains("[DONE]"));
    assert_eq!(state_a.requests.lock().unwrap().len(), 1);
    assert!(state_b.requests.lock().unwrap().is_empty());
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert!(!events[0].success);
    assert_eq!(
        events[0].error_category.as_deref(),
        Some("upstream_transport")
    );
}

#[tokio::test]
async fn invalid_sse_after_a_native_prelude_does_not_replay_unknown_work() {
    let (source_a, state_a) = spawn_upstream(
        "a-key",
        vec![Reply::Stream {
            chunks: vec![
                StreamChunk::Data("data: {\"type\":\"response.created\"}\n\n"),
                StreamChunk::Data("data: {not-"),
                StreamChunk::Data("json}\n\n"),
                StreamChunk::Data("data: [DONE]\n\n"),
            ],
            cache_control: "first",
        }],
    )
    .await;
    let (source_b, state_b) = spawn_upstream(
        "b-key",
        vec![Reply::Stream {
            chunks: vec![StreamChunk::Data("data: [DONE]\n\n")],
            cache_control: "winner",
        }],
    )
    .await;
    let (gateway, events) = spawn_gateway(
        vec![
            source("a", &source_a, "a-key", &[MODEL], 10),
            source("b", &source_b, "b-key", &[MODEL], 0),
        ],
        vec![local_key("key", LOCAL_KEY, None)],
        3,
    )
    .await;

    let response = request(&gateway, true).await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let body = response.text().await.unwrap();
    assert!(!body.contains("response.created"));
    assert!(!body.contains("data: {not-"));
    assert!(!body.contains("response.failed"));
    assert!(!body.contains("[DONE]"));
    assert_eq!(state_a.requests.lock().unwrap().len(), 1);
    assert!(state_b.requests.lock().unwrap().is_empty());
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert!(!events[0].success);
    assert_eq!(events[0].error_category.as_deref(), Some("stream_invalid"));
}
