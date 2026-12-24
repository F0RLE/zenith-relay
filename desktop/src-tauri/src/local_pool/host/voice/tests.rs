use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use zenith_relay_core::{LocalGatewayKey, ProviderSource, WireApi};

fn runtime() -> Arc<GatewayRuntime> {
    let runtime = GatewayRuntime::new(
        ProviderSource {
            id: "fixture".into(),
            name: "Fixture".into(),
            base_url: "http://127.0.0.1:9/v1".into(),
            api_key: "unused".into(),
            wire_api: WireApi::Responses,
            models: vec!["model".into()],
            proxy_url: None,
        },
        LocalGatewayKey {
            id: Application::Chatgpt.pool_key_id().into(),
            secret: "app-key".into(),
        },
        Arc::new(|_| {}),
    )
    .unwrap();
    Arc::new(runtime)
}

async fn serve(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
    (base, task)
}

fn check_identity(headers: &HeaderMap) {
    assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-token");
    assert_eq!(headers["chatgpt-account-id"], "fixture-account");
    assert!(!headers.contains_key("cookie"));
}

const SESSION: &str = "01954a31-cb11-7444-9281-43cf246e98bd";
const OTHER_SESSION: &str = "01954a31-cb11-7444-9281-43cf246e98be";
const THREAD: &str = "01954a31-cb11-7444-9281-43cf246e9800";

#[tokio::test]
async fn client_owned_voice_requires_provider_acceptance_and_pins_the_session() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = attempts.clone();
    let revision = Arc::new(AtomicUsize::new(1));
    let profile = revision.clone();
    let (backend, provider) = serve(Router::new().route(
        "/v1/live/rtc_native",
        get(move |headers: HeaderMap, ws: WebSocketUpgrade| async move {
            check_identity(&headers);
            assert_eq!(headers["openai-alpha"], "quicksilver=v2");
            assert_eq!(headers["x-session-id"], SESSION);
            assert_eq!(headers["session-id"], THREAD);
            assert_eq!(headers["thread-id"], THREAD);
            match seen.fetch_add(1, Ordering::SeqCst) {
                0 => return StatusCode::FORBIDDEN.into_response(),
                1 => profile.store(2, Ordering::SeqCst),
                _ => {}
            }
            ws.on_upgrade(|mut ws| async move {
                if let Some(Ok(frame)) = ws.recv().await {
                    ws.send(frame).await.unwrap();
                }
            })
        }),
    ))
    .await;
    let listener = fixture_listener(backend, revision.clone());
    let (base, gateway) = serve(listener.router(runtime())).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .http1_only()
        .build()
        .unwrap();
    let join = |session: &str| {
        client
            .get(format!("{base}/v1/live/rtc_native"))
            .bearer_auth("app-key")
            .header("openai-alpha", "quicksilver=v2")
            .header("x-session-id", session)
            .header("session-id", THREAD)
            .header("thread-id", THREAD)
            .header("cookie", "private")
    };
    for request in [
        join("invalid"),
        join(SESSION).header("x-session-id", OTHER_SESSION),
        join(SESSION).header("openai-alpha", "quicksilver=v1"),
    ] {
        let status = request.upgrade().send().await.unwrap().status();
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let wrong_app = join(SESSION)
        .bearer_auth("other")
        .upgrade()
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_app.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(attempts.load(Ordering::SeqCst), 0);
    let connect = |session: &str| join(session).upgrade().send();
    // Neither a rejected upgrade nor an account switch during the handshake
    // establishes ownership. No call offer was posted to Relay.
    for expected in 1..=2 {
        let status = connect(SESSION).await.unwrap().status();
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(attempts.load(Ordering::SeqCst), expected);
        assert!(listener.calls.lock().unwrap().is_empty());
    }
    let accepted = connect(SESSION).await.unwrap();
    let mut socket = accepted.into_websocket().await.unwrap();
    socket.send(Upstream::Text("hello".into())).await.unwrap();
    let echo = timeout(Duration::from_secs(3), socket.next())
        .await
        .unwrap();
    assert!(matches!(echo, Some(Ok(Upstream::Text(data))) if data == "hello"));
    let other = connect(OTHER_SESSION).await.unwrap();
    assert_eq!(other.status(), StatusCode::FORBIDDEN);
    let reconnect = connect(SESSION).await.unwrap();
    assert_eq!(reconnect.status(), StatusCode::SWITCHING_PROTOCOLS);
    revision.store(3, Ordering::SeqCst);
    let changed = connect(SESSION).await.unwrap();
    assert_eq!(changed.status(), StatusCode::FORBIDDEN);
    assert_eq!(attempts.load(Ordering::SeqCst), 4);
    gateway.abort();
    provider.abort();
}

#[test]
fn only_one_native_join_can_claim_a_call_and_cancellation_releases_it() {
    let calls = Mutex::new(Calls::new());
    let mut headers = HeaderMap::new();
    headers.insert("openai-alpha", "quicksilver=v2".parse().unwrap());
    headers.insert("x-session-id", SESSION.parse().unwrap());
    headers.insert("session-id", THREAD.parse().unwrap());
    headers.insert("thread-id", THREAD.parse().unwrap());
    let join = |owner, path| calls::begin_join(&calls, "rtc_native", owner, path, &headers);
    let live = "/live/rtc_native";
    assert!(join([1; 32], "/realtime?call_id=rtc_native").is_err());
    assert!(join([1; 32], "/live/rtc_native?intent=quicksilver").is_err());
    let pending = join([1; 32], live).unwrap().unwrap();
    assert!(join([1; 32], live).is_err());
    assert!(join([2; 32], live).is_err());
    assert!(calls::record_offer(&calls, "rtc_native", [2; 32]).is_err());
    drop(pending);
    calls::record_offer(&calls, "rtc_native", [2; 32]).unwrap();
    assert!(join([1; 32], live).is_err());
    assert!(join([2; 32], live).unwrap().is_none());
}

fn fixture_listener(backend: String, generation: Arc<AtomicUsize>) -> Listener {
    Listener {
        resolve: Arc::new(move || {
            Some(Identity {
                binding: generation.load(Ordering::Relaxed).to_string(),
                account: "fixture-account".into(),
                access: "fixture-token".into(),
                proxy: None,
            })
        }),
        calls: Default::default(),
        slots: Arc::new(tokio::sync::Semaphore::new(4)),
        stopped: tokio::sync::watch::channel(false).0,
        realtime: format!("{backend}/v1"),
        backend,
    }
}

#[tokio::test]
async fn voice_call_and_dictation_use_only_the_authorized_profile() {
    let (backend, provider) = serve(
        Router::new()
            .route(
                CALL,
                post(|headers: HeaderMap, body: Bytes| async move {
                    check_identity(&headers);
                    assert_eq!(body, r#"{"sdp":"synthetic","session":{}}"#);
                    (
                        StatusCode::CREATED,
                        [(header::LOCATION, "/calls/rtc_fixture?private=1")],
                        "answer",
                    )
                }),
            )
            .route(
                TRANSCRIBE,
                post(|headers: HeaderMap, body: Bytes| async move {
                    check_identity(&headers);
                    assert_eq!(body, "fixture");
                    r#"{"text":"ok"}"#
                }),
            )
            .route(
                "/v1/live/rtc_fixture",
                get(|headers: HeaderMap, ws: WebSocketUpgrade| async move {
                    check_identity(&headers);
                    ws.on_upgrade(|mut ws| async move {
                        let frame = ws.recv().await.unwrap().unwrap();
                        ws.send(frame).await.unwrap();
                        let _ = ws.recv().await;
                    })
                }),
            ),
    )
    .await;
    let revision = Arc::new(AtomicUsize::new(1));
    let listener = fixture_listener(backend, revision.clone());
    let runtime = runtime();
    let (base, gateway) = serve(
        zenith_relay_core::gateway::router(runtime.clone()).merge(listener.router(runtime.clone())),
    )
    .await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .http1_only()
        .build()
        .unwrap();
    let offer = || {
        client
            .post(format!("{base}{CALL}?intent=quicksilver&architecture=avas"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("chatgpt-account-id", "ignored")
            .header("cookie", "private")
            .body(r#"{"sdp":"synthetic","session":{}}"#)
    };
    for invalid in [
        offer().bearer_auth("other"),
        offer().bearer_auth("app-key").bearer_auth("other"),
        offer()
            .bearer_auth("app-key")
            .header("origin", "http://example.invalid"),
    ] {
        assert_eq!(
            invalid.send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }
    let response = offer().bearer_auth("app-key").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(
        response.headers()[header::LOCATION],
        "/backend-api/codex/realtime/calls/rtc_fixture"
    );
    assert_eq!(response.text().await.unwrap(), "answer");
    let response = client
        .post(format!("{base}/v1/audio/transcriptions"))
        .bearer_auth("app-key")
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=test")
        .body("fixture")
        .send()
        .await
        .unwrap();
    assert_eq!(response.text().await.unwrap(), r#"{"text":"ok"}"#);
    let join = |id: &str| {
        client
            .get(format!("{base}/v1/live/{id}"))
            .bearer_auth("app-key")
            .upgrade()
            .send()
    };
    assert_eq!(
        join("rtc_unknown").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let mut socket = join("rtc_fixture")
        .await
        .unwrap()
        .into_websocket()
        .await
        .unwrap();
    socket.send(Upstream::Text("test".into())).await.unwrap();
    let echo = timeout(Duration::from_secs(3), socket.next())
        .await
        .unwrap();
    assert!(matches!(echo, Some(Ok(Upstream::Text(data))) if data == "test"));
    revision.store(2, Ordering::Relaxed);
    assert_eq!(
        join("rtc_fixture").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    runtime.retire_for_replacement();
    let retired = offer().bearer_auth("app-key").send().await.unwrap();
    assert_eq!(retired.status(), StatusCode::UNAUTHORIZED);
    listener.stop();
    assert!(!matches!(
        timeout(Duration::from_secs(3), socket.next())
            .await
            .unwrap(),
        Some(Ok(Upstream::Text(_) | Upstream::Binary(_)))
    ));
    gateway.abort();
    provider.abort();
}

#[test]
fn voice_sideband_refuses_ambiguous_call_ids() {
    for path in [
        "/v1/realtime",
        "/v1/realtime?call_id=rtc_a&call_id=rtc_b",
        "/v1/live/rtc_a?call_id=rtc_b",
        "/v1/realtime?call_id=rtc_%2Fadmin",
        "/v1/live/rtc_",
    ] {
        assert!(sideband(&path.parse().unwrap()).is_err());
    }
    let uri = "/v1/realtime?intent=quicksilver&call_id=rtc_a";
    assert_eq!(sideband(&uri.parse().unwrap()).unwrap().0, "rtc_a");
}
