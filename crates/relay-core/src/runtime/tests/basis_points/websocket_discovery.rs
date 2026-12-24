use super::*;
use axum::extract::ws;
use futures_util::{SinkExt, StreamExt};
use reqwest_websocket::{Message, Upgrade, WebSocket};

struct NativePeer {
    requests: AtomicUsize,
    started: Notify,
    reply: Semaphore,
}

async fn native_reply(
    State(peer): State<Arc<NativePeer>>,
    upgrade: ws::WebSocketUpgrade,
) -> Response {
    upgrade.on_upgrade(move |mut socket| async move {
        while let Some(Ok(message)) = socket.recv().await {
            match message {
                ws::Message::Text(text) => {
                    let body: Value = serde_json::from_str(&text).unwrap();
                    assert_eq!(body["type"], "response.create");
                    assert_eq!(body["model"], "gpt-test");
                    peer.requests.fetch_add(1, Ordering::SeqCst);
                    peer.started.notify_one();
                    peer.reply.acquire().await.unwrap().forget();
                    let response = json!({
                        "type":"response.completed",
                        "stream_id":body["stream_id"],
                        "response":{
                            "id":"synthetic-native-reply","status":"completed","output":[{
                                "type":"message","role":"assistant",
                                "content":[{"type":"output_text","text":"Synthetic output"}]
                            }],
                            "usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}
                        }
                    });
                    if socket
                        .send(ws::Message::Text(response.to_string().into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                ws::Message::Close(_) => break,
                _ => {}
            }
        }
    })
}

struct DiscoveryFixture {
    native: Arc<NativePeer>,
    native_server: tokio::task::JoinHandle<()>,
    bps: AccessServer,
    runtime: Arc<GatewayRuntime>,
    events: Arc<Mutex<Vec<crate::UsageEvent>>>,
    gateway_base: String,
    gateway: tokio::task::JoinHandle<()>,
}

impl DiscoveryFixture {
    async fn start() -> Self {
        let native = Arc::new(NativePeer {
            requests: AtomicUsize::new(0),
            started: Notify::new(),
            reply: Semaphore::new(0),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!(
            "http://{}/responses",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let app = Router::new()
            .route("/responses", get(native_reply))
            .with_state(native.clone());
        let native_server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let bps = AccessServer::start(json!([]), true).await;
        let mut runtime = retry_admission::pool_runtime(&bps, 1, true).await;
        runtime
            .account_state
            .executors
            .get_mut("synthetic-account-1")
            .unwrap()
            .responses_url = url;
        assert!(
            runtime.update_account_models("synthetic-account-0", &["gpt-synthetic-bps".into()])
        );
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured = events.clone();
        runtime.usage = Arc::new(move |event| crate::poison::mutex(&captured).push(event));
        let runtime = Arc::new(runtime);
        let (gateway_base, gateway) = recovery::gateway(runtime.clone()).await;
        Self {
            native,
            native_server,
            bps,
            runtime,
            events,
            gateway_base,
            gateway,
        }
    }

    async fn pending(&self) -> WebSocket {
        let mut socket = connect(&self.gateway_base).await;
        socket.send(create("active", "gpt-test")).await.unwrap();
        tokio::select! {
            event = next_event(&mut socket) => panic!("unexpected initial event: {event}"),
            _ = self.native.started.notified() => {}
        }
        assert_eq!(self.bps.state.access_requests.load(Ordering::SeqCst), 0);
        discover(&self.bps, &mut socket, "discovering").await;
        socket
    }
}

impl Drop for DiscoveryFixture {
    fn drop(&mut self) {
        self.bps.state.first_release.add_permits(1);
        self.native.reply.add_permits(1);
        self.native_server.abort();
        self.gateway.abort();
    }
}

fn create(lane: &str, model: &str) -> Message {
    Message::Text(
        json!({"type":"response.create","model":model,"stream_id":lane,
            "input":[{"role":"user","content":"Synthetic input"}]})
        .to_string(),
    )
}

async fn connect(base: &str) -> WebSocket {
    retry_admission::bounded_client()
        .get(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .upgrade()
        .send()
        .await
        .unwrap()
        .into_websocket()
        .await
        .unwrap()
}

async fn discover(server: &AccessServer, socket: &mut WebSocket, lane: &str) {
    socket
        .send(create(lane, "gpt-synthetic-unknown"))
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(3),
        server.state.first_started.notified(),
    )
    .await
    .expect("unknown model should start BPS discovery");
}

async fn next_event(socket: &mut WebSocket) -> Value {
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(message) = socket.next().await {
            if let Message::Text(text) = message.unwrap() {
                return serde_json::from_str(&text).unwrap();
            }
        }
        panic!("socket closed without an event");
    })
    .await
    .expect("event should not wait for the blocked catalog")
}

#[tokio::test]
async fn websocket_discovery_does_not_block_an_active_lane() {
    let fixture = DiscoveryFixture::start().await;
    let mut socket = fixture.pending().await;
    fixture.native.reply.add_permits(1);
    let terminal = next_event(&mut socket).await;
    assert_eq!(terminal["type"], "response.completed");
    assert_eq!(terminal["response"]["id"], "synthetic-native-reply");
    assert_eq!(
        fixture.bps.state.generation_requests.load(Ordering::SeqCst),
        0
    );
    fixture.bps.state.first_release.add_permits(1);
    let error = next_event(&mut socket).await;
    assert_eq!(error["type"], "error");
    assert_eq!(error["stream_id"], "discovering");
    assert_eq!(error["error"]["code"], "model_not_found");
    let events = crate::poison::mutex(&fixture.events);
    assert_eq!(events.len(), 1);
    assert!(events[0].success);
    assert_eq!(events[0].input_tokens, Some(3));
}

#[tokio::test]
async fn websocket_discovery_disconnect_releases_the_active_slot() {
    let fixture = DiscoveryFixture::start().await;
    let mut socket = fixture.pending().await;
    close(&mut socket).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while crate::poison::mutex(&fixture.events).is_empty()
            || fixture
                .runtime
                .candidate_runtime_order()
                .iter()
                .any(|candidate| candidate.in_flight != 0)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("disconnect should release the active slot before discovery completes");
    let discovery =
        &fixture.runtime.account_state.executors["synthetic-account-0"].basis_points_access_refresh;
    drop(
        discovery
            .try_lock()
            .expect("cancelled discovery releases its lock"),
    );
    assert_eq!(
        fixture.bps.state.generation_requests.load(Ordering::SeqCst),
        0
    );
    let events = crate::poison::mutex(&fixture.events);
    assert_eq!(events.len(), 1);
    assert!(!events[0].success);
}

async fn close(socket: &mut WebSocket) {
    socket
        .send(Message::Close {
            code: reqwest_websocket::CloseCode::Normal,
            reason: String::new(),
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn websocket_discovery_is_cancellable_before_the_first_dispatch() {
    for native_enabled in [true, false] {
        let fixture = DiscoveryFixture::start().await;
        fixture.runtime.set_codex_websockets_enabled(native_enabled);
        let mut socket = connect(&fixture.gateway_base).await;
        discover(&fixture.bps, &mut socket, "discovering").await;
        assert_discovery_cancelled(&fixture.runtime, &mut socket).await;
        assert!(crate::poison::mutex(&fixture.events).is_empty());
        assert_eq!(
            fixture.bps.state.generation_requests.load(Ordering::SeqCst),
            0
        );
        assert_eq!(fixture.native.requests.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn websocket_discovery_is_cancellable_on_an_existing_http_bridge() {
    let fallback = AccessServer::start(json!([]), false).await;
    fallback
        .state
        .stream_generations
        .store(true, Ordering::SeqCst);
    let bps = AccessServer::start(json!([]), true).await;
    let mut runtime = retry_admission::pool_runtime(&fallback, 1, true).await;
    runtime
        .account_state
        .executors
        .get_mut("synthetic-account-0")
        .unwrap()
        .basis_points_url = bps.responses_url.clone();
    assert!(runtime.update_account_models("synthetic-account-0", &["gpt-synthetic-bps".into()]));
    let runtime = Arc::new(runtime);
    let (base, gateway) = recovery::gateway(runtime.clone()).await;
    let mut socket = connect(&base).await;
    socket.send(create("http", "gpt-test")).await.unwrap();
    loop {
        let event = next_event(&mut socket).await;
        assert_ne!(event["type"], "error", "{event}");
        if event["type"] == "response.completed" {
            break;
        }
    }
    assert_eq!(
        fallback
            .state
            .http_generation_requests
            .load(Ordering::SeqCst),
        1
    );
    assert_eq!(bps.state.access_requests.load(Ordering::SeqCst), 0);
    discover(&bps, &mut socket, "http").await;
    assert_discovery_cancelled(&runtime, &mut socket).await;
    assert_eq!(bps.state.generation_requests.load(Ordering::SeqCst), 0);
    bps.state.first_release.add_permits(1);
    gateway.abort();
}

async fn assert_discovery_cancelled(runtime: &GatewayRuntime, socket: &mut WebSocket) {
    let discovery =
        &runtime.account_state.executors["synthetic-account-0"].basis_points_access_refresh;
    assert!(discovery.try_lock().is_err());
    close(socket).await;
    let guard = tokio::time::timeout(Duration::from_secs(2), discovery.lock())
        .await
        .expect("disconnect should cancel the in-flight catalog read");
    drop(guard);
}
