use super::*;
use axum::http::StatusCode;
use zenith_relay_core::gateway::hosted::HostedTextRequest;

pub(super) fn supplier(
    s: &Provider,
    uri: axum::http::Uri,
    headers: HeaderMap,
    body: Value,
) -> Response {
    assert_eq!(uri.query(), Some("beta=true"));
    assert_eq!(headers["anthropic-beta"], MESSAGES_THREAD_BETA);
    assert_eq!(headers["anthropic-version"], MESSAGES_VERSION);
    assert_eq!(headers["x-api-key"], "fixture-supplier");
    assert!(!headers.contains_key("idempotency-key"));
    assert!(!headers.contains_key("authorization"));
    s.sends.fetch_add(1, SeqCst);
    if body["messages"][0]["content"] == "Missing provider thread." {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({
                "type":"error","error":{"type":"not_found_error","message":"private supplier data",
                "details":{"error_code":"thread_not_found","provider_trace":"private"}}
            })),
        )
            .into_response();
    }
    if body["stream"] == true {
        return s
            .stream
            .lock()
            .unwrap()
            .take()
            .expect("thread SSE fixture")
            .respond_to(&body);
    }
    let mut reply = messages_reply();
    reply["id"] = json!(format!("msg_thread_{}", Uuid::new_v4().simple()));
    if body.get("cache_control").is_some() {
        reply["usage"]["cache_creation_input_tokens"] = json!(7);
        reply["usage"]["cache_creation"] =
            json!({"ephemeral_5m_input_tokens":7,"ephemeral_1h_input_tokens":0});
    }
    Json(reply).into_response()
}

async fn record_mode(f: &Fixture, source: &Source, streaming: bool, policy: i16, supported: bool) {
    sqlx::query(
        "INSERT INTO relay_hosted.text_message_thread_checks(item,revision,workspace_id,streaming,cache_policy,checked_at,valid_until,supported)
         VALUES ($1,1,$2,$3,$4,now(),now()+interval '10 minutes',$5)",
    )
    .bind(source.item)
    .bind(f.space)
    .bind(streaming)
    .bind(policy)
    .bind(supported)
    .execute(&f.admin)
    .await
    .unwrap();
}

async fn qualify_sse(f: &Fixture, source: &Source) {
    let writer = StreamWriter::arm(source, "text/event-stream");
    for frame in message_frames() {
        writer.write(frame);
    }
    text_stream_fixture::check(f, &qualifier(f).await, Uuid::new_v4(), source.item)
        .await
        .unwrap();
}

fn turn(thread: Value, input: &str, stream: bool, cached: bool) -> Value {
    let mut request = hosted_probe_body(WireApi::Messages, CLAUDE, input, 64, stream);
    request["thread"] = thread;
    if cached {
        request["cache_control"] = json!({"type":"ephemeral","ttl":"5m"});
    }
    request
}

fn next(id: &str, input: &str, stream: bool, cached: bool) -> Value {
    turn(
        json!({"type":"continue","previous_message_id":id}),
        input,
        stream,
        cached,
    )
}

fn send(f: &Fixture, op: &str, body: &Value, key: &str) -> reqwest::RequestBuilder {
    f.http
        .post(format!("{}/v1/messages?beta=true", f.server.url))
        .header("x-api-key", key)
        .header("anthropic-version", MESSAGES_VERSION)
        .header("anthropic-beta", MESSAGES_THREAD_BETA)
        .header("idempotency-key", op)
        .json(body)
}

async fn error(reply: reqwest::Response, status: u16, code: &str) {
    let actual = reply.status();
    assert_eq!(reply.headers()["x-should-retry"], "false");
    let body: Value = reply.json().await.unwrap();
    assert_eq!(actual, status, "{body}");
    assert_eq!(body["error"]["message"], code, "{body}");
    if code.starts_with("thread_") {
        assert_eq!(
            body["error"]["details"],
            json!({"error_code":code}),
            "{body}"
        );
    } else {
        assert!(body["error"].get("details").is_none(), "{body}");
    }
}

async fn json_turn(f: &Fixture, op: &str, body: &Value) -> (Uuid, Value) {
    let reply = send(f, op, body, &f.bearer).send().await.unwrap();
    let status = reply.status();
    let id = reply.headers().get("x-request-id").cloned();
    let body: Value = reply.json().await.unwrap();
    assert_eq!(status, 200, "{body}");
    (
        Uuid::parse_str(id.unwrap().to_str().unwrap()).unwrap(),
        body,
    )
}

async fn catalog(f: &Fixture) -> Value {
    let body: Value = f
        .http
        .get(format!("{}/v1/models", f.server.url))
        .bearer_auth(&f.bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    body["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == CLAUDE)
        .unwrap()["message_threads"]
        .clone()
}

async fn missing_at_supplier(f: &Fixture, create: &Value, cached: bool) {
    let (_, initial) = json_turn(f, "missing-create", create).await;
    let missing = next(
        initial["id"].as_str().unwrap(),
        "Missing provider thread.",
        false,
        cached,
    );
    let refused = send(f, "supplier-expired", &missing, &f.bearer)
        .send()
        .await
        .unwrap();
    let id = request_id(&refused);
    error(refused, 404, "thread_not_found").await;
    let rejected = receipt(f, id).await;
    assert_eq!(rejected["execution"], "failed");
    assert_eq!(rejected["charge_micro_usd"], "0");
    error(
        send(f, "retry-missing", &missing, &f.bearer)
            .send()
            .await
            .unwrap(),
        404,
        "thread_not_found",
    )
    .await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn threads_use_only_a_qualified_route_and_reserve_the_retained_context() {
    use crate::text_cache_cases::{purchase, qualify_cache, sale};
    let f = Fixture::new().await;
    let source = prepare_native_with_input_bound(&f, WireApi::Messages, CLAUDE, 4096).await;
    let spare = prepare_native_with_input_bound(&f, WireApi::Messages, CLAUDE, 4096).await;
    publish(&f.admin, source.item, 1, None).await;
    sale(&f.admin, source.item, false).await;
    for candidate in [&source, &spare] {
        qualify_sse(&f, candidate).await;
        purchase(&f.admin, candidate.item).await;
        for stream in [false, true] {
            qualify_cache(&f.admin, candidate.item, f.space, stream, false).await;
        }
    }
    let mut create = turn(json!({"type":"create"}), "Remember this.", false, true);
    create["system"] = json!("Stable test prefix. ".repeat(50));
    assert!(catalog(&f).await.is_null());
    error(
        send(&f, "unqualified", &create, &f.bearer)
            .send()
            .await
            .unwrap(),
        400,
        "thread_unsupported_request",
    )
    .await;

    record_mode(&f, &source, false, 1, true).await;
    assert_eq!(catalog(&f).await, json!({"json":["5m"],"sse":[]}));
    let (first, answer) = json_turn(&f, "first", &create).await;
    let parent = answer["id"].as_str().unwrap();
    assert_eq!(answer["usage"]["cache_creation_input_tokens"], 7);
    assert_eq!(
        receipt(&f, first).await["cache_write_usage"]["by_ttl"]["5m"],
        "7"
    );
    record_mode(&f, &spare, true, 1, true).await;
    let second = next(parent, "What did you remember?", true, true);
    error(
        send(&f, "unpinned", &second, &f.bearer)
            .send()
            .await
            .unwrap(),
        404,
        "thread_not_found",
    )
    .await;
    assert_eq!(spare.provider.sends.load(SeqCst), 2);

    record_mode(&f, &source, true, 1, true).await;
    let wrong = next(parent, "Ignore the old TTL.", false, false);
    error(
        send(&f, "changed-cache", &wrong, &f.bearer)
            .send()
            .await
            .unwrap(),
        400,
        "thread_fingerprint_mismatch",
    )
    .await;
    let mut frames = message_frames();
    let mut upstream = messages_reply();
    upstream["id"] = json!("msg_thread_sse");
    upstream["usage"]["cache_creation_input_tokens"] = json!(0);
    upstream["usage"]["cache_read_input_tokens"] = json!(420);
    frames[0] = start_frame(&mut upstream);
    let writer = StreamWriter::arm_for(&source, "text/event-stream", Some(second.clone()));
    for frame in &frames {
        writer.write(frame.clone());
    }
    let reply = send(&f, "second", &second, &f.bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let second_id = request_id(&reply);
    assert_eq!(
        reply.bytes().await.unwrap().as_ref(),
        frames.concat().as_slice()
    );
    let charged = receipt(&f, second_id).await;
    assert_eq!(charged["execution"], "completed");
    assert_eq!(charged["cached_tokens"], "420");
    let bound: (Uuid, i32) = sqlx::query_as(
        "SELECT a.item,r.input_bound FROM relay_hosted.text_requests r
         JOIN relay_hosted.text_purchase_attempts a ON a.attempt_id=r.attempt_id WHERE r.id=$1",
    )
    .bind(second_id)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    let bytes = |value: &Value| {
        HostedTextRequest::parse(
            &"/v1/messages?beta=true".parse().unwrap(),
            &serde_json::to_vec(value).unwrap(),
        )
        .unwrap()
        .input_bytes as i32
    };
    // Cache writes have their own meter; retain the full prepared input but
    // do not roll the parent's 64-token allowance into its actual reply.
    let used = answer["usage"]["output_tokens"].as_i64().unwrap() as i32;
    assert!(used < 64);
    assert_eq!(bound, (source.item, bytes(&create) + used + bytes(&second)));

    let duplicate = send(&f, "second", &second, &f.bearer).send().await.unwrap();
    assert_eq!(request_id(&duplicate), second_id);
    error(duplicate, 409, "relay_request_result_unavailable").await;
    error(
        send(&f, "branch", &second, &f.bearer).send().await.unwrap(),
        400,
        "thread_already_continued",
    )
    .await;

    let (_, third) = json_turn(
        &f,
        "third",
        &next("msg_thread_sse", "New JSON turn.", false, true),
    )
    .await;
    let third = next(
        third["id"].as_str().unwrap(),
        "Do not switch suppliers.",
        false,
        true,
    );
    missing_at_supplier(&f, &create, true).await;
    record_mode(&f, &spare, false, 1, true).await;
    f.vault
        .put(source.id, Purpose::Provider, 1, b"updated-fixture-supplier")
        .await
        .unwrap();
    error(
        send(&f, "rotated", &third, &f.bearer).send().await.unwrap(),
        404,
        "thread_not_found",
    )
    .await;
    assert_eq!(source.provider.sends.load(SeqCst), 7);
    assert_eq!(spare.provider.sends.load(SeqCst), 2);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn threads_refuse_unowned_expired_interrupted_and_concurrent_parents() {
    let f = Fixture::new().await;
    let source = qualify_native(&f, WireApi::Messages, CLAUDE).await;
    qualify_sse(&f, &source).await;
    record_mode(&f, &source, false, 0, true).await;
    record_mode(&f, &source, true, 0, true).await;
    let create = turn(
        json!({"type":"create"}),
        "Start a synthetic conversation.",
        false,
        false,
    );
    let raw = |query: &str, body: &Value| {
        f.http
            .post(format!("{}/v1/messages{query}", f.server.url))
            .bearer_auth(&f.bearer)
            .header("anthropic-version", MESSAGES_VERSION)
            .json(body)
    };
    let mut normal = create.clone();
    normal.as_object_mut().unwrap().remove("thread");
    for request in [
        raw("", &create),
        raw("?beta=true", &normal),
        raw("", &normal).header("anthropic-beta", MESSAGES_THREAD_BETA),
    ] {
        error(request.send().await.unwrap(), 400, "relay_invalid_request").await;
    }

    missing_at_supplier(&f, &create, false).await;

    let (first, initial) = json_turn(&f, "first", &create).await;
    let parent = initial["id"].as_str().unwrap();
    let mut hold = f.admin.begin().await.unwrap();
    lock_source(&mut *hold, source.id).await;
    let json = next(parent, "Must not dispatch without evidence.", false, false);
    let pending = tokio::spawn(send(&f, "withdrawn", &json, &f.bearer).send());
    wait_for_worker(&f.admin, "claim_text_candidate", Some("advisory"), 0.0).await;
    record_mode(&f, &source, false, 0, false).await;
    hold.commit().await.unwrap();
    let refused = pending.await.unwrap().unwrap();
    let id = request_id(&refused);
    error(refused, 503, "relay_not_dispatched").await;
    assert_eq!(receipt(&f, id).await["basis"], "not_sent");
    assert_eq!(catalog(&f).await, json!({"json":[],"sse":["plain"]}));

    let (_, other) = issue(&f.admin, f.scope, f.space).await;
    let streamed = next(parent, "Once only.", true, false);
    error(
        send(&f, "foreign", &streamed, &other).send().await.unwrap(),
        404,
        "thread_not_found",
    )
    .await;
    let mut wrong_model = streamed.clone();
    wrong_model["model"] = json!("foreign-model");
    error(
        send(&f, "wrong-model", &wrong_model, &f.bearer)
            .send()
            .await
            .unwrap(),
        404,
        "thread_not_found",
    )
    .await;

    let writer = StreamWriter::arm_for(&source, "text/event-stream", Some(streamed.clone()));
    let mut synthetic = messages_reply();
    synthetic["id"] = json!("msg_missing_terminal");
    let start = start_frame(&mut synthetic);
    writer.write(start.clone());
    let mut response = send(&f, "active", &streamed, &f.bearer)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let active = request_id(&response);
    read_prefix(&mut response, &start).await;
    error(
        send(&f, "concurrent", &streamed, &f.bearer)
            .send()
            .await
            .unwrap(),
        400,
        "thread_continue_in_flight",
    )
    .await;
    let repeated = send(&f, "active", &streamed, &f.bearer)
        .send()
        .await
        .unwrap();
    assert_eq!(request_id(&repeated), active);
    error(repeated, 409, "relay_request_in_progress").await;
    drop(writer);
    let tail = response.text().await.unwrap();
    assert!(tail.contains("relay_outcome_pending") && !tail.contains("message_stop"));
    assert_eq!(receipt(&f, active).await["execution"], "uncertain");
    let not_ready = next("msg_missing_terminal", "Must not forward.", false, false);
    error(
        send(&f, "interrupted", &not_ready, &f.bearer)
            .send()
            .await
            .unwrap(),
        404,
        "thread_not_found",
    )
    .await;
    assert_eq!(source.provider.sends.load(SeqCst), 6);

    sqlx::query(
        "UPDATE relay_hosted.text_message_threads SET expires_at=now() WHERE request_id=$1",
    )
    .bind(first)
    .execute(&f.admin)
    .await
    .unwrap();
    inference::reconcile_due(&f.worker).await.unwrap();
    error(
        send(&f, "expired", &streamed, &f.bearer)
            .send()
            .await
            .unwrap(),
        404,
        "thread_not_found",
    )
    .await;
    assert_eq!(receipt(&f, first).await["execution"], "completed");
}
