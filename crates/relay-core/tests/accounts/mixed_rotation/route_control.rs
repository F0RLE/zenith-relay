//! Sequential loopback control, not a throughput or live-provider test.
use super::*;
use std::time::Instant;

const WARM: usize = 32;
const ACCOUNT: &str = "control-account";
const API: &str = "control-api";

type HttpPeers = Arc<Mutex<BTreeSet<SocketAddr>>>;

// A non-streaming client may still receive the account's assembled SSE result.
const MIXED_STREAM: [&str; 2] = [
    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n",
    concat!(
        "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",",
        "\"output\":[{\"type\":\"message\",\"role\":\"assistant\",",
        "\"content\":[{\"type\":\"output_text\",\"text\":\"ok\"}]}],",
        "\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n"
    ),
];

async fn control_http(
    State(mut state): State<UpstreamState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    axum::Extension(peers): axum::Extension<HttpPeers>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response<Body> {
    peers.lock().unwrap().insert(peer);
    let value: Value = serde_json::from_slice(&body).unwrap();
    let reply = if value["stream"] == true {
        Reply::Stream(MIXED_STREAM.map(StreamChunk::Data).into())
    } else {
        let event: Value =
            serde_json::from_str(MIXED_STREAM[1].strip_prefix("data: ").unwrap()).unwrap();
        Reply::Json(StatusCode::OK, event["response"].clone())
    };
    state.replies.lock().unwrap().push_back(reply);
    state.delay = Duration::from_millis(2);
    upstream(State(state), headers, uri, body).await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Json,
    Sse,
    WebSocket,
    Continuation,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "local route control, one cold and 32 warm starts per route"]
async fn desktop_routes() {
    let _guard = LOCAL_SOCKET_LOAD_LOCK.lock().await;
    for candidate in [ACCOUNT, API] {
        for proxied in [false, true] {
            for mode in [Mode::Json, Mode::Sse, Mode::WebSocket, Mode::Continuation] {
                run(candidate, proxied, mode).await;
            }
        }
    }
}

async fn run(candidate: &str, proxied: bool, mode: Mode) {
    // In proxy mode the second listener terminates the HTTP proxy request.
    // The actual origin must see neither a POST nor a WebSocket upgrade.
    let peers = HttpPeers::default();
    let route = post(control_http).layer(axum::Extension(peers.clone()));
    let (origin, direct, direct_ws) = mixed_upstream_with(route.clone()).await;
    let (proxy, via, via_ws) = mixed_upstream_with(route).await;
    let proxy_url = proxied.then(|| proxy.base_url.clone());
    let mut accounts = Vec::new();
    let mut sources = Vec::new();
    if candidate == ACCOUNT {
        let mut member = account(ACCOUNT, "fixture", &origin, 100);
        member.proxy = proxy_url.map(|url| zenith_relay_core::ProxyConfig::parse(&url).unwrap());
        accounts.push(member);
    } else {
        let mut member = source(API, &origin, "synthetic-key", 10);
        member.source.proxy_url = proxy_url;
        sources.push(member);
    }
    let (gateway, events, _, _) = spawn_mixed_gateway(
        sources,
        accounts,
        vec![mixed_key(None, None)],
        ready_authority(ACCOUNT, "synthetic-access").await,
        refresh_adapter(),
        Arc::new(PersistenceAdapter::default()),
    )
    .await;
    let runtime = gateway.runtime.as_ref().unwrap();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let url = format!("{}/v1/responses", gateway.base_url);
    let websocket = matches!(mode, Mode::WebSocket | Mode::Continuation);
    let mut socket = None;
    let mut samples = Vec::new();
    let mut ids = BTreeSet::new();
    let (http, ws, idle, idle_ws) = if proxied {
        (&via, &via_ws, &direct, &direct_ws)
    } else {
        (&direct, &direct_ws, &via, &via_ws)
    };
    for n in 0..=WARM {
        let tag = format!("op:{n:08}");
        let mut request = json!({"model":MODEL,"input":tag,"max_output_tokens":16});
        let timing = if websocket {
            request["type"] = "response.create".into();
            if mode == Mode::Continuation && n > 0 {
                request["previous_response_id"] = fixture_response_id("ws-response", n - 1).into();
            }
            if socket.is_none() {
                let upgrade = client
                    .get(&url)
                    .bearer_auth(LOCAL_KEY)
                    .upgrade()
                    .send()
                    .await
                    .unwrap();
                socket = Some(upgrade.into_websocket().await.unwrap());
            }
            turn(socket.as_mut().unwrap(), request, n).await
        } else {
            request["stream"] = (mode == Mode::Sse).into();
            let post = client.post(&url).bearer_auth(LOCAL_KEY).json(&request);
            deliver(post, mode).await
        };
        samples.push(timing);
        tokio::time::timeout(Duration::from_secs(2), async {
            while events.lock().unwrap().len() <= n
                || runtime
                    .candidate_runtime_order()
                    .iter()
                    .any(|c| c.in_flight != 0)
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("missing accounting or retained lease");
        // Only one operation is in flight. Join it before starting the next.
        let journal = events.lock().unwrap();
        assert_eq!(journal.len(), n + 1);
        let record = &journal[n];
        assert!(record.success && ids.insert(record.request_id.clone()));
        assert_eq!(record.candidate_id.as_deref(), Some(candidate));
        assert_eq!(record.account_id.is_some(), candidate == ACCOUNT);
        assert_eq!(record.total_tokens, Some(if websocket { 16 } else { 2 }));
        let posts = http.requests.lock().unwrap();
        let turns = ws.requests.lock().unwrap();
        assert_eq!(posts.len(), if websocket { 0 } else { n + 1 });
        assert_eq!(turns.len(), if websocket { n + 1 } else { 0 });
        let body = if websocket { &turns[n] } else { &posts[n].body };
        assert!(body["input"].to_string().contains(&tag));
        if mode == Mode::Continuation && n > 0 {
            assert_eq!(
                body["previous_response_id"],
                fixture_response_id("ws-response", n - 1)
            );
        } else {
            assert!(body.get("previous_response_id").is_none());
        }
    }
    assert!(idle.requests.lock().unwrap().is_empty());
    assert!(idle_ws.headers.lock().unwrap().is_empty());
    let attempts = usage_observations::physical_attempts(&events.lock().unwrap()).len();
    assert_eq!(attempts, WARM + 1);
    let upgrades = ws.headers.lock().unwrap().len();
    assert_eq!(upgrades > 0, websocket);
    if mode == Mode::Continuation {
        assert_eq!(upgrades, 1);
    }
    let quantiles = |mut times: Vec<u128>| {
        times.sort_unstable();
        [50, 95, 99].map(|p| times[(p * times.len()).div_ceil(100) - 1])
    };
    let streams = http
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.body["stream"] == true)
        .count();
    let via_sse = mode == Mode::Sse || (mode == Mode::Json && candidate == ACCOUNT);
    assert_eq!(streams, if via_sse { WARM + 1 } else { 0 });
    println!(
        "desktop candidate={candidate} proxy={proxied} mode={mode:?} starts={} ok={} \
         attempts={attempts} sends={} http_peers={} upstream_sse={streams} upgrades={upgrades} \
         cold_useful_end_us={:?} warm={WARM} useful_us={:?} end_us={:?}",
        samples.len(),
        ids.len(),
        http.requests.lock().unwrap().len() + ws.requests.lock().unwrap().len(),
        peers.lock().unwrap().len(),
        samples[0],
        quantiles(samples[1..].iter().map(|s| s.0).collect()),
        quantiles(samples[1..].iter().map(|s| s.1).collect()),
    );
}

async fn turn(socket: &mut reqwest_websocket::WebSocket, request: Value, n: usize) -> (u128, u128) {
    let message = ClientWsMessage::Text(request.to_string());
    let start = Instant::now();
    socket.send(message).await.unwrap();
    let delta = receive_websocket_json(socket).await;
    let useful = start.elapsed().as_micros();
    assert_eq!(delta["type"], "response.output_text.delta");
    assert_eq!(delta["delta"], "hello");
    let terminal = receive_websocket_json(socket).await;
    let end = start.elapsed().as_micros();
    assert_eq!(terminal["type"], "response.completed");
    let response = &terminal["response"];
    assert_eq!(response["status"], "completed");
    assert_eq!(response["id"], fixture_response_id("ws-response", n));
    assert_eq!(response["usage"]["total_tokens"], 16);
    (useful, end)
}

async fn deliver(post: reqwest::RequestBuilder, mode: Mode) -> (u128, u128) {
    let start = Instant::now();
    let mut response = post.send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    if mode == Mode::Json {
        let bytes = response.bytes().await.unwrap();
        let end = start.elapsed().as_micros();
        let reply: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reply["status"], "completed");
        assert_eq!(reply["output"][0]["content"][0]["text"], "ok");
        assert_eq!(reply["usage"]["total_tokens"], 2);
        return (end, end);
    }
    let mut bytes = Vec::new();
    let mut useful = None;
    while let Some(chunk) = response.chunk().await.unwrap() {
        let at = start.elapsed().as_micros();
        bytes.extend_from_slice(&chunk);
        if useful.is_none() && bytes.starts_with(MIXED_STREAM[0].as_bytes()) {
            useful = Some(at);
        }
    }
    let end = start.elapsed().as_micros();
    // Match the entire stream: the first frame must be the expected useful
    // delta, followed by completed usage, with no partial suffix.
    assert!(
        bytes == MIXED_STREAM.concat().as_bytes(),
        "invalid SSE reply"
    );
    (useful.unwrap(), end)
}
