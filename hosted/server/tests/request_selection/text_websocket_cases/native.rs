use super::*;
use crate::websocket_fixture::qualify;

pub(super) async fn connect(f: &Fixture, server: &Listener) -> Client {
    connect_async(native_handshake(f, server)).await.unwrap().0
}

fn native_handshake(f: &Fixture, server: &Listener) -> Request {
    let mut request = handshake(server, Some(&f.bearer));
    request
        .headers_mut()
        .insert("x-relay-responses-transport", "upstream".parse().unwrap());
    request
}

async fn advance_idle(duration: Duration) {
    tokio::task::yield_now().await;
    tokio::time::pause();
    tokio::time::advance(duration).await;
    tokio::time::resume();
}

async fn answer_idle_ping(client: &mut Client) {
    let ping = timeout(Duration::from_secs(2), client.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(ping.is_ping());
    client.flush().await.unwrap();
}

async fn profiles(f: &Fixture, server: &Listener, stage: &str) -> Value {
    let started = std::time::Instant::now();
    let response = f
        .http
        .get(format!("{}/v1/models", server.url))
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        200,
        "model catalog at {stage} ({:?})",
        started.elapsed()
    );
    let catalog: Value = response.json().await.unwrap();
    let model = catalog["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == MODEL)
        .unwrap();
    model["websocket"].clone()
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn responses_websocket_native_warmup_and_tool_cycle_on_one_qualified_socket() {
    let (f, server) =
        fixture_with(Fixture::setup_with_input_bound(ORIGIN, false, 2000).await).await;
    crate::text_cache_cases::sale(&f.admin, f.a.item, false).await;
    crate::text_cache_cases::purchase(&f.admin, f.a.item).await;
    let mut client = connect(&f, &server).await;
    let mut warmup = turn("warm-native");
    warmup
        .as_object_mut()
        .unwrap()
        .shift_remove("max_output_tokens");
    warmup["prompt_cache_options"] = json!({"ttl":"12h","prewarm":true});
    warmup["prompt_cache_key"] = json!("local-cache-label");

    // SSE qualification does not qualify a native socket, nor does an expired
    // native record or a record with the wrong feature.
    qualify(&f, f.a.item, 31, "-20 minutes", "-10 minutes").await;
    assert!(
        profiles(&f, &server, "expired native check")
            .await
            .is_null()
    );
    send(&mut client, &warmup).await;
    let refusal = event(&mut client, "error").await;
    assert_eq!(refusal["error"]["code"], "relay_websocket_unavailable");
    assert!(refusal["relay_request_id"].is_null());
    qualify(&f, f.a.item, 15, "-1 minute", "10 minutes").await;
    qualify(&f, f.b.item, 16, "0 seconds", "10 minutes").await;
    assert_eq!(
        profiles(&f, &server, "fresh native checks").await,
        json!([
            {"features":[],"plain":true,"cache_write_ttls":[]},
            {"features":["continuation","function_tools","reasoning","warmup"],"plain":true,"cache_write_ttls":[["12h"]]}
        ])
    );
    send(&mut client, &warmup).await;
    assert_eq!(
        event(&mut client, "error").await["error"]["code"],
        "relay_websocket_unavailable"
    );
    assert_eq!(f.a.provider.websocket.upgraded.load(SeqCst), 0);
    payment::assert_wallet(&f.admin, f.space, CREDIT, 1).await;
    qualify(&f, f.a.item, 31, "0 seconds", "10 minutes").await;
    assert!(profiles(&f, &f.server, "HTTP-only worker").await.is_null());

    let mut contradictory = warmup.clone();
    contradictory["generate"] = json!(true);
    send(&mut client, &contradictory).await;
    let rejected = event(&mut client, "error").await;
    assert_eq!(rejected["status"], 400);
    assert_eq!(rejected["error"]["code"], "relay_invalid_request");
    assert!(rejected["relay_request_id"].is_null());
    assert_eq!(f.a.provider.websocket.upgraded.load(SeqCst), 0);

    client = connect(&f, &server).await;
    send(&mut client, &warmup).await;
    let warm_id = relay_id(&event(&mut client, "response.created").await);
    let warm = event(&mut client, "response.completed").await;
    assert_eq!(relay_id(&warm), warm_id);
    assert_eq!(warm["response"]["output"], json!([]));
    let receipt = at_status(&f, warm_id).await;
    assert_eq!(receipt["output_tokens"], "0");
    assert_eq!(receipt["cache_write_usage"]["state"], "priced");
    assert_eq!(receipt["charge_micro_usd"], "88");

    let mut tool = warmup.clone();
    tool["prompt_cache_options"] = json!({"ttl":"12h"});
    tool["input"] = json!("Look up.");
    tool["max_output_tokens"] = json!(4);
    tool["previous_response_id"] = warm["response"]["id"].clone();
    tool["relay_idempotency_key"] = json!("native-tool");
    tool["tools"] = json!([{"type":"function","name":"lookup","strict":true,
        "parameters":{"type":"object","properties":{},"additionalProperties":false}}]);
    tool["tool_choice"] = json!({"type":"function","name":"lookup"});
    tool["reasoning"] = json!({"effort":"high"});
    tool["include"] = json!(["reasoning.encrypted_content"]);
    // A newer check takes effect before another send on the already open socket.
    qualify(&f, f.a.item, 0, "0 seconds", "10 minutes").await;
    send(&mut client, &tool).await;
    let withdrawn = event(&mut client, "error").await;
    assert_eq!(withdrawn["error"]["code"], "previous_response_not_found");
    assert!(withdrawn["relay_request_id"].is_null());
    assert_eq!(f.a.provider.websocket.writes.lock().unwrap().len(), 1);
    qualify(&f, f.a.item, 31, "0 seconds", "10 minutes").await;
    send(&mut client, &tool).await;
    let tool_request = relay_id(&event(&mut client, "response.created").await);
    let delta = event(&mut client, "response.function_call_arguments.delta").await;
    assert_eq!(delta["item_id"], "fc_fixture");
    let called = event(&mut client, "response.completed").await;
    assert_eq!(
        called["response"]["output"][0]["encrypted_content"],
        "OPAQUE-fixture-blob"
    );
    assert_eq!(called["response"]["output"][1]["call_id"], "call_fixture");
    assert_eq!(called["response"]["output"][1]["caller"]["type"], "direct");

    let mut result = warmup.clone();
    result["prompt_cache_options"] = json!({"ttl":"12h"});
    result["max_output_tokens"] = json!(4);
    result["input"] = json!([{
        "type":"function_call_output",
        "call_id":called["response"]["output"][1]["call_id"],
        "output":[{"type":"input_text","text":"First."},{"type":"input_text","text":"Second."}],
        "id":null,"status":"completed","caller":{"type":"direct"}
    }]);
    result["previous_response_id"] = called["response"]["id"].clone();
    result["relay_idempotency_key"] = json!("native-tool-result");
    let mut wrong_namespace = result.clone();
    wrong_namespace["prompt_cache_key"] = json!("different-label");
    send(&mut client, &wrong_namespace).await;
    assert_eq!(
        event(&mut client, "error").await["error"]["code"],
        "previous_response_not_found"
    );
    let mut over_limit = result.clone();
    over_limit["input"][0]["output"] = json!("x".repeat(1100));
    send(&mut client, &over_limit).await;
    let refused = event(&mut client, "error").await;
    assert_eq!(refused["error"]["code"], "previous_response_not_found");
    assert!(refused["relay_request_id"].is_null());
    send(&mut client, &result).await;
    let result_id = relay_id(&event(&mut client, "response.created").await);
    let completed = event(&mut client, "response.completed").await;
    assert_eq!(
        completed["response"]["output"][0]["content"][0]["text"],
        "Ready."
    );
    assert_eq!(at_status(&f, result_id).await["cached_tokens"], "14");
    assert_eq!(at_status(&f, result_id).await["charge_micro_usd"], "32");

    let rows: Vec<(Uuid, i16, i32, i32)> = sqlx::query_as(
        "SELECT a.item,r.websocket_features,r.input_bound,r.output_bound FROM relay_hosted.text_requests r
         JOIN relay_hosted.text_purchase_attempts a USING(attempt_id) WHERE r.workspace_id=$1 ORDER BY r.started_at",
    ).bind(f.space).fetch_all(&f.admin).await.unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!([rows[0].1, rows[1].1, rows[2].1], [16, 7, 7]);
    assert_eq!(rows[0].3, 0);
    assert!(rows[2].2 > rows[1].2 + rows[1].3 && rows[1].2 > rows[0].2);
    assert!(rows.iter().all(|row| row.0 == f.a.item));
    let expenses: Vec<String> = sqlx::query_scalar(
        "SELECT p.valued_micro_usd::text FROM relay_hosted.text_purchase_results p
         JOIN relay_hosted.text_requests r USING(attempt_id) WHERE r.workspace_id=$1 ORDER BY r.started_at",
    ).bind(f.space).fetch_all(&f.admin).await.unwrap();
    assert_eq!(expenses, ["66", "22", "22"]);
    assert_ne!(warm_id, tool_request);
    payment::assert_wallet(&f.admin, f.space, CREDIT - 88 - 32 - 32, 7).await;
    {
        let writes = f.a.provider.websocket.writes.lock().unwrap();
        assert_eq!(writes.len(), 3);
        assert!(writes.iter().all(|(socket, _)| *socket == 0));
        assert_eq!(writes[0].1["prompt_cache_options"]["prewarm"], true);
        assert_eq!(writes[0].1["generate"], false);
        assert_eq!(
            writes[0].1["prompt_cache_key"],
            writes[2].1["prompt_cache_key"]
        );
        assert_ne!(writes[0].1["prompt_cache_key"], "local-cache-label");
        assert_eq!(writes[2].1["input"], result["input"]);
    }
    let mut reopened = result.clone();
    reopened["previous_response_id"] = completed["response"]["id"].clone();
    reopened["relay_idempotency_key"] = json!("blocked-by-revoked-key");
    let mut reconnected = connect(&f, &server).await;
    send(&mut reconnected, &result).await;
    let duplicate = event(&mut reconnected, "error").await;
    assert_eq!(
        duplicate["error"]["code"],
        "relay_request_result_unavailable"
    );
    assert_eq!(relay_id(&duplicate), result_id);
    result["relay_idempotency_key"] = json!("do-not-auto-replay");
    send(&mut reconnected, &result).await;
    assert_eq!(
        event(&mut reconnected, "error").await["error"]["code"],
        "previous_response_not_found"
    );
    sqlx::query("UPDATE relay_hosted.customer_keys SET revoked_at=clock_timestamp() WHERE id=$1")
        .bind(f.key)
        .execute(&f.admin)
        .await
        .unwrap();
    send(&mut client, &reopened).await;
    assert_eq!(
        event(&mut client, "error").await["error"]["code"],
        "relay_invalid_key"
    );
    assert_eq!(f.a.provider.websocket.writes.lock().unwrap().len(), 3);
    assert_eq!(f.a.provider.websocket.upgraded.load(SeqCst), 1);
    assert_eq!(f.b.provider.websocket.upgraded.load(SeqCst), 0);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn responses_websocket_native_keeps_effective_write_policy_when_default_changes() {
    let (f, server) = fixture().await;
    crate::text_cache_cases::sale(&f.admin, f.a.item, true).await;
    crate::text_cache_cases::purchase(&f.admin, f.a.item).await;
    qualify(&f, f.a.item, 9, "0 seconds", "10 minutes").await;
    let mut client = connect(&f, &server).await;
    let mut prepare = turn("prepare-state");
    prepare["generate"] = json!(false);
    prepare
        .as_object_mut()
        .unwrap()
        .shift_remove("max_output_tokens");
    send(&mut client, &prepare).await;
    assert_eq!(
        event(&mut client, "error").await["error"]["code"],
        "relay_websocket_unavailable"
    );
    sqlx::query(
        "INSERT INTO relay_hosted.text_websocket_checks(item,revision,workspace_id,checked_at,valid_until,features,lifetimes)
         VALUES($1,1,$2,clock_timestamp(),clock_timestamp()+interval '10 minutes',9,1)",
    ).bind(f.a.item).bind(f.space).execute(&f.admin).await.unwrap();
    send(&mut client, &prepare).await;
    let first = relay_id(&event(&mut client, "response.created").await);
    let parent = event(&mut client, "response.completed").await;
    assert_eq!(
        at_status(&f, first).await["cache_write_usage"]["state"],
        "priced"
    );
    crate::text_cache_cases::sale(&f.admin, f.a.item, false).await;
    let mut next = turn("after-tariff-change");
    next["previous_response_id"] = parent["response"]["id"].clone();
    send(&mut client, &next).await;
    let second = relay_id(&event(&mut client, "response.created").await);
    event(&mut client, "response.completed").await;
    let policies: Vec<i16> = sqlx::query_scalar(
        "SELECT cache_policy FROM relay_hosted.text_requests WHERE id=ANY($1) ORDER BY started_at",
    )
    .bind(&[first, second][..])
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(policies, [1, 1]);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn responses_websocket_native_disconnect_never_replays_a_claimed_turn() {
    let (f, server) = fixture().await;
    qualify(&f, f.a.item, 1, "0 seconds", "10 minutes").await;
    qualify(&f, f.b.item, 1, "0 seconds", "10 minutes").await;
    let mut client = connect(&f, &server).await;
    let mut request = turn("native-disconnect");
    request["input"] = json!("Disconnect fixture.");
    send(&mut client, &request).await;
    let lost = event(&mut client, "error").await;
    let id = relay_id(&lost);
    assert_eq!(lost["error"]["code"], "relay_outcome_pending");
    assert_eq!(at_status(&f, id).await["execution"], "uncertain");
    send(&mut client, &request).await;
    let repeat = event(&mut client, "error").await;
    assert_eq!(repeat["error"]["code"], "relay_request_in_progress");
    assert_eq!(relay_id(&repeat), id);
    assert_eq!(
        f.a.provider.websocket.writes.lock().unwrap().len()
            + f.b.provider.websocket.writes.lock().unwrap().len(),
        1
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn responses_websocket_native_reports_expired_upstream_parent_without_replay() {
    for input in [
        "Expire parent upstream.",
        "Expire parent with a flat error.",
    ] {
        assert_expired_parent_without_replay(input).await;
    }
}

async fn assert_expired_parent_without_replay(input: &str) {
    let (f, server) = fixture().await;
    qualify(&f, f.a.item, 1, "0 seconds", "10 minutes").await;
    let mut client = connect(&f, &server).await;
    send(&mut client, &turn("first")).await;
    event(&mut client, "response.created").await;
    let completed = event(&mut client, "response.completed").await;

    let mut follow_up = turn("expire-parent");
    follow_up["previous_response_id"] = completed["response"]["id"].clone();
    follow_up["input"] = json!(input);
    send(&mut client, &follow_up).await;
    let refused = event(&mut client, "error").await;
    let id = relay_id(&refused);
    assert_eq!(refused["status"], 400);
    assert_eq!(refused["error"]["type"], "invalid_request_error");
    assert_eq!(refused["error"]["code"], "previous_response_not_found");
    assert_eq!(refused["error"]["param"], "previous_response_id");
    assert!(!refused.to_string().contains("supplier"));
    assert_eq!(at_status(&f, id).await["execution"], "uncertain");
    worker_metrics_cases::check_diagnostic(
        &f,
        &server.url,
        id,
        "upstream_previous_response_not_found",
        true,
    )
    .await;

    send(&mut client, &follow_up).await;
    let repeat = event(&mut client, "error").await;
    assert_eq!(repeat["error"]["code"], "relay_request_in_progress");
    assert_eq!(relay_id(&repeat), id);
    assert_eq!(f.a.provider.websocket.writes.lock().unwrap().len(), 2);
    assert_eq!(f.a.provider.websocket.upgraded.load(SeqCst), 1);
    assert_eq!(f.b.provider.websocket.upgraded.load(SeqCst), 0);

    // The uncertain attempt still holds A's slot. A new explicit turn may
    // use another qualified source, but must include its own history.
    qualify(&f, f.b.item, 1, "0 seconds", "10 minutes").await;
    let mut reset = turn("reset-with-history");
    reset["previous_response_id"] = Value::Null;
    reset["input"] = json!([
        {"role":"user","content":"Hello."},
        {"role":"assistant","content":"Ready."},
        {"role":"user","content":"Start a new chain with full history."}
    ]);
    send(&mut client, &reset).await;
    event(&mut client, "response.created").await;
    event(&mut client, "response.completed").await;
    assert_eq!(f.a.provider.websocket.upgraded.load(SeqCst), 1);
    assert_eq!(f.b.provider.websocket.upgraded.load(SeqCst), 1);
    let writes = f.b.provider.websocket.writes.lock().unwrap();
    assert_eq!(writes.len(), 1);
    assert!(writes[0].1.get("previous_response_id").is_none());
    assert_eq!(writes[0].1["input"], reset["input"]);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn responses_websocket_native_closes_at_an_upstream_connection_limit_without_replay() {
    let (f, server) = fixture().await;
    qualify(&f, f.a.item, 1, "0 seconds", "10 minutes").await;
    qualify(&f, f.b.item, 1, "0 seconds", "10 minutes").await;
    let mut client = connect(&f, &server).await;
    let mut request = turn("native-upstream-limit");
    request["input"] = json!("Expire upstream connection.");
    send(&mut client, &request).await;

    let error = event(&mut client, "error").await;
    let id = relay_id(&error);
    assert_eq!(error["status"], 400);
    assert_eq!(error["error"]["type"], "invalid_request_error");
    assert_eq!(error["error"]["code"], "websocket_connection_limit_reached");
    assert!(!error.to_string().contains("supplier"));
    let next = timeout(Duration::from_secs(2), client.next())
        .await
        .unwrap();
    assert!(
        matches!(next, Some(Ok(Message::Close(_))) | None),
        "{next:?}"
    );
    assert_eq!(at_status(&f, id).await["execution"], "uncertain");
    worker_metrics_cases::check_diagnostic(
        &f,
        &server.url,
        id,
        "upstream_websocket_connection_limit",
        true,
    )
    .await;
    assert_eq!(
        f.a.provider.websocket.writes.lock().unwrap().len()
            + f.b.provider.websocket.writes.lock().unwrap().len(),
        1
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn responses_websocket_native_answers_ping_between_billed_turns() {
    let (f, server) = fixture().await;
    qualify(&f, f.a.item, 1, "0 seconds", "10 minutes").await;
    let mut client = connect(&f, &server).await;
    let mut first = turn("native-idle-ping");
    first["input"] = json!("Ping while idle.");
    send(&mut client, &first).await;
    event(&mut client, "response.created").await;
    let completed = event(&mut client, "response.completed").await;
    timeout(
        Duration::from_secs(2),
        f.a.provider.websocket.pong.notified(),
    )
    .await
    .unwrap();
    assert_eq!(f.a.provider.websocket.writes.lock().unwrap().len(), 1);
    let mut next = turn("native-after-ping");
    next["previous_response_id"] = completed["response"]["id"].clone();
    send(&mut client, &next).await;
    event(&mut client, "response.created").await;
    event(&mut client, "response.completed").await;
    assert_eq!(f.a.provider.websocket.upgraded.load(SeqCst), 1);
    assert_eq!(f.a.provider.websocket.writes.lock().unwrap().len(), 2);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn responses_websocket_native_expires_after_thirty_idle_minutes_despite_pings() {
    use std::io::ErrorKind;
    use tokio_tungstenite::tungstenite::error::ProtocolError;

    let (f, server) = fixture().await;
    qualify(&f, f.a.item, 1, "0 seconds", "1 hour").await;
    let mut client = connect(&f, &server).await;
    send(&mut client, &turn("before-idle-expiry")).await;
    event(&mut client, "response.created").await;
    let completed = event(&mut client, "response.completed").await;

    let idle_limit = Duration::from_secs(30 * 60);
    let first_ping = Duration::from_secs(21);
    advance_idle(first_ping).await;
    answer_idle_ping(&mut client).await;
    advance_idle(idle_limit - first_ping + Duration::from_secs(1)).await;
    let closed = timeout(Duration::from_secs(2), async {
        loop {
            match client.next().await {
                Some(Ok(frame)) if frame.is_ping() || frame.is_pong() => (),
                result => return result,
            }
        }
    })
    .await
    .expect("control frames must not keep the idle socket open");
    let disconnected = match &closed {
        None
        | Some(Ok(Message::Close(_)))
        | Some(Err(
            Error::ConnectionClosed | Error::Protocol(ProtocolError::ResetWithoutClosingHandshake),
        )) => true,
        Some(Err(Error::Io(error))) => matches!(
            error.kind(),
            ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset
        ),
        _ => false,
    };
    assert!(disconnected, "{closed:?}");

    let mut reopened = connect(&f, &server).await;
    let mut next = turn("expired-parent");
    next["previous_response_id"] = completed["response"]["id"].clone();
    send(&mut reopened, &next).await;
    let refusal = event(&mut reopened, "error").await;
    assert_eq!(refusal["error"]["code"], "previous_response_not_found");
    assert!(refusal["relay_request_id"].is_null());
    assert_eq!(f.a.provider.websocket.upgraded.load(SeqCst), 1);
    assert_eq!(f.a.provider.websocket.writes.lock().unwrap().len(), 1);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn responses_websocket_native_append_only_keeps_a_megabyte_off_the_supplier_wire() {
    const HISTORY: &str = "x-relay-responses-history";
    let (f, server) =
        fixture_with(Fixture::setup_with_input_bound(ORIGIN, false, 2 * 1024 * 1024).await).await;
    let invoice = "append-only-wire";
    payment::invoice(&f.admin, f.space, f.merchant.binding, invoice, 5 * CREDIT).await;
    reconcile_paid(&f.pay, &f.merchant, &f.merchant.paid(invoice, invoice))
        .await
        .unwrap();
    qualify(&f, f.a.item, 7, "0 seconds", "1 hour").await;
    let header = axum::http::HeaderValue::from_static("append-only");
    let mut bridge = handshake(&server, Some(&f.bearer));
    bridge.headers_mut().insert(HISTORY, header.clone());
    assert_refused(bridge, 400).await;
    let mut handshake = native_handshake(&f, &server);
    handshake.headers_mut().insert(HISTORY, header);
    let mut client = connect_async(handshake.clone()).await.unwrap().0;

    let prefix = json!({"role":"developer","content":"x".repeat(1024 * 1024)});
    let mut first = turn("large-first");
    first["previous_response_id"] = Value::Null;
    first["input"] = json!([prefix, {"role":"user","content":"Look up."}]);
    first["prompt_cache_key"] = json!("fixture-conversation");
    first["include"] = json!(["reasoning.encrypted_content"]);
    first["tools"] = json!([{"type":"function","name":"lookup","parameters":{"type":"object"}}]);
    send(&mut client, &first).await;
    event(&mut client, "response.created").await;
    event(&mut client, "response.function_call_arguments.delta").await;
    let called = event(&mut client, "response.completed").await;

    // The tool result arrives just before the native parent's idle deadline.
    advance_idle(Duration::from_secs(29 * 60 + 50)).await;
    answer_idle_ping(&mut client).await;
    timeout(
        Duration::from_secs(2),
        f.a.provider.websocket.ping.notified(),
    )
    .await
    .unwrap();

    let mut full = first.clone();
    full.as_object_mut()
        .unwrap()
        .shift_remove("previous_response_id");
    full["relay_idempotency_key"] = json!("large-tool-result");
    let items = full["input"].as_array_mut().unwrap();
    items.extend(
        called["response"]["output"]
            .as_array()
            .unwrap()
            .iter()
            .cloned(),
    );
    let result = json!({"type":"function_call_output","call_id":called["response"]["output"][1]["call_id"],
        "output":"Found the fixture."});
    items.push(result.clone());

    let wire = || {
        let client = &server.bytes;
        let supplier = &f.a.listener.bytes;
        [
            client.read(),
            client.written(),
            supplier.read(),
            supplier.written(),
        ]
    };
    fn difference(after: [usize; 4], before: [usize; 4]) -> [usize; 4] {
        std::array::from_fn(|i| after[i] - before[i])
    }
    let before = wire();
    send(&mut client, &full).await;
    event(&mut client, "response.created").await;
    let done = event(&mut client, "response.completed").await;
    let [legacy_tx, legacy_rx, supplier_tx, supplier_rx] = difference(wire(), before);
    assert!(legacy_tx > 1024 * 1024);
    assert!(supplier_tx < 1024);
    assert!(legacy_rx < 2048 && supplier_rx < 2048);
    assert_eq!(
        done["response"]["output"][0]["content"][0]["text"],
        "Ready."
    );
    assert_eq!(at_status(&f, relay_id(&done)).await["cached_tokens"], "14");
    {
        let writes = f.a.provider.websocket.writes.lock().unwrap();
        assert_eq!(writes.len(), 2);
        assert_eq!(writes[0].0, writes[1].0);
        assert_eq!(
            writes[1].1["previous_response_id"],
            called["response"]["id"]
        );
        assert_eq!(writes[1].1["input"], json!([result]));
        assert_eq!(writes[0].1["tools"], writes[1].1["tools"]);
        assert_eq!(
            writes[0].1["prompt_cache_key"],
            writes[1].1["prompt_cache_key"]
        );
    }

    // An explicit native delta is small on both hops. The append-only mode
    // does not touch an explicit parent.
    let mut delta = turn("explicit-delta");
    delta["previous_response_id"] = done["response"]["id"].clone();
    delta["prompt_cache_key"] = first["prompt_cache_key"].clone();
    delta["input"] = json!("Continue.");
    let before = wire();
    send(&mut client, &delta).await;
    event(&mut client, "response.created").await;
    let final_turn = event(&mut client, "response.completed").await;
    let [native_tx, native_rx, native_supplier_tx, native_supplier_rx] = difference(wire(), before);
    assert!(native_tx < 1024 && native_supplier_tx < 1024);
    assert!(native_rx < 2048 && native_supplier_rx < 2048);
    assert_eq!(
        at_status(&f, relay_id(&final_turn)).await["cached_tokens"],
        "14"
    );
    // Both continuations inherit 16 input (14 cached) and 4 output, not the
    // original megabyte or the previous turn's unused output allowance.
    let bounds: Vec<i32> = sqlx::query_scalar(
        "SELECT input_bound FROM relay_hosted.text_requests WHERE workspace_id=$1 ORDER BY started_at",
    )
    .bind(f.space)
    .fetch_all(&f.admin)
    .await
    .unwrap();
    {
        let writes = f.a.provider.websocket.writes.lock().unwrap();
        let frame = |n: usize| serde_json::to_vec(&writes[n].1).unwrap().len() as i32;
        assert_eq!(bounds, [frame(0), frame(1) + 20, frame(2) + 20]);
    }
    println!(
        "full replay client→Relay {legacy_tx} B, Relay→provider {supplier_tx} B; \
         explicit delta client→Relay {native_tx} B, Relay→provider {native_supplier_tx} B, \
         provider→Relay {native_supplier_rx} B, Relay→client {native_rx} B"
    );

    // Recovery remains tied to the original body, not a live inferred parent.
    let mut reopened = connect_async(handshake).await.unwrap().0;
    send(&mut reopened, &full).await;
    let duplicate = event(&mut reopened, "error").await;
    assert_eq!(
        duplicate["error"]["code"],
        "relay_request_result_unavailable"
    );
    assert_eq!(relay_id(&duplicate), relay_id(&done));
    assert_eq!(f.a.provider.websocket.writes.lock().unwrap().len(), 3);
    assert_eq!(f.a.provider.websocket.upgraded.load(SeqCst), 1);
    assert_eq!(f.b.provider.websocket.upgraded.load(SeqCst), 0);
}
