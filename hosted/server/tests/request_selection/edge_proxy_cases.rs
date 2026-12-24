use super::{
    caddy::{Edge, origin, reserve},
    text_stream_fixture::{
        StreamWriter, delta, qualifier, qualify, read_prefix, response_event, submit_at, usage,
        wait_for_diagnostic,
    },
    *,
};
use axum::{body::to_bytes, extract::Request, http::StatusCode};
use reqwest::{
    Client, Method, Version,
    header::{CONNECTION, HOST, UPGRADE},
};
use zenith_relay_core::gateway::hosted::HOSTED_TEXT_BODY_BYTES;
use zenith_relay_hosted_device::{COPY_COMMIT_PATH, COPY_STATUS_PATH};

#[cfg(feature = "openai-sdk-tests")]
mod sdk;
mod websocket_load;

const PUBLIC_CONFIG: &str = "/api/hosted/v1/public/config";
const CALLBACK: &str = "/api/hosted/v1/auth/admin/google/callback";
const CODE: &str = "fixture-edge-oauth-canary";
const KEY: &str = "fixture-edge-authorization-canary";
const CLAUDE_KEY: &str = "fixture-edge-anthropic-canary";
const GEMINI_KEY: &str = "fixture-edge-gemini-canary";
const BODY: &str = "fixture-edge-request-body-canary";
const COOKIE: &str = "fixture=edge-cookie-canary";
const CSRF: &str = "edge-csrf-canary";

fn backend(listener: &Listener) -> u16 {
    reqwest::Url::parse(&listener.url).unwrap().port().unwrap()
}

fn websocket_upgrade(edge: &Edge, path: &str) -> reqwest::RequestBuilder {
    edge.get(path)
        .header(CONNECTION, "Upgrade")
        .header(UPGRADE, "websocket")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
}

async fn count(label: &'static str) -> (Listener, Arc<AtomicUsize>) {
    let seen = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .fallback(
            move |State(seen): State<Arc<AtomicUsize>>, req: Request| async move {
                seen.fetch_add(1, SeqCst);
                let (parts, body) = req.into_parts();
                let headers = parts.headers;
                let authority = headers["host"].to_str().unwrap();
                let bytes = to_bytes(body, 65_536).await.unwrap();
                ([("set-cookie", COOKIE)], Json(json!({
                    "backend":label,
                    "uri":parts.uri.to_string(),
                    "method":parts.method.as_str(),
                    "origin_preserved":headers.get("origin").and_then(|v|v.to_str().ok())
                        .is_some_and(|v|v == format!("https://{authority}")),
                    "authorization_preserved":headers.get("authorization").and_then(|v|v.to_str().ok())
                        .is_some_and(|v|v == format!("Bearer {KEY}")),
                    "claude_key_preserved":headers.get("x-api-key").is_some_and(|v|v == CLAUDE_KEY),
                    "gemini_key_preserved":headers.get("x-goog-api-key").is_some_and(|v|v == GEMINI_KEY),
                    "operation_preserved":headers.get("idempotency-key").is_some_and(|v|v == "fixture-cache-operation"),
                    "cookie":headers.contains_key("cookie"),"csrf":headers.contains_key("x-relay-csrf"),
                    "forwarded_clean":!headers.contains_key("forwarded")
                        && !headers.contains_key("x-real-ip")
                        && !headers.contains_key("x-forwarded-prefix")
                        && headers["x-forwarded-for"] == "127.0.0.1"
                        && headers["x-forwarded-proto"] == "https"
                        && headers["x-forwarded-host"] == authority,
                    "body_bytes":bytes.len()
                })))
            },
        )
        .with_state(seen.clone());
    (Listener::start(app).await, seen)
}

async fn refused(reply: reqwest::Response, status: u16) {
    assert_eq!(reply.status().as_u16(), status, "{}", reply.url().path());
    assert_eq!(reply.headers()["content-type"], "application/json");
    assert_eq!(reply.headers()["cache-control"], "no-store");
    assert_eq!(reply.headers()["x-should-retry"], "false");
    assert_eq!(
        reply.json::<Value>().await.unwrap()["error"]["code"],
        "relay_edge_refused"
    );
}

#[tokio::test]
#[ignore = "requires RELAY_TEST_CADDY"]
async fn edge_routes_new_work_to_ready_workers_without_replaying_a_post() {
    use axum::routing::get;
    use tokio::time::{sleep, timeout};

    async fn worker(label: &'static str) -> (Listener, Arc<AtomicBool>, Arc<AtomicUsize>) {
        let ready = Arc::new(AtomicBool::new(true));
        let posts = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/health/ready",
                get({
                    let ready = ready.clone();
                    move || async move {
                        if ready.load(SeqCst) {
                            StatusCode::OK
                        } else {
                            StatusCode::SERVICE_UNAVAILABLE
                        }
                    }
                }),
            )
            .route("/v1/models", get(move || async move { label }))
            .route(
                "/v1/responses",
                post({
                    let posts = posts.clone();
                    move |body: String| async move {
                        posts.fetch_add(1, SeqCst);
                        if body == "processed once" {
                            // Drop the upstream connection after receiving the request.
                            panic!("fixture disconnect before response");
                        }
                        StatusCode::BAD_REQUEST
                    }
                }),
            );
        (Listener::start(app).await, ready, posts)
    }

    let (control, control_hits) = count("control").await;
    let (a, a_ready, a_posts) = worker("a").await;
    let (b, _, b_posts) = worker("b").await;
    let edge = Edge::start_with_text(
        reserve(),
        backend(&control),
        Some(backend(&a)),
        Some(backend(&b)),
        None,
        true,
    )
    .await;
    let model = async || {
        edge.get("/v1/models")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap()
    };
    assert_ne!(model().await, model().await, "both workers receive traffic");
    refused(edge.get("/health/ready").send().await.unwrap(), 404).await;
    let failed = edge
        .http1
        .post(format!("{}/v1/responses", edge.origin))
        .body("processed once")
        .send()
        .await
        .unwrap();
    refused(failed, 502).await;
    assert_eq!(a_posts.load(SeqCst) + b_posts.load(SeqCst), 1);

    a_ready.store(false, SeqCst);
    timeout(Duration::from_secs(12), async {
        while model().await != "b" || model().await != "b" {
            sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .expect("edge removes the unhealthy worker");
    a_ready.store(true, SeqCst);
    timeout(Duration::from_secs(8), async {
        while model().await != "a" {
            sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .expect("edge returns the recovered worker to rotation");
    assert_eq!(control_hits.load(SeqCst), 0);
}

#[tokio::test]
#[ignore = "requires RELAY_TEST_CADDY and disposable PostgreSQL via RELAY_TEST_PG_BIN"]
async fn edge_websocket_only_upgrades_responses_for_native_clients() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{
        WebSocketStream,
        tungstenite::{Message, protocol::Role},
    };

    let port = reserve();
    let site = origin(&port);
    let f = Fixture::setup_with_input_bound(&site, false, 32 * 1024).await;
    qualify(&f, &qualifier(&f).await, &f.a).await;
    let worker = Listener::start(
        inference::router(
            f.worker.clone(),
            &site,
            f.vault.clone(),
            OutboundPolicy::default(),
            inference::WorkerOptions {
                websocket_qualification: true,
                ..Default::default()
            },
        )
        .await
        .unwrap(),
    )
    .await;
    let (control, control_hits) = count("control").await;
    let edge =
        Edge::start_with_ws(port, backend(&control), Some(backend(&worker)), None, true).await;
    let handshake = |path| websocket_upgrade(&edge, path);
    for path in ["/v1/models", "/v1/messages", "/v1/Responses"] {
        refused(
            handshake(path).bearer_auth(&f.bearer).send().await.unwrap(),
            405,
        )
        .await;
    }
    for (header, value) in [
        ("origin", site.as_str()),
        ("cookie", COOKIE),
        ("sec-websocket-protocol", "fixture"),
        ("idempotency-key", "wrong-scope"),
    ] {
        refused(
            handshake("/v1/responses")
                .header(header, value)
                .bearer_auth(&f.bearer)
                .send()
                .await
                .unwrap(),
            405,
        )
        .await;
    }
    let no_key = handshake("/v1/responses").send().await.unwrap();
    assert_eq!(no_key.status(), StatusCode::UNAUTHORIZED);
    let with_query = handshake("/v1/responses?test=1")
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(with_query.status(), StatusCode::BAD_REQUEST);
    assert_eq!(control_hits.load(SeqCst), 0);
    assert_eq!(f.sends(), (1, 0), "only the supplier check has run");

    let upgraded = handshake("/v1/responses")
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(upgraded.status(), StatusCode::SWITCHING_PROTOCOLS);
    let mut socket =
        WebSocketStream::from_raw_socket(upgraded.upgrade().await.unwrap(), Role::Client, None)
            .await;
    let stream = StreamWriter::arm(&f.a, "text/event-stream");
    stream.write(response_event("in_progress", 0, Value::Null));
    stream.write(response_event("completed", 1, usage(3, 0, 2)));
    socket
        .send(Message::Text(
            json!({"type":"response.create","model":MODEL,"input":"Run",
                "max_output_tokens":8,"relay_idempotency_key":"behind-tls"})
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let next =
        |message: Message| serde_json::from_str::<Value>(message.to_text().unwrap()).unwrap();
    let first = next(
        tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
    );
    let final_event = next(
        tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
    );
    assert_eq!(first["type"], "response.created");
    assert_eq!(final_event["type"], "response.completed");
    assert_eq!(first["relay_request_id"], final_event["relay_request_id"]);
    let request = final_event["relay_request_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let receipt = super::text_late_cases::at_status(&f, request).await;
    assert_eq!(receipt["charge_micro_usd"], "19");
    assert_eq!(f.sends(), (2, 0));
    drop(socket);

    use yawc::{
        Options,
        frame::{Frame, OpCode},
    };
    f.a.provider.websocket.compression.store(true, SeqCst);
    websocket_fixture::qualify(&f, f.a.item, 1, "0 seconds", "10 minutes").await;
    let upgraded = handshake("/v1/responses")
        .bearer_auth(&f.bearer)
        .header("x-relay-responses-transport", "upstream")
        .header(
            "sec-websocket-extensions",
            "permessage-deflate; client_max_window_bits",
        )
        .send()
        .await
        .unwrap();
    assert_eq!(upgraded.status(), StatusCode::SWITCHING_PROTOCOLS);
    let extensions = upgraded.headers()["sec-websocket-extensions"]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(extensions.starts_with("permessage-deflate;"));
    assert!(extensions.contains("client_no_context_takeover"));
    assert!(extensions.contains("server_no_context_takeover"));
    let bytes = socket_bytes::BytesTransferred::default();
    let mut native = yawc::WebSocket::from_stream_with_extensions(
        bytes.wrap(upgraded.upgrade().await.unwrap()),
        yawc::Role::Client,
        Some(&extensions),
        Options::default()
            .with_low_latency_compression()
            .with_compression_threshold(4096),
    )
    .unwrap();
    let context = "Synthetic context. ".repeat(650);
    let mut parent = None;
    for operation in ["edge-native-first", "edge-native-next"] {
        let mut turn = json!({"type":"response.create","model":MODEL,
            "max_output_tokens":8,"stream_id":"native","relay_idempotency_key":operation});
        let first = parent.is_none();
        turn["input"] = if let Some(id) = parent.take() {
            turn["previous_response_id"] = id;
            json!("Follow up.")
        } else {
            json!(context)
        };
        let sent = bytes.written();
        let received = bytes.read();
        let request = turn.to_string();
        let json_len = request.len();
        native.send(Frame::text(request)).await.unwrap();
        let (created, done) = tokio::time::timeout(Duration::from_secs(5), async {
            let created = native.next_frame().await.unwrap();
            let done = native.next_frame().await.unwrap();
            (
                serde_json::from_slice::<Value>(created.payload()).unwrap(),
                serde_json::from_slice::<Value>(done.payload()).unwrap(),
            )
        })
        .await
        .unwrap();
        let written = bytes.written() - sent;
        let read = bytes.read() - received;
        assert_eq!(
            done["response"]["output"][0]["content"][0]["text"],
            "Synthetic reply. ".repeat(600)
        );
        assert!(read < done.to_string().len() / 4);
        if first {
            assert!(written < json_len / 4);
            println!(
                "edge client WS first turn: {json_len} JSON bytes → {written} frame bytes; reply: {} JSON bytes → {read} frame bytes (including created event)",
                done.to_string().len()
            );
        } else {
            assert_eq!(written, json_len + 8); // masked frame, two-byte length
            assert!(json_len < context.len() / 40);
            println!("edge client WS continuation: {json_len} JSON bytes, {written} frame bytes");
        }
        assert_eq!(created["type"], "response.created");
        assert_eq!(done["type"], "response.completed");
        assert_eq!(done["stream_id"], "native");
        assert_eq!(done["response"]["id"], created["response"]["id"]);
        assert!(
            done["response"]["id"]
                .as_str()
                .unwrap()
                .starts_with("resp_native_")
        );
        let request = done["relay_request_id"].as_str().unwrap().parse().unwrap();
        let receipt = super::text_late_cases::at_status(&f, request).await;
        assert_eq!(receipt["charge_micro_usd"], "32");
        assert_eq!(receipt["cached_tokens"], "14");
        parent = Some(done["response"]["id"].clone());
    }
    {
        let writes = f.a.provider.websocket.writes.lock().unwrap();
        assert_eq!(writes.len(), 2);
        assert_eq!(writes[0].0, writes[1].0);
        assert_eq!(writes[0].1["input"], context);
        assert_eq!(writes[1].1["input"], "Follow up.");
        assert_eq!(writes[1].1["previous_response_id"], "resp_native_0_0");
        println!(
            "supplier WS JSON: {} bytes → {} bytes on continuation",
            writes[0].1.to_string().len(),
            writes[1].1.to_string().len()
        );
    }
    let over_limit = json!({"type":"response.create","model":MODEL,"max_output_tokens":8,
        "input":"x".repeat(HOSTED_TEXT_BODY_BYTES)})
    .to_string();
    assert!(over_limit.len() > HOSTED_TEXT_BODY_BYTES);
    let written = bytes.written();
    native.send(Frame::text(over_limit)).await.unwrap();
    // The wire frame fits; the decoded message must still be rejected.
    let wire_bytes = bytes.written() - written;
    assert!((1..HOSTED_TEXT_BODY_BYTES).contains(&wire_bytes));
    let closed = tokio::time::timeout(Duration::from_secs(5), native.next_frame())
        .await
        .unwrap();
    if let Ok(frame) = closed {
        assert_eq!(frame.opcode(), OpCode::Close);
        assert_eq!(frame.close_code(), Some(yawc::close::CloseCode::Size));
    }
    assert_eq!(f.a.provider.websocket.writes.lock().unwrap().len(), 2);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_requests")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(rows, 3);
    assert_eq!(f.sends(), (2, 0), "no SSE fallback");
    assert_eq!(control_hits.load(SeqCst), 0);
}

#[tokio::test]
#[ignore = "requires an absolute RELAY_TEST_CADDY executable path"]
async fn edge_routes_only_offered_methods_and_keeps_request_material_out_of_logs() {
    let (mut control, control_hits) = count("control").await;
    let (mut text, text_hits) = count("text").await;
    let (transfers, transfer_hits) = count("transfers").await;
    let id = Uuid::new_v4();
    let status_path = format!("/api/hosted/v1/requests/{id}/status");
    let intake = format!("/api/hosted/v1/transfer/intake/{id}");
    let proxies = format!("/api/hosted/v1/transfer/proxies/{id}");
    const CACHE: &str = "/v1beta/cachedContents";
    const IMAGE_MODELS: &str = "/v1/images/models";
    const GENERATE_IMAGE: &str = "/v1/images/generations";
    const EDIT_IMAGE: &str = "/v1/images/edits";
    let cache = format!("{CACHE}/{id}");
    let cache_update = format!("{cache}?updateMask=ttl");
    let cache_page = format!("{CACHE}?pageSize=1");
    let off = Edge::start(reserve(), backend(&control), None, None).await;
    for path in [
        "/v1/models",
        IMAGE_MODELS,
        COPY_STATUS_PATH,
        &status_path,
        CACHE,
        &cache,
    ] {
        refused(off.get(path).send().await.unwrap(), 404).await;
    }
    const RESPONSES_COUNT: &str = "/v1/responses/input_tokens";
    const CHAT: &str = "/v1/chat/completions";
    const INTERACTIONS: &str = "/v1/interactions";
    const INTERACTIONS_BETA: &str = "/v1beta/interactions";
    const CLAUDE: &str = "/v1/messages";
    const CLAUDE_COUNT: &str = "/v1/messages/count_tokens";
    const GEMINI: &str = "/v1beta/models/fixture:generateContent";
    const GEMINI_SSE: &str = "/v1beta/models/fixture:streamGenerateContent?alt=sse";
    const GEMINI_COUNT: &str = "/v1beta/models/fixture:countTokens";
    for path in [
        "/v1/responses",
        RESPONSES_COUNT,
        CHAT,
        INTERACTIONS,
        INTERACTIONS_BETA,
        GENERATE_IMAGE,
        EDIT_IMAGE,
        CLAUDE,
        CLAUDE_COUNT,
        GEMINI,
        GEMINI_COUNT,
        CACHE,
        COPY_COMMIT_PATH,
        &intake,
        &proxies,
    ] {
        refused(
            off.http1
                .post(format!("{}{path}", off.origin))
                .send()
                .await
                .unwrap(),
            404,
        )
        .await;
    }
    assert_eq!(control_hits.load(SeqCst), 0);
    drop(off);

    let edge = Edge::start(
        reserve(),
        backend(&control),
        Some(backend(&text)),
        Some(backend(&transfers)),
    )
    .await;
    for (method, path, target) in [
        (Method::GET, "/", "control"),
        (Method::GET, "/docs", "control"),
        (Method::GET, "/status", "control"),
        (Method::GET, "/api/hosted/v1/public/status", "control"),
        (Method::GET, "/admin/connections", "control"),
        (Method::GET, PUBLIC_CONFIG, "control"),
        (Method::GET, "/v1/models", "text"),
        (Method::GET, IMAGE_MODELS, "text"),
        (Method::GET, "/v1/images/models?operation=edit", "text"),
        (Method::POST, GENERATE_IMAGE, "text"),
        (Method::POST, EDIT_IMAGE, "text"),
        (Method::GET, status_path.as_str(), "text"),
        (Method::POST, "/v1/responses", "text"),
        (Method::POST, RESPONSES_COUNT, "text"),
        (Method::POST, CHAT, "text"),
        (Method::POST, INTERACTIONS, "text"),
        (Method::POST, INTERACTIONS_BETA, "text"),
        (Method::POST, CLAUDE, "text"),
        (Method::POST, CLAUDE_COUNT, "text"),
        (Method::POST, GEMINI, "text"),
        (Method::POST, GEMINI_SSE, "text"),
        (Method::POST, GEMINI_COUNT, "text"),
        (Method::POST, CACHE, "text"),
        (Method::GET, cache_page.as_str(), "text"),
        (Method::GET, cache.as_str(), "text"),
        (Method::PATCH, cache_update.as_str(), "text"),
        (Method::DELETE, cache.as_str(), "text"),
        (Method::GET, COPY_STATUS_PATH, "transfers"),
        (Method::POST, COPY_COMMIT_PATH, "transfers"),
        (Method::POST, intake.as_str(), "transfers"),
        (Method::POST, proxies.as_str(), "transfers"),
    ] {
        let mut req = edge
            .http1
            .request(method.clone(), format!("{}{path}", edge.origin))
            .header("origin", &edge.origin)
            .header("cookie", COOKIE)
            .header("x-relay-csrf", CSRF)
            .header("forwarded", "host=foreign.invalid;proto=http")
            .header("x-forwarded-for", "192.0.2.1")
            .header("x-forwarded-host", "foreign.invalid")
            .header("x-forwarded-proto", "http")
            .header("x-forwarded-prefix", "/incorrect")
            .header("x-real-ip", "192.0.2.1");
        let claude = matches!(path, CLAUDE | CLAUDE_COUNT);
        let operation = matches!(path, GENERATE_IMAGE | EDIT_IMAGE)
            || (path.starts_with(CACHE) && method != Method::GET);
        let gemini = matches!(
            path,
            GEMINI | GEMINI_SSE | GEMINI_COUNT | INTERACTIONS | INTERACTIONS_BETA
        ) || path.starts_with(CACHE);
        req = if claude {
            req.header("x-api-key", CLAUDE_KEY)
        } else if gemini {
            req.header("x-goog-api-key", GEMINI_KEY)
        } else {
            req.bearer_auth(KEY)
        };
        if operation {
            req = req.header("idempotency-key", "fixture-cache-operation");
        }
        let size = if path == proxies {
            65_536
        } else if matches!(method, Method::POST | Method::PATCH) {
            3073
        } else {
            0
        };
        if size > 0 {
            req = req.body("x".repeat(size));
        }
        let reply = req.send().await.unwrap().error_for_status().unwrap();
        let browser_headers = target != "text";
        assert_eq!(reply.headers().contains_key("set-cookie"), browser_headers);
        let v: Value = reply.json().await.unwrap();
        assert_eq!(
            v,
            json!({"backend":target,"uri":path,"method":method.as_str(),"origin_preserved":true,
                "authorization_preserved":!(claude||gemini),"claude_key_preserved":claude,"gemini_key_preserved":gemini,
                "operation_preserved":operation,
                "forwarded_clean":true,"body_bytes":size,
                "cookie":browser_headers,"csrf":browser_headers})
        );
    }
    let callback = format!("{CALLBACK}?code={CODE}&state=fixture");
    let reply = edge
        .get(&callback)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(reply["uri"] == callback && reply["backend"] == "control");
    for (method, path) in [
        (Method::GET, "/setup/owner"),
        (Method::GET, "/setup/recovery"),
        (Method::POST, "/api/hosted/v1/setup/start"),
        (Method::GET, "/metrics"),
        (Method::GET, "/health/live"),
        (Method::GET, "/health/ready"),
        (Method::GET, "/status/internal"),
        (Method::GET, "/v1/responses"),
        (Method::GET, GENERATE_IMAGE),
        (Method::POST, IMAGE_MODELS),
        (Method::GET, EDIT_IMAGE),
        (Method::POST, "/v1/images/edits/other"),
        (Method::GET, RESPONSES_COUNT),
        (Method::GET, CLAUDE),
        (Method::GET, "/v1beta/models"),
        (Method::GET, CLAUDE_COUNT),
        (Method::GET, GEMINI_COUNT),
        (Method::POST, "/v1beta/models/fixture:counttokens"),
        (Method::POST, &cache),
        (Method::PATCH, CACHE),
        (Method::DELETE, CACHE),
        (Method::PUT, &cache),
        (Method::GET, "/v1beta/cachedContents/not-a-uuid"),
        (Method::DELETE, "/v1beta/cachedContents/not-a-uuid"),
        (Method::GET, CHAT),
        (Method::GET, INTERACTIONS),
        (Method::POST, "/v1/interactions/fixture/cancel"),
        (Method::POST, "/v1/Responses"),
        (Method::POST, "/v1/responses/other"),
        (Method::POST, "/api/hosted/v1/transfer/intake/not-a-uuid"),
        (Method::POST, "/api/hosted/v1/transfer/proxies/not-a-uuid"),
        (Method::GET, &proxies),
        (Method::GET, COPY_COMMIT_PATH),
        (Method::POST, &status_path),
    ] {
        refused(
            edge.http1
                .request(method, format!("{}{path}", edge.origin))
                .send()
                .await
                .unwrap(),
            404,
        )
        .await;
    }
    refused(
        edge.get(PUBLIC_CONFIG)
            .header(HOST, "localhost:1")
            .send()
            .await
            .unwrap(),
        421,
    )
    .await;
    refused(
        edge.get("/v1/models")
            .header(CONNECTION, "Upgrade")
            .header(UPGRADE, "websocket")
            .send()
            .await
            .unwrap(),
        405,
    )
    .await;
    for (path, size) in [(&intake, 3074), (&proxies, 65_537)] {
        refused(
            edge.http1
                .post(format!("{}{path}", edge.origin))
                .body("x".repeat(size))
                .send()
                .await
                .unwrap(),
            413,
        )
        .await;
    }
    assert_eq!(control_hits.load(SeqCst), 7);
    assert_eq!(text_hits.load(SeqCst), 21);
    assert_eq!(transfer_hits.load(SeqCst), 4);

    control.task.abort();
    assert!((&mut control.task).await.unwrap_err().is_cancelled());
    refused(
        edge.http1
            .post(format!("{}{callback}", edge.origin))
            .bearer_auth(KEY)
            .body(BODY)
            .send()
            .await
            .unwrap(),
        502,
    )
    .await;
    text.task.abort();
    assert!((&mut text.task).await.unwrap_err().is_cancelled());
    for (path, header, key) in [
        (CLAUDE, "x-api-key", CLAUDE_KEY),
        (GEMINI_SSE, "x-goog-api-key", GEMINI_KEY),
    ] {
        refused(
            edge.http1
                .post(format!("{}{path}", edge.origin))
                .header(header, key)
                .body(BODY)
                .send()
                .await
                .unwrap(),
            502,
        )
        .await;
    }
    let log = fs::read_to_string(&edge.log).unwrap();
    assert!(
        [CODE, KEY, CLAUDE_KEY, GEMINI_KEY, BODY, COOKIE, CSRF]
            .iter()
            .all(|canary| !log.contains(canary))
    );
}

async fn receipt(f: &Fixture, edge: &Edge, client: &Client, request: Uuid) -> Value {
    client
        .get(format!(
            "{}/api/hosted/v1/requests/{request}/status",
            edge.origin
        ))
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["data"]
        .clone()
}

#[tokio::test]
#[ignore = "requires RELAY_TEST_CADDY and disposable PostgreSQL via RELAY_TEST_PG_BIN"]
async fn edge_sse_flushes_before_terminal_and_cancels_without_replay() {
    let port = reserve();
    let f = Fixture::setup_at(&origin(&port), false).await;
    let (control, control_hits) = count("control").await;
    let edge = Edge::start(port, backend(&control), Some(backend(&f.server)), None).await;
    let submit = |client, operation| submit_at(&f, client, &edge.origin, operation);
    let blocked = submit(&edge.http1, "edge-no-upgrade")
        .header(CONNECTION, "Upgrade")
        .header(UPGRADE, "websocket")
        .send()
        .await
        .unwrap();
    refused(blocked, 405).await;
    let blocked = edge
        .http1
        .post(format!("{}/v1/chat/completions", edge.origin))
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), 400);
    assert_eq!(
        blocked.json::<Value>().await.unwrap()["error"]["code"],
        "relay_invalid_request"
    );
    let listing = edge
        .get("/v1/models")
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(listing["data"], json!([published_text_model(MODEL, 1000)]));
    assert_eq!(f.sends(), (0, 0));

    let qualifier = qualifier(&f).await;
    qualify(&f, &qualifier, &f.a).await;
    let start = response_event("in_progress", 0, Value::Null);
    let first = delta(1);
    let end = response_event("completed", 2, usage(1000, 100, 20));
    for (client, version, op) in [
        (&edge.http1, Version::HTTP_11, "edge-sse-h1"),
        (&edge.http2, Version::HTTP_2, "edge-sse-h2"),
    ] {
        let writer = StreamWriter::arm(&f.a, "text/event-stream");
        writer.write(start.clone());
        let mut reply = submit(client, op).send().await.unwrap();
        assert_eq!((reply.status(), reply.version()), (StatusCode::OK, version));
        assert_eq!(reply.headers()["content-type"], "text/event-stream");
        let id = request_id(&reply);
        read_prefix(&mut reply, &start).await;
        writer.write(first.clone());
        read_prefix(&mut reply, &first).await;
        assert_eq!(
            receipt(&f, &edge, client, id).await["execution"],
            "dispatched"
        );
        writer.write(end.clone());
        assert_eq!(reply.bytes().await.unwrap(), end);
        verify_receipt(&f.admin, id, f.a.item, 2840, 2300, "1900").await;
    }
    assert_eq!(f.sends(), (3, 0));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 2 * 2840, 5).await;

    for (client, source, op) in [
        (&edge.http1, &f.a, "edge-cancel-h1"),
        (&edge.http2, &f.b, "edge-cancel-h2"),
    ] {
        if source.id == f.b.id {
            qualify(&f, &qualifier, source).await;
        }
        let writer = StreamWriter::arm(source, "text/event-stream");
        writer.write(start.clone());
        writer.write(first.clone());
        let mut reply = submit(client, op).send().await.unwrap();
        let id = request_id(&reply);
        read_prefix(&mut reply, &[start.as_ref(), &first].concat()).await;
        drop(reply);
        writer.cancelled().await;
        wait_for_diagnostic(&f, id, "hosted_delivery_closed").await;
        let pending = submit(client, op).send().await.unwrap();
        assert_eq!(pending.status(), 409);
        assert_eq!(request_id(&pending), id);
        assert_eq!(pending.headers()["x-should-retry"], "false");
        assert_eq!(
            pending.json::<Value>().await.unwrap()["error"]["code"],
            "relay_request_in_progress"
        );
        assert!(receipt(&f, &edge, client, id).await["charge_micro_usd"].is_null());
    }
    assert_eq!(f.sends(), (4, 2));
    let held = 2 * 3500; // Two disconnected streams, one reservation each; neither has terminal usage.
    payment::assert_wallet_with_holds(&f.admin, f.space, CREDIT - 2 * 2840 - held, held, 7).await;
    assert_eq!(control_hits.load(SeqCst), 0);
}
