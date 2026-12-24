use super::*;
use zenith_relay_core::{PoolMemberKind, PoolRoutingMember, PoolRoutingPolicy};

async fn single_slot_gateway(upstream: &TestServer) -> (TestServer, Arc<Mutex<Vec<UsageEvent>>>) {
    const SOURCE: &str = "native-capacity";
    let (gateway, events, _, _) = spawn_mixed_gateway_with_options(
        vec![source(SOURCE, upstream, "synthetic-key", 10)],
        vec![],
        vec![mixed_key(None, None)],
        Arc::new(TokenAuthority::new(4).unwrap()),
        refresh_adapter(),
        Arc::new(PersistenceAdapter::default()),
        GatewayRuntimeOptions {
            pool_routing: Some(PoolRoutingPolicy {
                members: vec![PoolRoutingMember {
                    kind: PoolMemberKind::Source,
                    id: SOURCE.into(),
                    weight: 1,
                    max_concurrency: 1,
                    requests_per_minute: 0,
                }],
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .await;
    gateway
        .runtime
        .as_ref()
        .unwrap()
        .set_route_recovery_enabled(true);
    (gateway, events)
}

#[tokio::test]
async fn websocket_native_capacity_wait_keeps_sibling_output_and_queued_turns_moving() {
    let (upstream, probe) = fixture_with_startup(false).await;
    let (gateway, events) = single_slot_gateway(&upstream).await;
    let mut socket = connect(&gateway).await;
    socket.send(create(0, Some("active"))).await.unwrap();
    probe.wait_requests(1).await;
    socket.send(create(1, Some("queued"))).await.unwrap();
    socket.send(create(2, Some("queued"))).await.unwrap();
    reject_marker(&mut socket).await;
    assert_eq!(probe.requests.lock().unwrap().len(), 1);

    probe.emit(json!({
        "type":"response.output_text.delta", "stream_id":"active",
        "response_id":"native-0", "delta":"synthetic output while saturated"
    }));
    assert_eq!(
        receive_websocket_json(&mut socket).await["delta"],
        "synthetic output while saturated"
    );

    for (index, lane) in ["active", "queued", "queued"].into_iter().enumerate() {
        probe.wait_requests(index + 1).await;
        assert_eq!(
            probe.requests.lock().unwrap()[index]["input"],
            format!("synthetic-{index}")
        );
        assert_eq!(
            gateway.runtime.as_ref().unwrap().candidate_runtime_order()[0].in_flight,
            1
        );
        probe.complete(Some(lane), &format!("native-{index}"), index as u64 + 2);
        let completed = receive_websocket_json(&mut socket).await;
        assert_eq!(completed["type"], "response.completed");
        assert_eq!(completed["stream_id"], lane);
        assert_eq!(completed["response"]["id"], format!("native-{index}"));
    }
    probe.wait_settled(&gateway).await;
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 3);
    for (index, event) in events.iter().enumerate() {
        assert!(event.success);
        assert_eq!(event.attempt, 1);
        assert_eq!(event.input_tokens, Some(index as u64 + 2));
    }
}

#[tokio::test]
async fn websocket_rotation_drops_capacity_wait_but_keeps_active_owner_and_peer_close() {
    for disconnect in [false, true] {
        let (upstream, probe) = fixture_with_startup(false).await;
        let (gateway, events) = single_slot_gateway(&upstream).await;
        let mut socket = connect(&gateway).await;
        socket.send(create(0, Some("active"))).await.unwrap();
        probe.wait_requests(1).await;
        socket.send(create(1, Some("waiting"))).await.unwrap();
        reject_marker(&mut socket).await;
        enter_rotation().await;
        if disconnect {
            socket
                .send(ClientWsMessage::Close {
                    code: reqwest_websocket::CloseCode::Normal,
                    reason: String::new(),
                })
                .await
                .unwrap();
        } else {
            probe.complete(Some("active"), "native-0", 3);
            assert_eq!(
                receive_websocket_json(&mut socket).await["type"],
                "response.completed"
            );
            assert_rotation(&mut socket).await;
        }
        probe.wait_settled(&gateway).await;
        assert_eq!(probe.requests.lock().unwrap().len(), 1);
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].success, !disconnect);
        if disconnect {
            assert_eq!(
                events[0].error_category.as_deref(),
                Some("client_cancelled")
            );
        }
    }
}

#[tokio::test]
async fn websocket_native_capacity_wait_cancels_without_sending_the_waiter() {
    let (upstream, probe) = fixture_with_startup(false).await;
    let (gateway, events) = single_slot_gateway(&upstream).await;
    let mut socket = connect(&gateway).await;
    socket.send(create(0, Some("active"))).await.unwrap();
    probe.wait_requests(1).await;
    socket.send(create(1, Some("waiting"))).await.unwrap();
    reject_marker(&mut socket).await;
    socket
        .send(ClientWsMessage::Close {
            code: reqwest_websocket::CloseCode::Normal,
            reason: String::new(),
        })
        .await
        .unwrap();
    probe.wait_settled(&gateway).await;

    let mut next = connect(&gateway).await;
    next.send(create(2, Some("next"))).await.unwrap();
    probe.wait_requests(2).await;
    assert_eq!(probe.requests.lock().unwrap()[1]["stream_id"], "next");
    probe.complete(Some("next"), "native-1", 3);
    assert_eq!(
        receive_websocket_json(&mut next).await["type"],
        "response.completed"
    );
    probe.wait_settled(&gateway).await;
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert!(!events[0].success);
    assert!(events[1].success);
    assert!(events.iter().all(|event| event.attempt == 1));
}

#[tokio::test]
async fn websocket_native_capacity_wait_yields_to_a_safe_retry() {
    let (upstream, probe) = fixture_with_startup(false).await;
    let (gateway, events) = single_slot_gateway(&upstream).await;
    let mut socket = connect(&gateway).await;
    socket.send(create(0, Some("source"))).await.unwrap();
    probe.wait_requests(1).await;
    probe.complete(Some("source"), "native-0", 2);
    assert_eq!(
        receive_websocket_json(&mut socket).await["type"],
        "response.completed"
    );
    continuation(&mut socket, "source", "synthetic replay").await;
    probe.wait_requests(2).await;
    socket.send(create(2, Some("waiting"))).await.unwrap();
    reject_marker(&mut socket).await;
    probe.emit(json!({
        "type":"error","stream_id":"source","status":400,
        "error":{"type":"invalid_request_error","code":"previous_response_not_found",
            "param":"previous_response_id","message":"Synthetic evicted parent"}
    }));
    probe.wait_requests(3).await;
    {
        let requests = probe.requests.lock().unwrap();
        assert_eq!(requests[2]["stream_id"], "source");
        assert!(requests[2]["previous_response_id"].is_null());
    }
    probe.complete(Some("source"), "native-2", 3);
    assert_eq!(
        receive_websocket_json(&mut socket).await["stream_id"],
        "source"
    );
    probe.wait_requests(4).await;
    assert_eq!(probe.requests.lock().unwrap()[3]["stream_id"], "waiting");
    probe.complete(Some("waiting"), "native-3", 4);
    assert_eq!(
        receive_websocket_json(&mut socket).await["stream_id"],
        "waiting"
    );
    probe.wait_settled(&gateway).await;
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 4);
    assert!(!events[1].success);
    assert_eq!(events[1].request_id, events[2].request_id);
    assert_eq!(events[2].attempt, 2);
    assert!(events[2].success && events[3].success);
    assert_eq!(events[3].attempt, 1);
}
