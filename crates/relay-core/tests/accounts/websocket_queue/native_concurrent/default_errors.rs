use super::*;

#[tokio::test]
async fn websocket_native_bootstrap_does_not_restore_stale_usage_before_forwarding_failure() {
    let (upstream, probe) = fixture_with_startup(false).await;
    let (gateway, events) = gateway_for(&upstream).await;
    let mut socket = connect(&gateway).await;
    socket.send(create(0, Some("limited"))).await.unwrap();
    probe.wait_requests(1).await;

    let setup = [
        ("response.created", 7, "5m"),
        ("response.in_progress", 11, "1h"),
    ]
    .map(|(kind, input, ttl)| {
        json!({"type":kind,"stream_id":"limited","response":{
            "id":"native-0","status":"in_progress","output":[],
            "prompt_cache_options":{"ttl":ttl},
            "usage":{"prompt_tokens":input,"completion_tokens":0,"total_tokens":input}
        }})
    });
    for frame in &setup {
        probe.emit(frame.clone());
    }
    probe.emit(json!({"type":"error","stream_id":"limited","status":429,
        "error":{"code":"turn_rate_limit_exceeded","message":"Synthetic turn limit"},
        "usage":{"input_tokens":13,"output_tokens":0}
    }));

    for frame in setup {
        assert_eq!(receive_websocket_json(&mut socket).await, frame);
    }
    let error = receive_websocket_json(&mut socket).await;
    assert_eq!(error["error"]["code"], "turn_rate_limit_exceeded");
    probe.wait_settled(&gateway).await;
    assert_eq!(probe.requests.lock().unwrap().len(), 1);
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert!(!event.success);
    assert_eq!(
        (event.input_tokens, event.output_tokens, event.total_tokens),
        (Some(13), Some(0), Some(13))
    );
    assert_eq!(event.cache_write_ttl.as_deref(), Some("1h"));
}

#[tokio::test]
async fn websocket_native_turn_limit_preserves_retry_without_cooling_the_source() {
    for lane in [None, Some("limited")] {
        let (upstream, probe) = fixture_with_startup(false).await;
        let (gateway, events) = gateway_for(&upstream).await;
        let mut socket = connect(&gateway).await;
        socket.send(create(0, lane)).await.unwrap();
        probe.wait_requests(1).await;
        let mut rejection = json!({"type":"error", "status":429,
            "error":{"code":"turn_rate_limit_exceeded", "retry_after":30,
            "message":"Synthetic turn limit"}
        });
        if let Some(lane) = lane {
            rejection["stream_id"] = json!(lane);
        }
        probe.emit(rejection);
        let rejected = receive_websocket_json(&mut socket).await;
        assert_eq!(rejected["type"], "error");
        assert_eq!(rejected["error"]["code"], "turn_rate_limit_exceeded");
        assert_eq!(rejected["error"]["retry_after"], 30);
        assert_eq!(rejected.get("stream_id").and_then(Value::as_str), lane);
        probe.wait_settled(&gateway).await;
        let state = &gateway.runtime.as_ref().unwrap().candidate_runtime_order()[0];
        assert!(state.available);
        assert!(state.next_retry_at_ms.is_none());
        assert_eq!(probe.requests.lock().unwrap().len(), 1);
        socket.send(create(1, Some("followup"))).await.unwrap();
        probe.wait_requests(2).await;
        probe.complete(Some("followup"), "native-1", 5);
        let complete = receive_websocket_json(&mut socket).await;
        assert_eq!(complete["type"], "response.completed");
        assert_eq!(complete["stream_id"], "followup");
        probe.wait_settled(&gateway).await;
        assert_eq!(probe.requests.lock().unwrap().len(), 2);
        assert!(probe.http_requests.lock().unwrap().is_empty());
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|event| event.attempt == 1));
        let failed = events.iter().find(|event| !event.success).unwrap();
        assert_eq!(
            failed.error_category.as_deref(),
            Some("upstream_turn_rate_limited")
        );
        assert!(failed.retry_at_ms.is_none());
        assert!(failed.input_tokens.is_none());
        assert_eq!(events.iter().filter(|event| event.success).count(), 1);
    }
}

#[tokio::test]
async fn websocket_native_default_empty_incomplete_preserves_queued_work() {
    for reason in [None, Some("max_output_tokens")] {
        let (upstream, probe) = fixture_with_startup(false).await;
        let (gateway, events) = gateway_for(&upstream).await;
        let mut socket = connect(&gateway).await;
        socket.send(create(0, None)).await.unwrap();
        probe.wait_requests(1).await;
        socket.send(create(1, None)).await.unwrap();
        reject_marker(&mut socket).await;
        probe.emit(json!({"type":"response.incomplete", "response":{
            "id":"native-0", "status":"incomplete", "output":[],
            "incomplete_details":reason.map(|reason| json!({"reason":reason})),
            "usage":{"input_tokens":3,"output_tokens":0,"total_tokens":3}
        }}));
        let terminal = receive_websocket_json(&mut socket).await;
        assert_eq!(
            terminal["type"],
            if reason.is_some() {
                "response.incomplete"
            } else {
                "error"
            }
        );
        assert!(terminal.get("stream_id").is_none());
        probe.wait_requests(2).await;
        assert_eq!(probe.requests.lock().unwrap()[1]["input"], "synthetic-1");
        probe.complete(None, "native-1", 5);
        assert_eq!(
            receive_websocket_json(&mut socket).await["type"],
            "response.completed"
        );
        probe.wait_settled(&gateway).await;
        assert_eq!(probe.requests.lock().unwrap().len(), 2);
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|event| event.attempt == 1));
        assert_eq!(events.iter().filter(|event| event.success).count(), 1);
        let failed = events.iter().find(|event| !event.success).unwrap();
        assert_eq!(failed.input_tokens, Some(3));
    }
}

#[tokio::test]
async fn websocket_native_default_error_after_output_preserves_siblings_and_queued_work() {
    for sibling in [false, true] {
        for nested in [false, true] {
            let (upstream, probe) = fixture_with_startup(false).await;
            let (gateway, events) = gateway_for(&upstream).await;
            let mut socket = connect(&gateway).await;
            socket.send(create(0, None)).await.unwrap();
            probe.wait_requests(1).await;
            probe.emit(json!({"type":"response.output_text.delta", "response_id":"native-0", "delta":"synthetic default output"}));
            assert_eq!(
                receive_websocket_json(&mut socket).await["delta"],
                "synthetic default output"
            );
            if sibling {
                socket.send(create(1, Some("sibling"))).await.unwrap();
                probe.wait_requests(2).await;
            }
            socket.send(create(2, None)).await.unwrap();
            reject_marker(&mut socket).await;
            let mut error = json!({"type":"error", "status":400,
                "code":"invalid_request_error", "message":"Synthetic default rejection",
                "usage":{"input_tokens":3,"output_tokens":1,"total_tokens":4}
            });
            if nested {
                error["error"] = json!({"code":"invalid_request_error", "message":"Synthetic default rejection"});
                error.as_object_mut().unwrap().remove("code");
                error.as_object_mut().unwrap().remove("message");
            }
            probe.emit(error);
            let error = receive_websocket_json(&mut socket).await;
            assert_eq!(error["type"], "error");
            assert!(error.get("stream_id").is_none());
            let count = if sibling { 3 } else { 2 };
            probe.wait_requests(count).await;
            assert_eq!(
                probe.requests.lock().unwrap()[count - 1]["input"],
                "synthetic-2"
            );
            if sibling {
                probe.emit(json!({"type":"response.output_text.delta", "stream_id":"sibling", "response_id":"native-1", "delta":"synthetic sibling survives"}));
                let delta = receive_websocket_json(&mut socket).await;
                assert_eq!(delta["stream_id"], "sibling");
                assert_eq!(delta["delta"], "synthetic sibling survives");
                probe.complete(Some("sibling"), "native-1", 7);
                assert_eq!(
                    receive_websocket_json(&mut socket).await["type"],
                    "response.completed"
                );
            }
            probe.complete(None, &format!("native-{}", count - 1), 5);
            let complete = receive_websocket_json(&mut socket).await;
            assert_eq!(complete["type"], "response.completed");
            assert!(complete.get("stream_id").is_none());
            probe.wait_settled(&gateway).await;
            assert_eq!(
                probe.sockets.lock().unwrap().len(),
                if sibling { 1 } else { 2 }
            );
            assert_eq!(probe.requests.lock().unwrap().len(), count);
            let events = events.lock().unwrap();
            assert_eq!(events.len(), count);
            assert!(events.iter().all(|event| event.attempt == 1));
            assert_eq!(
                events.iter().filter(|event| event.success).count(),
                count - 1
            );
            let failed = events.iter().find(|event| !event.success).unwrap();
            assert!(failed.ttft_ms.is_some());
            assert_eq!(failed.input_tokens, Some(3));
            assert_eq!(failed.output_tokens, Some(1));
        }
    }
}

#[tokio::test]
async fn websocket_native_connection_limit_with_default_owner_settles_every_request() {
    for sibling in [false, true] {
        for nested in [false, true] {
            let (upstream, probe) = fixture().await;
            let (gateway, events) = gateway_for(&upstream).await;
            let mut socket = connect(&gateway).await;
            socket.send(create(0, None)).await.unwrap();
            created(&mut socket, None, 0).await;
            if sibling {
                socket.send(create(1, Some("sibling"))).await.unwrap();
                created(&mut socket, Some("sibling"), 1).await;
            }
            socket.send(create(2, None)).await.unwrap();
            reject_marker(&mut socket).await;
            let mut error = json!({"type":"error", "status":400,
                "code":"websocket_connection_limit_reached", "message":"Synthetic connection limit",
                "usage":{"input_tokens":999,"output_tokens":999,"total_tokens":1998}
            });
            if nested {
                error["error"] = json!({"code":"websocket_connection_limit_reached", "message":"Synthetic connection limit"});
                error.as_object_mut().unwrap().remove("code");
                error.as_object_mut().unwrap().remove("message");
            }
            probe.emit(error);
            assert_eq!(receive_websocket_json(&mut socket).await["type"], "error");
            probe.wait_settled(&gateway).await;
            let count = if sibling { 2 } else { 1 };
            assert_eq!(probe.sockets.lock().unwrap().len(), 1);
            assert_eq!(probe.requests.lock().unwrap().len(), count);
            let events = events.lock().unwrap();
            assert_eq!(events.len(), count);
            assert!(events.iter().all(|event| !event.success
                && event.attempt == 1
                && event.error_category.as_deref() == Some("upstream_websocket_connection_limit")
                && event.cooldown_scope.is_none()));
            assert!(events.iter().all(|event| event.input_tokens.is_none()));
        }
    }
}

#[tokio::test]
async fn websocket_rotation_drains_native_siblings_before_closing_without_replay() {
    let (upstream, probe) = fixture().await;
    let (gateway, events) = gateway_for(&upstream).await;
    let mut socket = connect(&gateway).await;
    socket.send(create(0, None)).await.unwrap();
    created(&mut socket, None, 0).await;
    socket.send(create(1, Some("b"))).await.unwrap();
    created(&mut socket, Some("b"), 1).await;
    socket.send(create(2, None)).await.unwrap();
    reject_marker(&mut socket).await;
    enter_rotation().await;
    socket.send(create(3, Some("new"))).await.unwrap();
    probe.complete(None, "native-0", 5);
    assert_eq!(
        receive_websocket_json(&mut socket).await["response"]["id"],
        "native-0"
    );
    probe.complete(Some("b"), "native-1", 7);
    assert_eq!(
        receive_websocket_json(&mut socket).await["response"]["id"],
        "native-1"
    );
    assert_rotation(&mut socket).await;
    probe.wait_settled(&gateway).await;
    assert_eq!(probe.requests.lock().unwrap().len(), 2);
    assert!(probe.http_requests.lock().unwrap().is_empty());
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert!(
        events
            .iter()
            .all(|event| event.success && event.attempt == 1)
    );
}

#[tokio::test]
async fn websocket_rotation_closes_cleanly_without_an_error_for_a_finished_turn() {
    let (upstream, probe) = fixture().await;
    let (gateway, events) = gateway_for(&upstream).await;
    let mut socket = connect(&gateway).await;
    socket.send(create(0, None)).await.unwrap();
    created(&mut socket, None, 0).await;
    enter_rotation().await;
    probe.complete(None, "native-0", 5);
    assert_eq!(
        receive_websocket_json(&mut socket).await["type"],
        "response.completed"
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match socket.next().await.unwrap().unwrap() {
                ClientWsMessage::Ping(_) | ClientWsMessage::Pong(_) => {}
                ClientWsMessage::Close { reason, .. } => {
                    assert_eq!(reason, "connection lifetime rotation");
                    break;
                }
                frame => panic!("unexpected frame after completion: {frame:?}"),
            }
        }
    })
    .await
    .unwrap();
    probe.wait_settled(&gateway).await;
    assert_eq!(events.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn websocket_local_lifetime_closes_active_lanes_without_dispatching_queued_work() {
    let (upstream, probe) = fixture().await;
    let (gateway, events) = gateway_for(&upstream).await;
    let mut socket = connect(&gateway).await;
    socket.send(create(0, None)).await.unwrap();
    created(&mut socket, None, 0).await;
    socket.send(create(1, Some("sibling"))).await.unwrap();
    created(&mut socket, Some("sibling"), 1).await;
    socket.send(create(2, None)).await.unwrap();
    reject_marker(&mut socket).await;

    tokio::time::pause();
    tokio::time::advance(zenith_relay_core::protocol::RESPONSES_WEBSOCKET_LIFETIME).await;
    tokio::time::resume();
    let error = receive_websocket_json(&mut socket).await;
    assert_eq!(error["type"], "error");
    assert_eq!(error["status"], 400);
    assert_eq!(error["error"]["code"], "websocket_connection_limit_reached");
    assert!(error.get("stream_id").is_none(), "{error}");
    let closed = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(message) = socket.next().await {
            if matches!(message, Ok(ClientWsMessage::Close { .. })) {
                return true;
            }
        }
        false
    })
    .await
    .unwrap();
    assert!(closed);
    probe.wait_settled(&gateway).await;
    assert_eq!(probe.requests.lock().unwrap().len(), 2);
    assert!(probe.http_requests.lock().unwrap().is_empty());
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(events.iter().all(|event| {
        !event.success
            && event.attempt == 1
            && event.error_category.as_deref() == Some("websocket_connection_limit_reached")
            && event.cooldown_scope.is_none()
    }));
}
