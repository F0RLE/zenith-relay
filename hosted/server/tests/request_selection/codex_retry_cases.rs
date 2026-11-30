use crate::{
    CREDIT, Fixture, Listener, MODEL, SeqCst, inference, payment,
    support::fixture_files,
    text_stream_fixture::{delta, event, qualifier, qualify, response_event, usage},
    websocket_fixture::handshake,
};
use axum::{
    body::{Body, to_bytes},
    extract::{
        FromRequestParts, Request, State,
        ws::{Message as ClientMessage, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize},
    },
    time::Duration,
};
use tokio::{process::Command, time::timeout};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, handshake::client::Request as Handshake},
};
use zenith_relay_hosted::outbound::OutboundPolicy;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Case {
    RawHttp,
    CompleteWs,
    FallbackBeforeSend,
    BeforeTextWs,
    AfterTextWs,
    AfterTextHttp,
    LostTerminalWs,
    LostTerminalHttp,
    LostTerminalHttpNoRetry,
}

impl Case {
    fn websocket(self) -> bool {
        matches!(
            self,
            Self::CompleteWs
                | Self::FallbackBeforeSend
                | Self::BeforeTextWs
                | Self::AfterTextWs
                | Self::LostTerminalWs
        )
    }

    fn lose_terminal(self) -> bool {
        matches!(
            self,
            Self::LostTerminalWs | Self::LostTerminalHttp | Self::LostTerminalHttpNoRetry
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Attempt {
    ws: bool,
    output_limit: bool,
    operation: bool,
}

struct Probe {
    case: Case,
    upstream: Handshake,
    upgrades: AtomicUsize,
    lost_terminals: AtomicUsize,
    first_ws_delta: AtomicBool,
    raw_status: AtomicUsize,
    unexpected: AtomicUsize,
    attempts: Mutex<Vec<Attempt>>,
}

struct SupplierScript {
    case: Case,
    first: Arc<AtomicBool>,
}

impl SupplierScript {
    fn reply(&self) -> Response {
        let first = self.first.swap(false, SeqCst);
        let mut sse = response_event("in_progress", 0, Value::Null).to_vec();
        if !first || self.case != Case::BeforeTextWs {
            let mut item = json!({"id":"msg_fixture","type":"message","role":"assistant",
                "status":"in_progress","content":[]});
            sse.extend(event(
                "response.output_item.added",
                1,
                json!({"output_index":0,"item":item}),
            ));
            sse.extend(delta(2));
            if !first || !matches!(self.case, Case::AfterTextWs | Case::AfterTextHttp) {
                item["status"] = json!("completed");
                item["content"] = json!([{"type":"output_text","text":"OK ✓","annotations":[]}]);
                sse.extend(event(
                    "response.output_item.done",
                    3,
                    json!({"output_index":0,"item":item}),
                ));
                let mut counts = usage(6, 2, 2);
                counts["output_tokens_details"] = json!({"reasoning_tokens":0});
                sse.extend(response_event("completed", 4, counts));
            }
        }
        ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
    }
}

impl Probe {
    fn turn(&self, original: &Value, ws: bool, operation: bool) -> bool {
        assert_eq!(original["model"], MODEL);
        let mut attempts = self.attempts.lock().unwrap();
        attempts.push(Attempt {
            ws,
            output_limit: original.get("max_output_tokens").is_some(),
            operation,
        });
        attempts.len() == 1
    }
}

fn supported_turn(original: &Value, ws: bool) -> Value {
    // Adapt only the synthetic text turn, not its operation identity.
    let mut body = json!({"model":MODEL,"input":"Synthetic turn.","max_output_tokens":100});
    if ws {
        body["type"] = json!("response.create");
        if let Some(op) = original.get("relay_idempotency_key") {
            body["relay_idempotency_key"] = op.clone();
        }
    } else {
        body["stream"] = json!(true);
    }
    body
}

async fn edge(State(probe): State<Arc<Probe>>, request: Request, next: Next) -> Response {
    if request.uri().scheme().is_some()
        || request.uri().path_and_query().map(|path| path.as_str()) != Some("/v1/responses")
        || request.headers().get(header::AUTHORIZATION)
            != probe.upstream.headers().get(header::AUTHORIZATION)
    {
        probe.unexpected.fetch_add(1, SeqCst);
        return StatusCode::NOT_FOUND.into_response();
    }
    let (mut parts, body) = request.into_parts();
    match parts.method {
        Method::GET => {
            probe.upgrades.fetch_add(1, SeqCst);
            if probe.case == Case::FallbackBeforeSend {
                return StatusCode::UPGRADE_REQUIRED.into_response();
            }
            let idempotency_header = parts.headers.get("idempotency-key").cloned();
            match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
                Ok(upgrade) => upgrade
                    .max_message_size(256 * 1024)
                    .on_upgrade(move |socket| bridge(socket, probe, idempotency_header)),
                Err(error) => error.into_response(),
            }
        }
        Method::POST => {
            let bytes = to_bytes(body, 256 * 1024).await.unwrap();
            let input: Value = serde_json::from_slice(&bytes).unwrap();
            let first = probe.turn(&input, false, parts.headers.contains_key("idempotency-key"));
            let bytes = if probe.case == Case::RawHttp {
                bytes
            } else {
                parts.headers.remove(header::CONTENT_LENGTH);
                serde_json::to_vec(&supported_turn(&input, false))
                    .unwrap()
                    .into()
            };
            let response = next
                .run(Request::from_parts(parts, Body::from(bytes)))
                .await;
            if probe.case == Case::RawHttp {
                probe
                    .raw_status
                    .store(response.status().as_u16().into(), SeqCst);
            }
            if first && probe.case.lose_terminal() && response.status() == StatusCode::OK {
                let (mut parts, body) = response.into_parts();
                let frames = to_bytes(body, 8192).await.unwrap();
                let text = std::str::from_utf8(&frames).unwrap();
                if let Some(end) = text.find("event: response.completed") {
                    probe.lost_terminals.fetch_add(1, SeqCst);
                    parts.headers.remove(header::CONTENT_LENGTH);
                    return Response::from_parts(parts, Body::from(frames.slice(..end)));
                }
                return Response::from_parts(parts, Body::from(frames));
            }
            response
        }
        _ => {
            probe.unexpected.fetch_add(1, SeqCst);
            StatusCode::METHOD_NOT_ALLOWED.into_response()
        }
    }
}

async fn bridge(mut client: WebSocket, probe: Arc<Probe>, idempotency_header: Option<HeaderValue>) {
    let mut relay = None;
    while let Some(Ok(ClientMessage::Text(raw))) = client.recv().await {
        let input: Value = serde_json::from_str(raw.as_str()).unwrap();
        assert_eq!(input["type"], "response.create");
        if input["generate"] == false {
            // Codex's prewarm is not the paid request under test.
            let warm = json!({"type":"response.completed","response":{"id":"resp_fixture_warmup",
                "status":"completed","output":[]}});
            client
                .send(ClientMessage::Text(warm.to_string().into()))
                .await
                .unwrap();
            continue;
        }
        let first = probe.turn(
            &input,
            true,
            idempotency_header.is_some() || input.get("relay_idempotency_key").is_some(),
        );
        if relay.is_none() {
            let mut request = probe.upstream.clone();
            if let Some(header) = &idempotency_header {
                request
                    .headers_mut()
                    .insert("idempotency-key", header.clone());
            }
            relay = Some(connect_async(request).await.unwrap().0);
        }
        let relay = relay.as_mut().unwrap();
        let body = supported_turn(&input, true);
        relay
            .send(Message::Text(body.to_string().into()))
            .await
            .unwrap();
        loop {
            let Some(Ok(Message::Text(text))) = relay.next().await else {
                return;
            };
            let reply: Value = serde_json::from_str(text.as_str()).unwrap();
            let kind = reply["type"].as_str().unwrap();
            if first && probe.case.lose_terminal() && kind == "response.completed" {
                // The terminal has left Hosted, so its debit is already committed.
                probe.lost_terminals.fetch_add(1, SeqCst);
                let _ = client.send(ClientMessage::Close(None)).await;
                return;
            }
            if client
                .send(ClientMessage::Text(text.to_string().into()))
                .await
                .is_err()
            {
                return;
            }
            if first && kind == "response.output_text.delta" {
                probe.first_ws_delta.store(true, SeqCst);
            }
            if matches!(
                kind,
                "error" | "response.completed" | "response.incomplete" | "response.failed"
            ) {
                break;
            }
        }
    }
}

async fn codex(
    bin: &Path,
    url: &str,
    bearer: &str,
    ws: bool,
    stream_retries: u32,
) -> (bool, Vec<Value>) {
    let temp = fixture_files::private_root();
    let root = temp.path();
    let base = json!(format!("{url}/v1"));
    let settings = [
        r#"model_provider="relay_fixture""#.to_owned(),
        r#"approval_policy="never""#.into(),
        "project_doc_max_bytes=0".into(),
        "analytics.enabled=false".into(),
        "feedback.enabled=false".into(),
        "check_for_update_on_startup=false".into(),
        format!("chatgpt_base_url={}", json!(url)),
        r#"web_search="disabled""#.into(),
        "features.apps=false".into(),
        "features.connectors=false".into(),
        "features.plugins=false".into(),
        "features.remote_plugin=false".into(),
        "features.plugin_discovery_prefetch=false".into(),
        "features.recommended_plugins=false".into(),
        "features.remote_models=false".into(),
        "features.api_key_model_discovery=false".into(),
        "features.unbounded_connection_retries=false".into(),
        format!(
            "model_providers.relay_fixture={{name=\"Relay fixture\",base_url={base},\
            env_key=\"RELAY_CODEX_FIXTURE_KEY\",wire_api=\"responses\",requires_openai_auth=false,\
            supports_websockets={ws},request_max_retries=0,stream_max_retries={stream_retries},\
            stream_idle_timeout_ms=4000}}"
        ),
    ];
    let mut cmd = Command::new(bin);
    cmd.env_clear();
    for key in [
        "SystemRoot",
        "SystemDrive",
        "WINDIR",
        "COMSPEC",
        "PATH",
        "PATHEXT",
    ] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    for key in ["HOME", "USERPROFILE", "TEMP", "TMP"] {
        cmd.env(key, root);
    }
    for (key, dir) in [
        ("APPDATA", "roaming"),
        ("LOCALAPPDATA", "local"),
        ("CODEX_HOME", "codex"),
    ] {
        let dir = root.join(dir);
        fs::create_dir(&dir).unwrap();
        cmd.env(key, dir);
    }
    for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        cmd.env(key, url);
    }
    cmd.env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1")
        .env("TERM", "dumb")
        .env("RELAY_CODEX_FIXTURE_KEY", bearer)
        .current_dir(root)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .args([
            "exec",
            "--strict-config",
            "--ignore-user-config",
            "--ignore-rules",
            "--ephemeral",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "--json",
            "--model",
            MODEL,
        ]);
    for setting in settings {
        cmd.args(["-c", &setting]);
    }
    let log = timeout(Duration::from_secs(25), cmd.arg("Reply with OK.").output())
        .await
        .expect("Codex fixture timed out")
        .expect("start isolated Codex");
    assert!(
        !log.stdout.is_empty(),
        "Codex emitted no JSON: {}",
        String::from_utf8_lossy(&log.stderr)
            .replace(bearer, "<fixture-key>")
            .replace(&root.to_string_lossy().to_string(), "<fixture-home>")
    );
    let events = String::from_utf8(log.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    (log.status.success(), events)
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and an installed ZENITH_CODEX_BIN"]
async fn installed_codex_hosted_retry_accounting() {
    let bin = PathBuf::from(env::var_os("ZENITH_CODEX_BIN").expect("set ZENITH_CODEX_BIN"));
    assert!(
        bin.is_absolute() && bin.is_file(),
        "select an installed Codex executable"
    );
    for case in [
        Case::RawHttp,
        Case::CompleteWs,
        Case::FallbackBeforeSend,
        Case::BeforeTextWs,
        Case::AfterTextWs,
        Case::AfterTextHttp,
        Case::LostTerminalWs,
        Case::LostTerminalHttp,
        Case::LostTerminalHttpNoRetry,
    ] {
        let f = Fixture::new().await;
        let q = qualifier(&f).await;
        qualify(&f, &q, &f.a).await;
        // A pending attempt can keep A busy; leave a second eligible source
        // to see whether a resubmission is admitted somewhere else.
        qualify(&f, &q, &f.b).await;
        let router = inference::router(
            f.worker.clone(),
            &f.origin,
            f.vault.clone(),
            OutboundPolicy::default(),
            inference::WorkerOptions {
                websocket_qualification: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let hosted_ws = Listener::start(router.clone()).await;
        let sent_before = f.sends();
        let first = Arc::new(AtomicBool::new(true));
        for source in [&f.a, &f.b] {
            let script = SupplierScript {
                case,
                first: first.clone(),
            };
            *source.provider.stream_override.lock().unwrap() =
                Some(Box::new(move || script.reply()));
        }
        let state = Arc::new(Probe {
            case,
            upstream: handshake(&hosted_ws, Some(&f.bearer)),
            upgrades: AtomicUsize::new(0),
            lost_terminals: AtomicUsize::new(0),
            first_ws_delta: AtomicBool::new(false),
            raw_status: AtomicUsize::new(0),
            unexpected: AtomicUsize::new(0),
            attempts: Mutex::new(Vec::new()),
        });
        let edge =
            Listener::start(router.layer(middleware::from_fn_with_state(state.clone(), edge)))
                .await;
        let (ok, events) = codex(
            &bin,
            &edge.url,
            &f.bearer,
            case.websocket(),
            u32::from(case != Case::LostTerminalHttpNoRetry),
        )
        .await;
        let attempts = state.attempts.lock().unwrap().clone();
        let committed: Vec<(String, String, Option<i64>, i64)> = sqlx::query_as(
            "SELECT execution,accounting,charged,held FROM relay_hosted.text_requests ORDER BY started_at",
        ).fetch_all(&f.admin).await.unwrap();
        let kinds: Vec<_> = events.iter().filter_map(|e| e["type"].as_str()).collect();
        let sent = f.sends();
        let physical = (sent.0 - sent_before.0, sent.1 - sent_before.1);
        let upgrades = state.upgrades.load(SeqCst);
        let status = state.raw_status.load(SeqCst);
        println!(
            "{case:?}: HTTP status {status}, WS upgrades {upgrades}, {attempts:?}, provider sends {physical:?}, journal {committed:?}, client events {kinds:?}"
        );
        assert_eq!(state.unexpected.load(SeqCst), 0, "{case:?}");
        assert_eq!(
            state.lost_terminals.load(SeqCst),
            usize::from(case.lose_terminal()),
            "{case:?}"
        );

        let (expected_upgrades, ws, expected_attempts, expected_sends, pending, debits, finish) =
            match case {
                Case::RawHttp => (0, false, 1, (0, 0), 0, 0, false),
                Case::CompleteWs => (1, true, 1, (1, 0), 0, 1, true),
                Case::FallbackBeforeSend => (1, false, 1, (1, 0), 0, 1, true),
                Case::BeforeTextWs | Case::AfterTextWs => (2, true, 2, (1, 1), 1, 1, true),
                Case::AfterTextHttp => (0, false, 2, (1, 1), 1, 1, true),
                Case::LostTerminalWs => (2, true, 2, (2, 0), 0, 2, true),
                Case::LostTerminalHttp => (0, false, 2, (2, 0), 0, 2, true),
                Case::LostTerminalHttpNoRetry => (0, false, 1, (1, 0), 0, 1, false),
            };
        assert_eq!(
            status,
            if case == Case::RawHttp { 400 } else { 0 },
            "{case:?}"
        );
        assert_eq!(upgrades, expected_upgrades, "{case:?}");
        assert_eq!(
            attempts,
            vec![
                Attempt {
                    ws,
                    output_limit: false,
                    operation: false
                };
                expected_attempts
            ],
            "{case:?}"
        );
        assert_eq!(physical, expected_sends, "{case:?}");
        assert_eq!(
            state.first_ws_delta.load(SeqCst),
            ws && case != Case::BeforeTextWs,
            "{case:?}"
        );
        assert_eq!(ok, finish, "{case:?}");
        assert_eq!(kinds.contains(&"turn.completed"), finish, "{case:?}");
        assert_eq!(kinds.contains(&"turn.failed"), !finish, "{case:?}");
        if finish {
            assert!(
                events.iter().any(|event| event["type"] == "item.completed"
                    && event["item"]["type"] == "agent_message"
                    && event["item"]["text"] == "OK ✓"),
                "{case:?}: missing fixture answer"
            );
        }

        let mut held = 0;
        let mut charged = 0;
        let mut n_pending = 0;
        let mut n_debits = 0;
        for (execution, accounting, charge, hold) in &committed {
            match (execution.as_str(), accounting.as_str(), charge) {
                ("uncertain", "pending", None) => {
                    n_pending += 1;
                    held += hold;
                }
                ("completed", "settled", Some(23)) => {
                    n_debits += 1;
                    charged += 23;
                }
                _ => panic!("{case:?}: unexpected request state"),
            }
        }
        assert_eq!((n_pending, n_debits), (pending, debits), "{case:?}");
        assert_eq!(committed.len(), physical.0 + physical.1, "{case:?}");
        payment::assert_wallet_with_holds(
            &f.admin,
            f.space,
            CREDIT - held - charged,
            held,
            1 + n_pending + 2 * n_debits,
        )
        .await;
    }
}
