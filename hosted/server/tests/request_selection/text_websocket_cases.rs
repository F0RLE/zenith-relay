use super::{
    text_late_cases::at_status,
    text_stream_fixture::{
        StreamWriter, delta, event as sse_event, qualifier, qualify, response_event, usage,
    },
    websocket_fixture::handshake,
    *,
};
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Error, Message, handshake::client::Request},
};

mod native;
#[cfg(feature = "statement-metrics-tests")]
mod routes;

type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn assert_refused(request: Request, expected: u16) {
    let Err(Error::Http(response)) = connect_async(request).await else {
        panic!("expected an HTTP refusal");
    };
    assert_eq!(response.status().as_u16(), expected);
}

async fn fixture() -> (Fixture, Listener) {
    fixture_with(Fixture::new().await).await
}

async fn fixture_with(f: Fixture) -> (Fixture, Listener) {
    fixture_with_limits(f, Default::default()).await
}

async fn fixture_with_limits(
    f: Fixture,
    websocket_limits: zenith_relay_hosted::config::WebSocketLimits,
) -> (Fixture, Listener) {
    fixture_with_options(
        f,
        inference::WorkerOptions {
            websocket_qualification: true,
            websocket_limits,
            ..fixture_worker(ORIGIN)
        },
    )
    .await
}

async fn fixture_with_options(
    f: Fixture,
    options: inference::WorkerOptions,
) -> (Fixture, Listener) {
    let q = qualifier(&f).await;
    qualify(&f, &q, &f.a).await;
    let server = websocket_listener(&f, options).await;
    (f, server)
}

async fn websocket_listener(f: &Fixture, options: inference::WorkerOptions) -> Listener {
    Listener::start(
        inference::router(
            f.worker.clone(),
            &f.origin,
            f.vault.clone(),
            OutboundPolicy::default(),
            options,
        )
        .await
        .unwrap(),
    )
    .await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn ambiguous_client_credentials_are_refused_across_inference_routes() {
    use reqwest::Method;

    let (f, server) = fixture().await;
    let sends = f.sends();
    let bearer = format!("Bearer {}", f.bearer);
    let auth = bearer.as_str();
    let key = f.bearer.as_str();
    let status_path = format!("/api/hosted/v1/requests/{}/status", Uuid::nil());
    for (method, path, name, value) in [
        (Method::GET, "/v1/models", "authorization", auth),
        (Method::POST, "/v1/responses", "authorization", auth),
        (Method::POST, "/v1/messages", "x-api-key", key),
        (Method::POST, "/v1/messages/count_tokens", "x-api-key", key),
        (Method::GET, "/v1beta/cachedContents", "x-goog-api-key", key),
        (Method::GET, "/v1/images/models", "authorization", auth),
        (
            Method::POST,
            "/v1/images/generations",
            "authorization",
            auth,
        ),
        (Method::GET, status_path.as_str(), "authorization", auth),
    ] {
        let mixed = if name == "authorization" {
            ("x-api-key", key)
        } else {
            ("authorization", auth)
        };
        for (extra, raw) in [(name, value), mixed, ("connection", name)] {
            let response = f
                .http
                .request(method.clone(), format!("{}{path}", server.url))
                .header(name, value)
                .header(extra, raw)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 401, "{method} {path} with {extra}");
        }
    }

    for (name, value) in [
        ("authorization", auth),
        ("x-goog-api-key", key),
        ("connection", "Upgrade, Authorization"),
    ] {
        let mut request = handshake(&server, Some(key));
        if name == "connection" {
            request.headers_mut().insert(name, value.parse().unwrap());
        } else {
            request.headers_mut().append(name, value.parse().unwrap());
        }
        assert_refused(request, 401).await;
    }
    assert_eq!(f.sends(), sends);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn planned_stop_finishes_websocket_turn_and_closes_idle_sockets() {
    let drain = inference::TextDrain::default();
    let (f, server) = fixture_with_options(
        Fixture::new().await,
        inference::WorkerOptions {
            websocket_qualification: true,
            drain: drain.clone(),
            ..fixture_worker(ORIGIN)
        },
    )
    .await;
    let open = || handshake(&server, Some(&f.bearer));
    let (mut idle, _) = connect_async(open()).await.unwrap();
    let (mut active, _) = connect_async(open()).await.unwrap();
    let writer = arm(&f);
    send(&mut active, &turn("websocket-drain")).await;
    let created = event(&mut active, "response.created").await;

    async fn restarting(socket: &mut Client) {
        let message = timeout(Duration::from_secs(3), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let Message::Close(Some(close)) = message else {
            panic!("expected restart close frame");
        };
        assert_eq!(u16::from(close.code), 1012);
    }

    drain.begin();
    restarting(&mut idle).await;
    assert_refused(open(), 503).await;
    assert!(timeout(Duration::ZERO, drain.wait()).await.is_err());
    writer.write(response_event("completed", 1, usage(3, 0, 2)));
    let done = event(&mut active, "response.completed").await;
    assert_eq!(relay_id(&created), relay_id(&done));
    restarting(&mut active).await;
    timeout(Duration::from_secs(3), drain.wait()).await.unwrap();
    assert_eq!(
        at_status(&f, relay_id(&done)).await["charge_micro_usd"],
        "19"
    );
    assert_eq!(f.sends(), (2, 0)); // Qualification and one charged turn.
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn websocket_limits_are_shared_by_workspace_without_spending_turn_slots() {
    use zenith_relay_hosted::config::WebSocketLimits;
    let (f, server) = fixture_with_limits(
        Fixture::new().await,
        WebSocketLimits {
            per_worker: 2,
            per_workspace: 1,
        },
    )
    .await;
    let (_, sibling) = issue(&f.admin, f.scope, f.space).await;
    let (other_space, _) = customer_reader::add_workspace(&f).await;
    let (_, other) = issue(&f.admin, f.scope, other_space).await;
    let open = |bearer| connect_async(handshake(&server, Some(bearer)));
    let (first, _) = open(&f.bearer).await.unwrap();
    assert_refused(handshake(&server, Some(&sibling)), 429).await;
    let (second, _) = open(&other).await.unwrap();
    let Err(Error::Http(busy)) = open(&other).await else {
        panic!("expected a refusal at the worker limit");
    };
    assert_eq!(busy.status(), 429);
    assert_eq!(busy.headers()["retry-after"], "1");
    assert!(!busy.headers().contains_key("x-should-retry"));
    assert!(!busy.headers().contains_key("x-request-id"));
    let body: Value = serde_json::from_slice(busy.body().as_ref().unwrap()).unwrap();
    assert_eq!(body["error"]["code"], "relay_capacity");
    payment::assert_wallet(&f.admin, f.space, CREDIT, 1).await;

    let reply = f
        .http
        .post(format!("{}/v1/responses", server.url))
        .bearer_auth(&f.bearer)
        .json(&json!({"model":MODEL,"input":"Hello","max_output_tokens":8}))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    drop(first);
    let mut replacement = timeout(Duration::from_secs(3), async {
        loop {
            match open(&sibling).await {
                Ok((socket, _)) => break socket,
                Err(Error::Http(busy)) if busy.status() == 429 => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(error) => panic!("{error}"),
            }
        }
    })
    .await
    .expect("slot released on disconnect");
    complete(&mut replacement, &f, &turn("reclaimed-connection")).await;
    drop(second);
}

fn turn(tag: &str) -> Value {
    json!({"type":"response.create","model":MODEL,"input":"Hello.",
        "max_output_tokens":100,"store":false,"stream_id":"fixture.main","relay_idempotency_key":tag})
}

async fn send(socket: &mut Client, body: &Value) {
    socket
        .send(Message::Text(body.to_string().into()))
        .await
        .unwrap();
}

async fn event(socket: &mut Client, kind: &str) -> Value {
    lane_event(socket, "fixture.main", kind).await
}

async fn lane_event(socket: &mut Client, lane: &str, kind: &str) -> Value {
    let msg = timeout(Duration::from_secs(4), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let value: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
    assert_eq!(value["stream_id"], lane);
    assert_eq!(value["type"], kind, "{value}");
    value
}

fn relay_id(event: &Value) -> Uuid {
    event["relay_request_id"].as_str().unwrap().parse().unwrap()
}

fn arm(f: &Fixture) -> StreamWriter {
    let writer = StreamWriter::arm(&f.a, "text/event-stream");
    writer.write(": discarded comment\r\n\r\n");
    writer.write(response_event("in_progress", 0, Value::Null));
    writer
}

async fn complete(socket: &mut Client, f: &Fixture, request: &Value) -> Uuid {
    let writer = arm(f);
    #[cfg(feature = "statement-metrics-tests")]
    let start = std::time::Instant::now();
    send(socket, request).await;
    let created = event(socket, "response.created").await;
    writer.write(delta(1));
    let part = event(socket, "response.output_text.delta").await;
    #[cfg(feature = "statement-metrics-tests")]
    let useful = start.elapsed();
    assert_eq!(part["sequence_number"], 1);
    assert_eq!(part["delta"], "OK ✓");
    let exact = "123456789012345678901234567890";
    writer.write(sse_event(
        "response.fixture.extra",
        2,
        json!({
            "detail": exact.parse::<serde_json::Number>().unwrap(),
            "stream_id": "supplier-lane",
            "relay_request_id": "supplier-request",
        }),
    ));
    let extra = event(socket, "response.fixture.extra").await;
    assert_eq!(extra["detail"].to_string(), exact);
    assert!(extra.get("relay_request_id").is_none());
    writer.write(response_event("completed", 3, usage(6, 2, 2)));
    let done = event(socket, "response.completed").await;
    assert_eq!(done["response"]["id"], created["response"]["id"]);
    assert_eq!(relay_id(&done), relay_id(&created));
    assert_ne!(done["relay_request_id"], done["response"]["id"]);
    #[cfg(feature = "statement-metrics-tests")]
    println!(
        "websocket turn useful_us={} completed_us={}",
        useful.as_micros(),
        start.elapsed().as_micros()
    );
    relay_id(&done)
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn responses_websocket_qualifies_each_turn_and_recovers_duplicates_across_connections() {
    let (f, server) = fixture().await;
    assert_refused(handshake(&f.server, Some(&f.bearer)), 405).await;
    assert_refused(handshake(&server, None), 401).await;
    let mut browser = handshake(&server, Some(&f.bearer));
    browser
        .headers_mut()
        .insert("origin", "https://example.test".parse().unwrap());
    assert_refused(browser, 400).await;
    let mut replay_header = handshake(&server, Some(&f.bearer));
    replay_header
        .headers_mut()
        .insert("idempotency-key", "whole-socket".parse().unwrap());
    assert_refused(replay_header, 400).await;
    let (mut socket, _) = connect_async(handshake(&server, Some(&f.bearer)))
        .await
        .unwrap();
    let mut invalid = turn("unsupported-parent");
    invalid["previous_response_id"] = json!("resp_external");
    send(&mut socket, &invalid).await;
    let denied = event(&mut socket, "error").await;
    assert_eq!(denied["status"], 400);
    assert_eq!(denied["error"]["type"], "invalid_request_error");
    assert_eq!(denied["error"]["code"], "previous_response_not_found");
    assert_eq!(denied["error"]["param"], "previous_response_id");
    assert!(denied["relay_request_id"].is_null());
    assert_eq!(f.sends(), (1, 0));

    let request = turn("first");
    let (mut socket, _) = connect_async(handshake(&server, Some(&f.bearer)))
        .await
        .unwrap();
    let first = complete(&mut socket, &f, &request).await;
    assert_eq!(f.sends(), (2, 0), "one qualification and one turn");
    let mut continued = turn("second");
    continued["input"] = json!([
        {"role":"user","content":"Hello."},{"role":"assistant","content":"OK"},
        {"role":"user","content":"Continue."}
    ]);
    let second = complete(&mut socket, &f, &continued).await;
    assert_eq!(f.sends(), (3, 0), "one qualification and two turns");
    assert_ne!(first, second);
    drop(socket);
    for id in [first, second] {
        let receipt = at_status(&f, id).await;
        assert_eq!(receipt["accounting"], "settled");
        assert_eq!(receipt["basis"], "provider_final");
        assert_eq!(receipt["charge_micro_usd"], "23");
    }
    payment::assert_wallet(&f.admin, f.space, CREDIT - 2 * 23, 5).await;

    // The operation tag belongs to the key and body, not the connection or transport.
    let via_http = f
        .http
        .post(format!("{}/v1/responses", f.server.url))
        .bearer_auth(&f.bearer)
        .header("idempotency-key", "first")
        .json(&json!({"model":MODEL,"input":"Hello.","max_output_tokens":100,"stream":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(via_http.status(), 409);
    assert_eq!(request_id(&via_http), first);

    let (mut socket, _) = connect_async(handshake(&server, Some(&f.bearer)))
        .await
        .unwrap();
    send(&mut socket, &request).await;
    let duplicate = event(&mut socket, "error").await;
    assert_eq!(duplicate["status"], 409);
    assert_eq!(
        duplicate["error"]["code"],
        "relay_request_result_unavailable"
    );
    assert_eq!(relay_id(&duplicate), first);
    let mut conflict = request;
    conflict["input"] = json!("different");
    send(&mut socket, &conflict).await;
    let error = event(&mut socket, "error").await;
    assert_eq!(error["error"]["code"], "relay_idempotency_conflict");
    assert!(error["relay_request_id"].is_null());

    sqlx::query("UPDATE relay_hosted.customer_keys SET revoked_at=clock_timestamp() WHERE id=$1")
        .bind(f.key)
        .execute(&f.admin)
        .await
        .unwrap();
    send(&mut socket, &turn("revoked-while-connected")).await;
    assert_eq!(
        event(&mut socket, "error").await["error"]["code"],
        "relay_invalid_key"
    );
    assert_eq!(f.sends(), (3, 0));
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_requests")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(rows, 2);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn responses_websocket_overlapping_turn_disconnects_without_replay_or_new_hold() {
    let (f, server) = fixture().await;
    let (mut socket, _) = connect_async(handshake(&server, Some(&f.bearer)))
        .await
        .unwrap();
    let writer = arm(&f);
    let request = turn("possibly-sent");
    send(&mut socket, &request).await;
    let first = relay_id(&event(&mut socket, "response.created").await);
    send(&mut socket, &turn("overlap")).await;
    writer.cancelled().await;
    // Wait for the durable transition, not the independent best-effort writer.
    timeout(Duration::from_secs(3), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT execution='uncertain' AND closed_at IS NULL AND charged IS NULL
             FROM relay_hosted.text_requests WHERE id=$1",
        )
        .bind(first)
        .fetch_one(&f.admin)
        .await
        .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("overlap must leave one uncharged, uncertain attempt");
    worker_metrics_cases::check_diagnostic(&f, &server.url, first, "hosted_delivery_closed", true)
        .await;
    let receipt = at_status(&f, first).await;
    assert_eq!(receipt["execution"], "uncertain");
    assert!(receipt["charge_micro_usd"].is_null());
    let (mut socket, _) = connect_async(handshake(&server, Some(&f.bearer)))
        .await
        .unwrap();
    send(&mut socket, &request).await;
    let duplicate = event(&mut socket, "error").await;
    assert_eq!(duplicate["error"]["code"], "relay_request_in_progress");
    assert_eq!(relay_id(&duplicate), first);
    assert_eq!(f.sends(), (2, 0));
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_requests")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(rows, 1);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn hosted_request_limits_apply_after_websocket_decompression() {
    use yawc::{
        Options, Role, WebSocket,
        frame::{Frame, OpCode},
    };
    use zenith_relay_core::gateway::hosted::HOSTED_TEXT_BODY_BYTES;

    let (f, server) =
        fixture_with(Fixture::setup_with_input_bound(ORIGIN, false, 128 * 1024).await).await;
    let upgrade = || {
        f.http
            .get(format!("{}/v1/responses", server.url))
            .bearer_auth(&f.bearer)
            .header("connection", "keep-alive, Upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
    };
    let extension = "sec-websocket-extensions";
    let plain = upgrade()
        .header(extension, "permessage-deflate")
        .header(extension, "permessage-deflate")
        .send()
        .await
        .unwrap();
    assert_eq!(plain.status(), reqwest::StatusCode::SWITCHING_PROTOCOLS);
    assert!(!plain.headers().contains_key(extension));
    drop(plain.upgrade().await.unwrap());

    let response = upgrade()
        .header(extension, "permessage-deflate; client_max_window_bits")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::SWITCHING_PROTOCOLS);
    let extensions = response.headers()[extension].to_str().unwrap().to_owned();
    let mut params = extensions.split(';').map(str::trim);
    assert_eq!(params.next(), Some("permessage-deflate"));
    let mut flags: Vec<_> = params.collect();
    flags.sort_unstable();
    assert_eq!(
        flags,
        ["client_no_context_takeover", "server_no_context_takeover"]
    );
    let mut socket = WebSocket::from_stream_with_extensions(
        response.upgrade().await.unwrap(),
        Role::Client,
        Some(&extensions),
        Options::default()
            .with_low_latency_compression()
            .with_compression_threshold(4096),
    )
    .unwrap();

    let mut small = turn("compressed-input");
    small["input"] = json!("x".repeat(96 * 1024));
    let _writer = text_round(&f.a, "resp_compressed_fixture", None);
    socket.send(Frame::text(small.to_string())).await.unwrap();
    for kind in ["response.created", "response.completed"] {
        let frame = timeout(Duration::from_secs(4), socket.next_frame())
            .await
            .unwrap()
            .unwrap();
        let event: Value = serde_json::from_slice(frame.payload()).unwrap();
        assert_eq!(event["type"], kind);
    }
    let sends = f.sends();
    assert_eq!(sends, (2, 0));

    let mut large = turn("compressed-over-limit");
    large["input"] = json!("x".repeat(HOSTED_TEXT_BODY_BYTES));
    socket.send(Frame::text(large.to_string())).await.unwrap();
    let result = timeout(Duration::from_secs(4), socket.next_frame())
        .await
        .unwrap();
    assert!(result.is_err() || result.unwrap().opcode() == OpCode::Close);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_requests")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(rows, 1);
    assert_eq!(f.sends(), sends);
}

fn text_round(source: &Source, response_id: &str, expected: Option<Value>) -> StreamWriter {
    let mut counts = usage(6, 2, 2);
    counts["output_tokens_details"] = json!({"reasoning_tokens":0});
    text_round_usage(source, response_id, counts, expected)
}

fn text_round_usage(
    source: &Source,
    response_id: &str,
    counts: Value,
    expected: Option<Value>,
) -> StreamWriter {
    let writer = StreamWriter::arm_for(source, "text/event-stream", expected);
    for frame in [
        response_event("in_progress", 0, Value::Null),
        response_event("completed", 1, counts),
    ] {
        writer.write(
            String::from_utf8(frame.to_vec())
                .unwrap()
                .replace("resp_fixture", response_id),
        );
    }
    writer
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn responses_websocket_continuation_pins_supply_and_deduplicates_without_the_checkpoint() {
    let (f, server) =
        fixture_with(Fixture::setup_with_input_bound(ORIGIN, false, 128 * 1024).await).await;
    let (mut socket, _) = connect_async(handshake(&server, Some(&f.bearer)))
        .await
        .unwrap();
    let mut first = turn("conversation-first");
    let context = "Synthetic context. ".repeat(3600);
    assert!(context.len() > 64 * 1024);
    first["input"] = json!(context);
    first["instructions"] = json!("Do not inherit this.");
    let _writer = text_round(&f.a, "resp_ws_first", None);
    send(&mut socket, &first).await;
    let _ = event(&mut socket, "response.created").await;
    let parent = event(&mut socket, "response.completed").await;
    let child = json!({
        "type":"response.create","model":MODEL,"input":"Continue.","instructions":" New guidance.",
        "max_output_tokens":16,"previous_response_id":"resp_ws_first",
        "stream_id":"fixture.main","relay_idempotency_key":"conversation-child"
    });

    // The parent ID alone is not a conversation credential, even for the same API key.
    let (mut other, _) = connect_async(handshake(&server, Some(&f.bearer)))
        .await
        .unwrap();
    send(&mut other, &child).await;
    let e = event(&mut other, "error").await;
    assert_eq!(e["error"]["code"], "previous_response_not_found");
    assert_eq!(e["error"]["param"], "previous_response_id");
    assert!(e["relay_request_id"].is_null());

    // Full prepared context would be cheaper on B. The parent is bound to A.
    let q = qualifier(&f).await;
    qualify(&f, &q, &f.b).await;
    let expected = json!({
        "model":MODEL,"stream":true,"store":false,"max_output_tokens":16,
        "instructions":" New guidance.",
        "input":[{"role":"user","content":context},parent["response"]["output"][0],
            {"role":"user","content":"Continue."}]
    });
    let _writer = text_round(&f.a, "resp_ws_child", Some(expected.clone()));
    send(&mut socket, &child).await;
    let _ = event(&mut socket, "response.created").await;
    let reply = event(&mut socket, "response.completed").await;
    let rid = relay_id(&reply);
    assert_ne!(rid, relay_id(&parent));
    let (items, bound): (Vec<Uuid>, i32) = sqlx::query_as(
        "SELECT relay_hosted.text_supply_items(r),input_bound FROM relay_hosted.text_requests r WHERE id=$1",
    )
    .bind(rid)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(items, vec![f.a.item]);
    assert_eq!(bound as usize, expected.to_string().len());
    let suffix_bytes = child.to_string().len();
    assert!(bound as usize > 40 * suffix_bytes);
    println!(
        "SSE bridge continuation: {suffix_bytes} client JSON bytes → {bound} supplier JSON bytes"
    );

    for conn in [&mut socket, &mut other] {
        send(conn, &child).await;
        let repeat = event(conn, "error").await;
        assert_eq!(repeat["error"]["code"], "relay_request_result_unavailable");
        assert_eq!(relay_id(&repeat), rid);
    }
    let mut modified = child;
    modified["input"] = json!("Something different.");
    send(&mut other, &modified).await;
    let conflict = event(&mut other, "error").await;
    assert_eq!(conflict["error"]["code"], "relay_idempotency_conflict");
    assert!(conflict["relay_request_id"].is_null());

    // Retiring A must not move the context to B or open a hold.
    sqlx::query(
        "INSERT INTO relay_hosted.source_model_blocks(installation_id,source_id,model)
         SELECT installation_id,$1,$2 FROM relay_hosted.service_control",
    )
    .bind(f.a.id)
    .bind(MODEL)
    .execute(&f.admin)
    .await
    .unwrap();
    let mut unavailable = turn("disconnected-supplier");
    unavailable["previous_response_id"] = json!("resp_ws_child");
    send(&mut socket, &unavailable).await;
    assert_eq!(
        event(&mut socket, "error").await["error"]["code"],
        "previous_response_not_found"
    );
    assert_eq!(f.sends(), (3, 1));
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_requests")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(rows, 2);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn responses_websocket_continues_after_a_model_refusal() {
    let (f, server) = fixture().await;
    let (mut socket, _) = connect_async(handshake(&server, Some(&f.bearer)))
        .await
        .unwrap();
    let refusal = "I cannot answer that.";
    let item = json!({
        "id":"msg_fixture","type":"message","role":"assistant","status":"completed",
        "phase":"final_answer","content":[{"type":"refusal","refusal":refusal}]
    });
    let writer = arm(&f);
    send(&mut socket, &turn("model-refusal")).await;
    event(&mut socket, "response.created").await;
    writer.write(text_stream_fixture::event(
        "response.refusal.delta",
        1,
        json!({"item_id":"msg_fixture","output_index":0,"content_index":0,"delta":refusal}),
    ));
    assert_eq!(
        event(&mut socket, "response.refusal.delta").await["delta"],
        refusal
    );
    let mut counts = usage(6, 2, 2);
    counts["output_tokens_details"] = json!({"reasoning_tokens":0});
    writer.write(text_stream_fixture::event(
        "response.completed",
        2,
        json!({"response":{"object":"response","id":"resp_fixture","model":MODEL,
            "status":"completed","output":[item],"usage":counts}}),
    ));
    let parent = event(&mut socket, "response.completed").await;
    assert_eq!(parent["response"]["output"], json!([item]));

    let mut next = turn("after-model-refusal");
    next["input"] = json!("Continue.");
    next["previous_response_id"] = parent["response"]["id"].clone();
    let expected = json!({
        "model":MODEL,"stream":true,"store":false,"max_output_tokens":100,
        "input":[{"role":"user","content":"Hello."},item,{"role":"user","content":"Continue."}]
    });
    let _writer = text_round(&f.a, "resp_after_refusal", Some(expected));
    send(&mut socket, &next).await;
    event(&mut socket, "response.created").await;
    event(&mut socket, "response.completed").await;
    assert_eq!(f.sends(), (3, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn responses_websocket_forks_serial_turns_and_keeps_history_after_a_refusal() {
    let (f, server) = fixture().await;
    let (mut socket, _) = connect_async(handshake(&server, Some(&f.bearer)))
        .await
        .unwrap();
    let mut parent_turn = turn("main-root");
    parent_turn["input"] = json!("Shared prefix.");
    let _writer = text_round(&f.a, "resp_root", None);
    send(&mut socket, &parent_turn).await;
    event(&mut socket, "response.created").await;
    let root = event(&mut socket, "response.completed").await;

    // A duplicate initial operation is not a new dispatch or a chain reset.
    send(&mut socket, &parent_turn).await;
    let duplicate = event(&mut socket, "error").await;
    assert_eq!(
        duplicate["error"]["code"],
        "relay_request_result_unavailable"
    );
    assert_eq!(relay_id(&duplicate), relay_id(&root));

    let mut local_refusal = turn("unknown-model");
    local_refusal["model"] = json!("unpublished");
    send(&mut socket, &local_refusal).await;
    assert_eq!(
        event(&mut socket, "error").await["error"]["code"],
        "relay_model_unavailable"
    );

    let mut fork = turn("fork-first");
    fork["stream_id"] = json!("fixture.fork");
    fork["input"] = json!("Fork only.");
    fork["previous_response_id"] = json!("resp_root");
    let prefix = vec![
        json!({"role":"user","content":"Shared prefix."}),
        root["response"]["output"][0].clone(),
    ];
    let expected = |context: &[Value]| {
        json!({
            "model":MODEL,"input":context,"stream":true,"store":false,"max_output_tokens":100
        })
    };
    let mut fork_input = prefix.clone();
    fork_input.push(json!({"role":"user","content":"Fork only."}));
    let _writer = text_round(&f.a, "resp_fork", Some(expected(&fork_input)));
    send(&mut socket, &fork).await;
    lane_event(&mut socket, "fixture.fork", "response.created").await;
    let branch = lane_event(&mut socket, "fixture.fork", "response.completed").await;

    let mut main = turn("main-next");
    main["input"] = json!("Main only.");
    main["previous_response_id"] = json!("resp_root");
    let mut main_input = prefix;
    main_input.push(json!({"role":"user","content":"Main only."}));
    let _writer = text_round(&f.a, "resp_main", Some(expected(&main_input)));
    send(&mut socket, &main).await;
    event(&mut socket, "response.created").await;
    let main = event(&mut socket, "response.completed").await;

    // Either branch may advance without leaking the other branch's history.
    fork["relay_idempotency_key"] = json!("fork-second");
    fork["previous_response_id"] = json!("resp_main");
    send(&mut socket, &fork).await;
    let wrong_parent = lane_event(&mut socket, "fixture.fork", "error").await;
    assert_eq!(wrong_parent["error"]["code"], "previous_response_not_found");
    assert!(wrong_parent["relay_request_id"].is_null());
    fork["previous_response_id"] = json!("resp_fork");
    fork["input"] = json!("Continue fork.");
    fork_input.extend([
        branch["response"]["output"][0].clone(),
        json!({"role":"user","content":"Continue fork."}),
    ]);
    let _writer = text_round(&f.a, "resp_fork_next", Some(expected(&fork_input)));
    send(&mut socket, &fork).await;
    lane_event(&mut socket, "fixture.fork", "response.created").await;
    let next = lane_event(&mut socket, "fixture.fork", "response.completed").await;

    for turn in [&root, &branch, &main, &next] {
        assert_eq!(
            at_status(&f, relay_id(turn)).await["charge_micro_usd"],
            "23"
        );
    }
    assert_eq!(f.sends(), (5, 0)); // One qualification plus four paid turns.
    payment::assert_wallet(&f.admin, f.space, CREDIT - 4 * 23, 9).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn responses_websocket_continuation_preserves_cache_breakpoints_and_reprices_each_turn() {
    use super::text_cache_cases::{purchase, qualify_cache, sale};

    let (f, server) = fixture().await;
    sale(&f.admin, f.a.item, false).await;
    purchase(&f.admin, f.a.item).await;
    qualify_cache(&f.admin, f.a.item, f.space, true, false).await;
    let (mut socket, _) = connect_async(handshake(&server, Some(&f.bearer)))
        .await
        .unwrap();
    let marked = json!({"role":"developer","content":[{"type":"input_text",
        "text":"A stable prefix over multiple turns.","prompt_cache_breakpoint":{"mode":"explicit"}}]});
    let options = json!({"mode":"explicit","ttl":"12h"});
    let mut first = turn("cache-first");
    first["input"] = json!([marked, {"role":"user","content":"Hello."}]);
    first["prompt_cache_options"] = options.clone();
    let mut write = usage(12, 0, 2);
    write["input_tokens_details"]["cache_write_tokens"] = json!(10);
    write["input_tokens_details"]["cache_write_tokens_details"] =
        json!({"ttl_30m_tokens":0,"ttl_12h_tokens":10});
    write["output_tokens_details"] = json!({"reasoning_tokens":0});
    let _writer = text_round_usage(&f.a, "resp_cache_first", write, None);
    send(&mut socket, &first).await;
    event(&mut socket, "response.created").await;
    let parent = event(&mut socket, "response.completed").await;
    let start = at_status(&f, relay_id(&parent)).await;
    assert_eq!(start["charge_micro_usd"], "96");
    assert_eq!(start["cache_write_usage"]["state"], "priced");

    let mut child = turn("cache-child");
    child["input"] = json!("Continue.");
    child["previous_response_id"] = json!("resp_cache_first");
    child["prompt_cache_options"] = json!({"mode":"explicit","ttl":"30m"});
    send(&mut socket, &child).await;
    assert_eq!(
        event(&mut socket, "error").await["error"]["code"],
        "previous_response_not_found"
    );
    assert_eq!(f.sends(), (2, 0));

    child["prompt_cache_options"] = options.clone();
    let mut read = usage(20, 10, 2);
    read["input_tokens_details"]["cache_write_tokens"] = json!(0);
    read["output_tokens_details"] = json!({"reasoning_tokens":0});
    let expected = json!({
        "model":MODEL,"input":[marked,{"role":"user","content":"Hello."},
            parent["response"]["output"][0],{"role":"user","content":"Continue."}],
        "prompt_cache_options":options,"max_output_tokens":100,"stream":true,"store":false
    });
    let _writer = text_round_usage(&f.a, "resp_cache_child", read, Some(expected));
    send(&mut socket, &child).await;
    event(&mut socket, "response.created").await;
    let done = event(&mut socket, "response.completed").await;
    let next = at_status(&f, relay_id(&done)).await;
    assert_eq!(next["cached_tokens"], "10");
    assert_eq!(next["charge_micro_usd"], "44");
    assert_eq!(f.sends(), (3, 0));
    payment::assert_wallet(&f.admin, f.space, CREDIT - 140, 5).await;
}
