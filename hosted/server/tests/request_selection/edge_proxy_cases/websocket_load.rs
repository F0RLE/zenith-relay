use super::{super::workspace_dispatch_cases, *};
use futures_util::{SinkExt, future::join_all};
use std::sync::LazyLock;
use tokio::time::{Instant, sleep, timeout, timeout_at};
use yawc::{
    DeflatePool, Options, Role, WebSocket,
    frame::{Frame, OpCode},
};

const WORKSPACES: usize = 10;
const PER_WORKSPACE: usize = 100;
const CONNECTIONS: usize = WORKSPACES * PER_WORKSPACE;
const RECONNECTS: usize = 64;
const IDLE_SAMPLE: Duration = Duration::from_secs(43);
const WAIT: Duration = Duration::from_secs(8);
static COMPRESSION: LazyLock<DeflatePool> = LazyLock::new(|| DeflatePool::new(8));

type Socket = WebSocket<reqwest::Upgraded>;

struct Session {
    workspace: usize,
    parent: String,
    socket: Socket,
}

async fn connect(edge: &Edge, bearer: &str) -> Result<Socket, Duration> {
    let response = websocket_upgrade(edge, "/v1/responses")
        .bearer_auth(bearer)
        .header("x-relay-responses-transport", "upstream")
        .header("sec-websocket-extensions", "permessage-deflate")
        .send()
        .await
        .unwrap();
    if response.status() == 429 {
        assert!(!response.headers().contains_key("x-should-retry"));
        assert!(!response.headers().contains_key("x-request-id"));
        assert_eq!(response.headers()["retry-after"], "1");
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"]["code"],
            "relay_capacity"
        );
        return Err(Duration::from_secs(1));
    }
    assert_eq!(response.status(), 101);
    let extension = response.headers()["sec-websocket-extensions"]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(extension.contains("client_no_context_takeover"));
    assert!(extension.contains("server_no_context_takeover"));
    Ok(WebSocket::from_stream_with_extensions(
        response.upgrade().await.unwrap(),
        Role::Client,
        Some(&extension),
        Options::default()
            .with_low_latency_compression()
            .with_deflate_pool(COMPRESSION.clone())
            .with_compression_threshold(4096),
    )
    .unwrap())
}

async fn send(socket: &mut Socket, op: &str, input: &str, parent: Option<&str>) {
    let mut turn = json!({
        "type":"response.create","model":MODEL,"input":input,
        "max_output_tokens":8,"relay_idempotency_key":op,"stream_id":"main"
    });
    if let Some(parent) = parent {
        turn["previous_response_id"] = json!(parent);
    }
    socket.send(Frame::text(turn.to_string())).await.unwrap();
}

async fn event(socket: &mut Socket, kind: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let frame = socket.next_frame().await.unwrap();
            match frame.opcode() {
                OpCode::Ping => socket.flush().await.unwrap(),
                OpCode::Pong => (),
                OpCode::Text => {
                    let v: Value = serde_json::from_slice(frame.payload()).unwrap();
                    assert_eq!(v["type"], kind, "{v}");
                    return v;
                }
                opcode => panic!("unexpected frame: {opcode:?}"),
            }
        }
    })
    .await
    .unwrap()
}

async fn complete(socket: &mut Socket) -> String {
    let done = event(socket, "response.completed").await;
    assert!(done["relay_request_id"].is_string());
    done["response"]["id"].as_str().unwrap().to_owned()
}

async fn idle(socket: &mut Socket, until: Instant) -> usize {
    let mut pings = 0;
    while let Ok(frame) = timeout_at(until, socket.next_frame()).await {
        let frame = frame.expect("socket closed during the idle sample");
        assert_eq!(frame.opcode(), OpCode::Ping);
        socket.flush().await.unwrap();
        pings += 1;
    }
    pings
}

struct Metrics {
    open: usize,
    limit: usize,
    busy: usize,
    active: usize,
}

async fn metrics(f: &Fixture, worker: &str) -> Metrics {
    let body = f
        .http
        .get(format!("{worker}/metrics"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    let metric = |name| {
        body.lines()
            .find_map(|line| {
                let (key, value) = line.split_once(' ')?;
                (key == name).then(|| value.parse::<usize>().unwrap())
            })
            .unwrap_or_else(|| panic!("missing metric {name}"))
    };
    assert_eq!(metric("relay_hosted_websocket_bridge_history_bytes"), 0);
    Metrics {
        open: metric("relay_hosted_websocket_connections"),
        limit: metric("relay_hosted_websocket_connection_limit"),
        busy: metric("relay_hosted_websocket_upgrade_busy_total"),
        active: metric("relay_hosted_text_requests_active"),
    }
}

fn live(f: &Fixture) -> usize {
    f.a.provider.websocket.live.load(SeqCst) + f.b.provider.websocket.live.load(SeqCst)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load test: requires RELAY_TEST_CADDY and disposable PostgreSQL via RELAY_TEST_PG_BIN"]
async fn hosted_websocket_capacity_1000_with_caddy() {
    let port = reserve();
    let site = origin(&port);
    let f = Fixture::setup_with_input_bound(&site, false, 32 * 1024).await;
    let q = qualifier(&f).await;
    for source in [&f.a, &f.b] {
        qualify(&f, &q, source).await;
        source.provider.websocket.compression.store(true, SeqCst);
    }
    let qualified_sends = f.sends();
    let mut keys = vec![f.bearer.clone()];
    let mut workspaces = vec![f.space];
    for n in 1..WORKSPACES {
        let (id, key) =
            workspace_dispatch_cases::fund_workspace(&f, &format!("socket-load-{n}")).await;
        workspaces.push(id);
        keys.push(key);
    }
    for (i, workspace) in workspaces.into_iter().enumerate() {
        let source = if i == 0 { &f.a } else { &f.b };
        websocket_fixture::qualify_workspace(
            &f,
            source.item,
            workspace,
            1,
            "0 seconds",
            "25 minutes",
        )
        .await;
    }
    let example = include_str!("../../../config.example.toml");
    let limits = example
        .lines()
        .find(|line| line.starts_with("# text_websocket_limits ="))
        .unwrap();
    let config = example
        .replace(ORIGIN, &site)
        .replace("[server]", "[server]\ntext_websocket_qualification = true")
        .replace(
            limits,
            &format!(
                "text_websocket_limits = {{ per_worker = {CONNECTIONS}, per_workspace = {PER_WORKSPACE} }}"
            ),
        );
    let (worker, url) = workspace_dispatch_cases::start_text_worker(&f, &config).await;
    let worker_url = url.strip_suffix("/v1/responses").unwrap();
    let worker_port = reqwest::Url::parse(worker_url).unwrap().port().unwrap();
    let (control, _) = count("control").await;
    let edge = Edge::start_with_ws(port, backend(&control), Some(worker_port), None, true).await;
    assert_eq!(edge.get("/metrics").send().await.unwrap().status(), 404);
    assert_eq!(metrics(&f, worker_url).await.limit, CONNECTIONS);
    println!(
        "socket capacity baseline: worker_pid={} edge_pid={}",
        worker.0.id(),
        edge.pid()
    );
    sleep(Duration::from_secs(3)).await;

    let started = Instant::now();
    let context = "Synthetic context. ".repeat(650);
    let mut sessions = Vec::new();
    let mut timings = Vec::new();
    for index in 0..CONNECTIONS {
        let workspace = index % WORKSPACES;
        let start = Instant::now();
        let mut socket = connect(&edge, &keys[workspace]).await.unwrap();
        send(&mut socket, &format!("prime-{index}"), &context, None).await;
        event(&mut socket, "response.created").await;
        let parent = complete(&mut socket).await;
        timings.push(start.elapsed());
        sessions.push(Session {
            workspace,
            parent,
            socket,
        });
    }
    assert_eq!(live(&f), CONNECTIONS);
    let counts = metrics(&f, worker_url).await;
    assert_eq!(
        (counts.open, counts.active, counts.busy),
        (CONNECTIONS, 0, 0)
    );
    timings.sort_unstable();
    println!(
        "socket capacity primed: {} live pairs in {:?}; upgrade plus first turn p95 {:?}",
        sessions.len(),
        started.elapsed(),
        timings[(timings.len() * 95).div_ceil(100) - 1]
    );

    let supplier_pings = || {
        f.a.provider.websocket.idle_pings.load(SeqCst)
            + f.b.provider.websocket.idle_pings.load(SeqCst)
    };
    let before = supplier_pings();
    let until = Instant::now() + IDLE_SAMPLE;
    let pings = join_all(
        sessions
            .iter_mut()
            .map(|session| idle(&mut session.socket, until)),
    )
    .await;
    assert!(pings.iter().all(|pings| *pings >= 2));
    assert!(supplier_pings() - before >= 2 * CONNECTIONS);
    assert_eq!(live(&f), CONNECTIONS);
    println!(
        "socket capacity idle: {} live pairs after {}s; {} downstream and {} upstream pings",
        sessions.len(),
        IDLE_SAMPLE.as_secs(),
        pings.iter().sum::<usize>(),
        supplier_pings() - before
    );

    let [a, b, ..] = sessions.as_mut_slice() else {
        unreachable!()
    };
    let gates = [&f.a, &f.b].map(|source| {
        let gate = Arc::new(ReplyGate::default());
        *source.provider.reply_gate.lock().unwrap() = Some(gate.clone());
        gate
    });
    for (i, session) in [a, b].into_iter().enumerate() {
        send(
            &mut session.socket,
            &format!("active-{i}"),
            "Next.",
            Some(&session.parent),
        )
        .await;
        event(&mut session.socket, "response.created").await;
        timeout(WAIT, gates[i].entered.notified()).await.unwrap();
    }
    let counts = metrics(&f, worker_url).await;
    assert_eq!((counts.open, counts.active), (CONNECTIONS, 2));
    let refusals = join_all((0..RECONNECTS).map(|i| connect(&edge, &keys[i % WORKSPACES]))).await;
    assert!(refusals.iter().all(Result::is_err));
    let counts = metrics(&f, worker_url).await;
    assert_eq!(counts.busy, RECONNECTS);
    for (i, gate) in gates.iter().enumerate() {
        gate.release.notify_one();
        sessions[i].parent = complete(&mut sessions[i].socket).await;
    }
    println!(
        "socket capacity saturated: 2 active turns, {} upgrade refusals",
        counts.busy
    );

    let closed: Vec<_> = sessions
        .split_off(CONNECTIONS - RECONNECTS)
        .into_iter()
        .map(|session| (session.workspace, session.parent))
        .collect();
    timeout(WAIT, async {
        while live(&f) != CONNECTIONS - RECONNECTS
            || metrics(&f, worker_url).await.open != CONNECTIONS - RECONNECTS
        {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();

    let reconnect_started = Instant::now();
    let retries = AtomicUsize::new(0);
    let reopened = join_all(closed.iter().enumerate().map(|(i, (workspace, _))| {
        let (edge, key, retries) = (&edge, &keys[*workspace], &retries);
        async move {
            for _ in 0..5 {
                match connect(edge, key).await {
                    Ok(socket) => return socket,
                    Err(after) => {
                        retries.fetch_add(1, SeqCst);
                        sleep(after + Duration::from_millis(i as u64 * 7)).await;
                    }
                }
            }
            panic!("could not recover a connection slot");
        }
    }))
    .await;
    for (i, (mut socket, (workspace, parent))) in reopened.into_iter().zip(closed).enumerate() {
        if i == 0 {
            send(&mut socket, "orphan", "Next.", Some(&parent)).await;
            let refusal = event(&mut socket, "error").await;
            assert_eq!(refusal["error"]["code"], "previous_response_not_found");
            assert!(refusal["relay_request_id"].is_null());
        }
        send(&mut socket, &format!("reopened-{i}"), &context, None).await;
        event(&mut socket, "response.created").await;
        let parent = complete(&mut socket).await;
        sessions.push(Session {
            workspace,
            parent,
            socket,
        });
    }
    let counts = metrics(&f, worker_url).await;
    assert_eq!(
        (counts.open, counts.active, live(&f)),
        (CONNECTIONS, 0, CONNECTIONS)
    );
    assert_eq!(counts.busy, RECONNECTS + retries.load(SeqCst));
    for source in [&f.a, &f.b] {
        let writes = source.provider.websocket.writes.lock().unwrap();
        assert_eq!(
            writes
                .iter()
                .filter(|(_, request)| request["previous_response_id"].is_string())
                .count(),
            1
        );
    }
    let upgrades =
        f.a.provider.websocket.upgraded.load(SeqCst) + f.b.provider.websocket.upgraded.load(SeqCst);
    assert_eq!(upgrades, CONNECTIONS + RECONNECTS);
    assert_eq!(f.sends(), qualified_sends);
    let (rows, closed_rows): (i64, i64) =
        sqlx::query_as("SELECT count(*),count(closed_at) FROM relay_hosted.text_requests")
            .fetch_one(&f.admin)
            .await
            .unwrap();
    assert_eq!(rows, (CONNECTIONS + 2 + RECONNECTS) as i64);
    assert_eq!(closed_rows, rows);
    println!(
        "socket capacity reconnected: {RECONNECTS} replacements in {:?}, {} backoffs, {closed_rows} settled turns",
        reconnect_started.elapsed(),
        retries.load(SeqCst)
    );
    drop(sessions);
    timeout(WAIT, async {
        while live(&f) != 0 || metrics(&f, worker_url).await.open != 0 {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
}
