use super::*;

#[tokio::test]
async fn socket_runtime_counts_only_published_graphs_across_listener_changes() {
    use SocketRuntimeStart::*;
    let manager = GatewayManager::default();
    let initial = test_runtime("one", "model", "key");
    let next = test_runtime("two", "model", "key");
    let observed = |runtime: &GatewayRuntime| {
        let value = runtime.socket_runtime_observation().unwrap();
        (value.start, value.generation)
    };
    let port = manager.start(initial.clone(), 0).await.unwrap().port();
    assert_eq!(observed(&initial), (FirstListener, 1));
    assert!(manager.replace_runtime(initial.clone(), port).await);
    assert!(!manager.replace_runtime(next.clone(), 0).await);
    assert!(next.socket_runtime_observation().is_none());
    assert!(manager.clone().replace_runtime(next.clone(), port).await);
    assert_eq!(observed(&next), (RuntimeReplacement, 2));
    assert_eq!(observed(&initial), (FirstListener, 1));
    manager.stop().await;
    let restarted = test_runtime("three", "model", "key");
    manager.start(restarted.clone(), 0).await.unwrap();
    assert_eq!(observed(&restarted), (ListenerRestart, 3));
    manager.stop().await;
}

#[tokio::test]
async fn a_sync_failure_keeps_the_listener_and_clears_on_recovery_or_stop() {
    let manager = GatewayManager::default();
    manager.begin_start().await;
    assert_eq!(
        manager.snapshot().await.lifecycle,
        GatewayLifecycle::Starting
    );
    manager.finish_start(Some(GatewayIssue::Credentials)).await;
    let failed = manager.snapshot().await;
    assert!(failed.runtime.is_none());
    assert_eq!(
        failed.lifecycle,
        GatewayLifecycle::Failed {
            reason: GatewayIssue::Credentials
        }
    );
    let runtime = test_runtime("one", "model", "key");
    let port = manager.start(runtime.clone(), 0).await.unwrap().port();
    manager.finish_start(Some(GatewayIssue::AccountSync)).await;
    let live = manager.snapshot().await;
    assert!(Arc::ptr_eq(&live.runtime.unwrap(), &runtime));
    assert_eq!(
        serde_json::to_value(live.lifecycle).unwrap(),
        serde_json::json!({"state":"degraded","reason":"accountSync"})
    );
    assert!(
        manager
            .replace_runtime(test_runtime("two", "model", "key"), port)
            .await
    );
    assert_eq!(
        manager.snapshot().await.lifecycle,
        GatewayLifecycle::Running
    );
    manager.finish_start(Some(GatewayIssue::AccountSync)).await;
    manager.stop().await;
    assert_eq!(
        manager.snapshot().await.lifecycle,
        GatewayLifecycle::Stopped
    );
}

#[test]
fn lan_admission_rejects_public_peers_domains_and_browser_origins() {
    for (peer, host, origin, expected) in [
        ("192.168.1.2:8000", "192.168.1.10:14998", false, true),
        ("10.0.0.2:8000", "10.0.0.1", false, true),
        ("8.8.8.8:8000", "192.168.1.10", false, false),
        ("192.168.1.2:8000", "attacker.example", false, false),
        ("192.168.1.2:8000", "localhost", false, false),
        ("192.168.1.2:8000", "192.168.1.10", true, false),
    ] {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(axum::http::header::HOST, host.parse().unwrap());
        if origin {
            headers.insert(
                axum::http::header::ORIGIN,
                "https://example.invalid".parse().unwrap(),
            );
        }
        assert_eq!(
            lan_request_allowed(Some(peer.parse().unwrap()), &headers),
            expected
        );
        assert!(!lan_request_allowed(None, &headers));
    }
}
use reqwest::StatusCode;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use zenith_relay_core::{CandidateScope, LocalGatewayKey, ProviderSource, WireApi};

async fn models_response(client: &reqwest::Client, url: &str, key: &str) -> String {
    client
        .get(url)
        .bearer_auth(key)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
}

#[tokio::test]
async fn stop_waits_until_the_same_port_can_be_rebound() {
    let runtime = Arc::new(
        GatewayRuntime::new(
            ProviderSource {
                id: "source".into(),
                name: "Test".into(),
                base_url: "http://127.0.0.1:9/v1".into(),
                api_key: "upstream".into(),
                wire_api: WireApi::Responses,
                models: vec!["gpt-test".into()],
                proxy_url: None,
            },
            LocalGatewayKey {
                id: "key".into(),
                secret: "local".into(),
            },
            Arc::new(|_| {}),
        )
        .unwrap(),
    );
    let manager = GatewayManager::default();
    let first = manager.start(runtime.clone(), 0).await.unwrap();
    let mut stalled_client = TcpStream::connect(first).await.unwrap();
    stalled_client
        .write_all(
            b"POST /v1/responses HTTP/1.1\r\nHost: localhost\r\nContent-Length: 100\r\n\r\n{",
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    manager.stop().await;
    let second = manager.start(runtime, first.port()).await.unwrap();
    assert_eq!(first.port(), second.port());
    manager.stop().await;
    drop(stalled_client);
}

#[tokio::test]
async fn stop_releases_published_runtime_while_route_receivers_remain_alive() {
    let manager = GatewayManager::default();
    let runtime = test_runtime("source", "model", "key");
    let owner = Arc::downgrade(&runtime);
    manager.start(runtime, 0).await.unwrap();
    let routes = match &*manager.host.lock().await {
        GatewayHost::Live(listener, _) => listener.routes.subscribe(),
        _ => panic!("missing listener"),
    };
    manager.stop().await;
    assert_eq!(
        owner.strong_count(),
        0,
        "stopped routes retained the runtime"
    );
    assert!(routes.borrow().is_none());
    drop(routes);
}

#[tokio::test]
async fn restart_replaces_auth_and_model_registry_on_the_same_port() {
    let manager = GatewayManager::default();
    let first = manager
        .start(test_runtime("source_one", "model-one", "key-one"), 0)
        .await
        .unwrap();
    let client = reqwest::Client::new();
    let models_url = format!("http://{first}/v1/models");
    let first_models = models_response(&client, &models_url, "key-one").await;
    assert!(first_models.contains("model-one"));

    manager.stop().await;
    manager
        .start(
            test_runtime("source_two", "model-two", "key-two"),
            first.port(),
        )
        .await
        .unwrap();
    let restarted_client = reqwest::Client::new();
    assert_eq!(
        restarted_client
            .get(&models_url)
            .bearer_auth("key-one")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let second_models = models_response(&restarted_client, &models_url, "key-two").await;
    assert!(second_models.contains("model-two"));
    assert!(!second_models.contains("model-one"));
    manager.stop().await;
}

#[tokio::test]
async fn replacement_does_not_wait_for_an_unfinished_request_body() {
    let manager = GatewayManager::default();
    let previous = test_runtime("source_one", "model-one", "key-one");
    let address = manager.start(previous.clone(), 0).await.unwrap();
    let mut stalled_client = TcpStream::connect(address).await.unwrap();
    stalled_client
        .write_all(
            b"POST /v1/responses HTTP/1.1\r\nHost: localhost\r\nContent-Length: 100\r\n\r\n{",
        )
        .await
        .unwrap();
    sleep(Duration::from_millis(20)).await;

    let next = test_runtime("source_two", "model-two", "key-two");
    assert!(
        timeout(
            Duration::from_millis(50),
            manager.replace_runtime(next.clone(), address.port()),
        )
        .await
        .expect("runtime replacement must not drain open requests")
    );
    assert_eq!(manager.address().await, Some(address));
    assert!(Arc::ptr_eq(&manager.runtime().await.unwrap(), &next));
    assert!(
        previous
            .candidate_runtime_order_for_key("local-source_one")
            .iter()
            .all(|candidate| !candidate.available)
    );
    drop(stalled_client);
    manager.stop().await;
}

#[tokio::test]
async fn publishing_the_same_runtime_keeps_its_candidates_and_listener_alive() {
    let manager = GatewayManager::default();
    let runtime = test_runtime("source_one", "model-one", "key-one");
    let address = manager.start(runtime.clone(), 0).await.unwrap();
    let before = runtime.candidate_runtime_order_for_key("local-source_one");
    assert!(before.iter().any(|candidate| candidate.available));
    assert!(
        manager
            .replace_runtime(runtime.clone(), address.port())
            .await
    );
    assert!(Arc::ptr_eq(&manager.runtime().await.unwrap(), &runtime));
    assert_eq!(manager.address().await, Some(address));
    assert!(
        runtime
            .candidate_runtime_order_for_key("local-source_one")
            .iter()
            .any(|candidate| candidate.available)
    );
    let body = models_response(
        &reqwest::Client::new(),
        &format!("http://{address}/v1/models"),
        "key-one",
    )
    .await;
    assert!(body.contains("model-one"));
    manager.stop().await;
}

#[tokio::test]
async fn replacement_updates_existing_keep_alive_connections() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

    async fn read_response(client: &mut BufReader<TcpStream>) -> (String, String) {
        let mut headers = String::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            assert_ne!(client.read_line(&mut line).await.unwrap(), 0);
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
            if line == "\r\n" {
                break;
            }
            headers.push_str(&line);
        }
        let mut body = vec![0; length];
        client.read_exact(&mut body).await.unwrap();
        (headers, String::from_utf8(body).unwrap())
    }

    let manager = GatewayManager::default();
    let address = manager
        .start(test_runtime("source_one", "model-one", "key-one"), 0)
        .await
        .unwrap();
    let mut client = BufReader::new(TcpStream::connect(address).await.unwrap());
    let request = |key: &str| {
        format!("GET /v1/models HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {key}\r\n\r\n")
    };
    client
        .get_mut()
        .write_all(request("key-one").as_bytes())
        .await
        .unwrap();
    assert!(read_response(&mut client).await.1.contains("model-one"));

    assert!(
        manager
            .replace_runtime(
                test_runtime("source_two", "model-two", "key-two"),
                address.port(),
            )
            .await
    );
    client
        .get_mut()
        .write_all(request("key-one").as_bytes())
        .await
        .unwrap();
    assert!(
        read_response(&mut client)
            .await
            .0
            .starts_with("HTTP/1.1 401")
    );
    client
        .get_mut()
        .write_all(request("key-two").as_bytes())
        .await
        .unwrap();
    let (headers, models) = read_response(&mut client).await;
    assert!(headers.starts_with("HTTP/1.1 200"));
    assert!(models.contains("model-two"));
    assert!(!models.contains("model-one"));
    drop(client);
    manager.stop().await;
}

#[tokio::test]
async fn replacement_preserves_an_already_dispatched_stream() {
    use axum::{Router, body::Body, http::Response, routing::post};
    use futures_util::{StreamExt, stream};
    use std::convert::Infallible;
    use tokio::sync::Notify;

    let finish = Arc::new(Notify::new());
    let upstream_finish = finish.clone();
    let upstream = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let upstream_address = upstream.local_addr().unwrap();
    let upstream_task = tauri::async_runtime::spawn(async move {
        let router = Router::new().route("/v1/responses", post(move || {
                let finish = upstream_finish.clone();
                async move {
                    let head = "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_test\",\"model\":\"model-one\",\"status\":\"in_progress\"}}\n\nevent: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"synthetic\"}\n\n";
                    let tail = "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_test\",\"model\":\"model-one\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n";
                    let body = stream::once(async move { Ok::<_, Infallible>(head) }).chain(
                        stream::once(async move {
                            finish.notified().await;
                            Ok::<_, Infallible>(tail)
                        }),
                    );
                    Response::builder()
                        .header("content-type", "text/event-stream")
                        .body(Body::from_stream(body))
                        .unwrap()
                }
            }));
        axum::serve(upstream, router).await.unwrap();
    });
    let manager = GatewayManager::default();
    let address = manager
        .start(
            test_runtime_at(
                "source_one",
                "model-one",
                "key-one",
                &format!("http://{upstream_address}/v1"),
            ),
            0,
        )
        .await
        .unwrap();
    let mut response = timeout(
        Duration::from_secs(2),
        reqwest::Client::new()
            .post(format!("http://{address}/v1/responses"))
            .bearer_auth("key-one")
            .json(
                &serde_json::json!({ "model": "model-one", "input": "synthetic", "stream": true }),
            )
            .send(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let first = timeout(Duration::from_secs(2), response.chunk())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!first.is_empty());
    assert!(
        manager
            .replace_runtime(
                test_runtime("source_two", "model-two", "key-two"),
                address.port(),
            )
            .await
    );
    finish.notify_one();
    let remaining = timeout(Duration::from_secs(2), response.text())
        .await
        .unwrap()
        .unwrap();
    assert!(remaining.contains("response.completed"));
    manager.stop().await;
    upstream_task.abort();
    let _ = upstream_task.await;
}

#[tokio::test]
async fn replacement_requires_a_running_listener_on_the_requested_port() {
    let manager = GatewayManager::default();
    let previous = test_runtime("source_one", "model-one", "key-one");
    let next = test_runtime("source_two", "model-two", "key-two");
    assert!(!manager.replace_runtime(next.clone(), 0).await);
    let address = manager.start(previous.clone(), 0).await.unwrap();
    let other_port = if address.port() == u16::MAX {
        1
    } else {
        address.port() + 1
    };
    assert!(!manager.replace_runtime(next, other_port).await);
    assert!(Arc::ptr_eq(&manager.runtime().await.unwrap(), &previous));
    manager.stop().await;
}

#[tokio::test]
async fn candidate_availability_updates_without_rebinding_the_listener() {
    let manager = GatewayManager::default();
    let runtime = test_runtime("source", "model", "key");
    let address = manager.start(runtime.clone(), 0).await.unwrap();
    let models_url = format!("http://{address}/v1/models");
    let client = reqwest::Client::new();
    assert!(
        models_response(&client, &models_url, "key")
            .await
            .contains("model")
    );

    let running_runtime = manager.runtime().await.unwrap();
    assert!(Arc::ptr_eq(&running_runtime, &runtime));
    assert!(running_runtime.update_source_policy(
        "source",
        zenith_relay_core::RuntimeCandidatePolicy {
            enabled: false,
            draining: false,
            priority: 0,
            weight: 1,
            allowed_models: vec![],
            excluded_models: vec![],
        },
        0,
    ));
    assert_eq!(manager.address().await, Some(address));
    assert!(
        !models_response(&client, &models_url, "key")
            .await
            .contains("model")
    );
    manager.stop().await;
}

#[tokio::test]
async fn start_retries_a_port_released_by_a_previous_listener() {
    let manager = GatewayManager::default();
    let occupied = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = occupied.local_addr().unwrap().port();
    let release = tauri::async_runtime::spawn(async move {
        sleep(Duration::from_millis(20)).await;
        drop(occupied);
    });

    let address = manager
        .start(test_runtime("source", "model", "key"), port)
        .await
        .unwrap();

    assert_eq!(address.port(), port);
    release.await.unwrap();
    manager.stop().await;
}

#[tokio::test]
async fn key_scope_updates_without_rebinding_the_listener() {
    let manager = GatewayManager::default();
    let runtime = test_runtime("source", "model", "key");
    let address = manager.start(runtime.clone(), 0).await.unwrap();
    let models_url = format!("http://{address}/v1/models");
    let client = reqwest::Client::new();
    assert!(
        models_response(&client, &models_url, "key")
            .await
            .contains("model")
    );

    assert!(runtime.update_key_scope(
        "local-source",
        CandidateScope {
            source_ids: Some(Default::default()),
            account_ids: Some(Default::default()),
            model_rules: Default::default(),
        },
    ));
    assert_eq!(manager.address().await, Some(address));
    assert!(
        !models_response(&client, &models_url, "key")
            .await
            .contains("model")
    );
    manager.stop().await;
}

#[tokio::test]
async fn finished_gateway_task_does_not_block_a_fresh_start() {
    let manager = GatewayManager::default();
    let runtime = test_runtime("source", "model", "key");
    let owner = Arc::downgrade(&runtime);
    let (routes, pending_receiver) = watch::channel(Some(GatewayRoutes::new(
        runtime,
        BindScope::Localhost,
        None,
    )));
    let (shutdown, _receiver) = oneshot::channel();
    let task = tauri::async_runtime::spawn(async {});
    timeout(Duration::from_secs(1), async {
        while !task.inner().is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let listener = RunningGateway {
        address: "127.0.0.1:9".parse().unwrap(),
        routes,
        scope: BindScope::Localhost,
        shutdown,
        task,
    };
    *manager.host.lock().await = GatewayHost::Live(listener, None);

    assert_eq!(manager.address().await, None);
    assert_eq!(
        manager.snapshot().await.lifecycle,
        GatewayLifecycle::Failed {
            reason: GatewayIssue::ListenerExited
        }
    );
    assert_eq!(
        owner.strong_count(),
        0,
        "finished routes retained the runtime"
    );
    assert!(pending_receiver.borrow().is_none());
    let runtime = test_runtime("source", "model", "key");
    let address = manager.start(runtime, 0).await.unwrap();
    assert_ne!(address.port(), 9);
    assert_eq!(
        manager.snapshot().await.lifecycle,
        GatewayLifecycle::Running
    );
    manager.stop().await;
}

fn test_runtime(source_id: &str, model: &str, key: &str) -> Arc<GatewayRuntime> {
    test_runtime_at(source_id, model, key, "http://127.0.0.1:9/v1")
}

fn test_runtime_at(source_id: &str, model: &str, key: &str, base_url: &str) -> Arc<GatewayRuntime> {
    Arc::new(
        GatewayRuntime::new(
            ProviderSource {
                id: source_id.into(),
                name: "Test".into(),
                base_url: base_url.into(),
                api_key: "upstream".into(),
                wire_api: WireApi::Responses,
                models: vec![model.into()],
                proxy_url: None,
            },
            LocalGatewayKey {
                id: format!("local-{source_id}"),
                secret: key.into(),
            },
            Arc::new(|_| {}),
        )
        .unwrap(),
    )
}
