use super::*;

pub(super) const PROMPT: &str = "Continue this synthetic decode across hops.";
const FIRST: &str = "/+4=";
const FIRST_REQUEST: &str = "_-4=";
const SECOND: &str = "+w==";
const SECOND_REQUEST: &str = "-w";

fn body(token: Option<&str>, cap: i32) -> Value {
    let mut request = hosted_probe_body(WireApi::Gemini, GEMINI, PROMPT, cap, false);
    request["generationConfig"]["responseModalities"] = json!(["TEXT"]);
    request["generationConfig"]["thinkingConfig"] = json!({"thinkingLevel":"high"});
    if let Some(token) = token {
        request["continuationToken"] = json!(token);
    }
    request
}

fn candidate(reason: &str, token: Option<&str>) -> Value {
    let mut value = gemini_candidate();
    value["finishReason"] = json!(reason);
    if let Some(token) = token {
        value["continuationToken"] = json!(token);
    }
    value
}

pub(super) fn supplier(s: &Provider, stream: bool, request: &Value) -> Response {
    let token = request["continuationToken"].as_str();
    match (stream, token) {
        (false, None) => {
            assert_eq!(request, &body(None, 64));
            super::supplier(
                s,
                false,
                json!({"candidates":[candidate("CONTINUATION", Some(FIRST))],
                    "usageMetadata":gemini_counts()}),
            )
        }
        (true, Some(FIRST_REQUEST)) => {
            s.sends.fetch_add(1, SeqCst);
            s.stream.lock().unwrap().take().unwrap().respond_to(request)
        }
        (false, Some(SECOND_REQUEST)) => {
            assert_eq!(request, &body(Some(SECOND_REQUEST), 128));
            super::supplier(
                s,
                false,
                json!({"candidates":[candidate("STOP", None)],"usageMetadata":{
                    "promptTokenCount":72,"cachedContentTokenCount":68,
                    "candidatesTokenCount":3,"totalTokenCount":75
                }}),
            )
        }
        _ => panic!("unexpected continuation request"),
    }
}

async fn call(f: &Fixture, key: &str, op: &str, stream: bool, body: &Value) -> reqwest::Response {
    call_at(f, &f.server, key, op, stream, body).await
}

async fn call_at(
    f: &Fixture,
    worker: &Listener,
    key: &str,
    op: &str,
    stream: bool,
    body: &Value,
) -> reqwest::Response {
    let path = hosted_text_path(WireApi::Gemini, GEMINI, stream).unwrap();
    f.http
        .post(format!("{}{path}", worker.url))
        .header("x-goog-api-key", key)
        .header("idempotency-key", op)
        .json(body)
        .send()
        .await
        .unwrap()
}

async fn unavailable(reply: reqwest::Response) {
    assert!(!reply.headers().contains_key("x-request-id"));
    continuation_error(reply).await;
}

async fn continuation_error(reply: reqwest::Response) {
    assert_eq!(reply.status(), 400);
    assert_eq!(
        reply.json::<Value>().await.unwrap()["error"]["message"],
        "relay_continuation_unavailable"
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn gemini_continuation_crosses_workers_and_preserves_supplier_context_and_usage() {
    let mut f = Fixture::new().await;
    let a = qualify_native(&f, WireApi::Gemini, GEMINI).await;
    let qualify = StreamWriter::arm(&a, "text/event-stream");
    for frame in gemini_frames() {
        qualify.write(frame);
    }
    drop(qualify);
    text_stream_fixture::check(&f, &qualifier(&f).await, Uuid::new_v4(), a.item)
        .await
        .unwrap();

    let first = call(&f, &f.bearer, "decode-first", false, &body(None, 64)).await;
    assert_eq!(first.status(), 200);
    let first_id = request_id(&first);
    let first_body = first.json::<Value>().await.unwrap();
    assert_eq!(
        first_body["candidates"][0],
        candidate("CONTINUATION", Some(FIRST))
    );
    let first_receipt = receipt(&f, first_id).await;
    assert_eq!(first_receipt["execution"], "incomplete");
    assert_usage(&first_receipt, "6");
    let worker_b = Listener::start(
        inference::router(
            db::connect(&fixture_config(), &f._cluster.dsn("route_worker"))
                .await
                .unwrap(),
            &f.origin,
            f.vault.clone(),
            OutboundPolicy::default(),
            inference::WorkerOptions::default(),
        )
        .await
        .unwrap(),
    )
    .await;

    let backup = prepare_native(&f, WireApi::Gemini, GEMINI).await;
    let second = body(Some(FIRST_REQUEST), 64);
    let (_, other_key) = issue(&f.admin, f.scope, f.space).await;
    unavailable(call(&f, &other_key, "wrong-key", true, &second).await).await;
    let mut changed = second.clone();
    changed["contents"][0]["parts"][0]["text"] = json!("Different input.");
    unavailable(call(&f, &f.bearer, "wrong-prompt", true, &changed).await).await;
    let mut changed = second.clone();
    changed["generationConfig"]["thinkingConfig"]["thinkingLevel"] = json!("LOW");
    unavailable(call(&f, &f.bearer, "wrong-config", true, &changed).await).await;
    unavailable(
        call(
            &f,
            &f.bearer,
            "wrong-cap",
            true,
            &body(Some(FIRST_REQUEST), 65),
        )
        .await,
    )
    .await;

    let writer = StreamWriter::arm_for(&a, "text/event-stream", Some(second.clone()));
    let chunk = data(json!({"candidates":[gemini_candidate()]}));
    writer.write(chunk.clone());
    let mut streamed = call_at(&f, &worker_b, &f.bearer, "decode-second", true, &second)
        .await
        .error_for_status()
        .unwrap();
    let second_id = request_id(&streamed);
    read_prefix(&mut streamed, &chunk).await;
    let in_progress = call(&f, &f.bearer, "decode-second", true, &second).await;
    assert_eq!(in_progress.status(), 409);
    assert_eq!(request_id(&in_progress), second_id);
    assert_eq!(
        in_progress.json::<Value>().await.unwrap()["error"]["message"],
        "relay_request_in_progress"
    );
    let end = data(json!({"candidates":[candidate("MAX_TOKENS", Some(SECOND))]}));
    let usage = data(
        json!({"usageMetadata":{"promptTokenCount":14,"cachedContentTokenCount":10,
        "candidatesTokenCount":3,"thoughtsTokenCount":55,"totalTokenCount":72}}),
    );
    writer.write(end.clone());
    writer.write(usage.clone());
    let third = body(Some(SECOND_REQUEST), 128);
    unavailable(call(&f, &f.bearer, "unfinished-parent", false, &third).await).await;
    drop(writer);
    assert_eq!(
        streamed.bytes().await.unwrap(),
        [end.as_ref(), usage.as_ref()].concat()
    );
    let second_receipt = receipt(&f, second_id).await;
    assert_eq!(second_receipt["execution"], "incomplete");
    assert_eq!(second_receipt["basis"], "provider_final");
    assert_eq!(second_receipt["input_tokens"], "14");
    assert_eq!(second_receipt["cached_tokens"], "10");
    assert_eq!(second_receipt["output_tokens"], "58");
    let (item, input): (Uuid, i32) = sqlx::query_as(
        "SELECT c.item,r.input_bound FROM relay_hosted.gemini_continuation_inputs c
         JOIN relay_hosted.text_requests r ON r.id=c.request_id WHERE r.id=$1",
    )
    .bind(second_id)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert_eq!(item, a.item);
    assert!(input as usize >= second.to_string().len() + 64);

    unavailable(
        call(
            &f,
            &f.bearer,
            "cap-not-raised",
            false,
            &body(Some(SECOND_REQUEST), 64),
        )
        .await,
    )
    .await;
    let final_hop = call(&f, &f.bearer, "decode-third", false, &third).await;
    assert_eq!(final_hop.status(), 200);
    let third_id = request_id(&final_hop);
    assert_eq!(
        final_hop.json::<Value>().await.unwrap()["candidates"][0]["finishReason"],
        "STOP"
    );
    let third_receipt = receipt(&f, third_id).await;
    assert_eq!(third_receipt["execution"], "completed");
    assert_eq!(third_receipt["input_tokens"], "72");
    assert_eq!(third_receipt["cached_tokens"], "68");
    assert_eq!(third_receipt["output_tokens"], "3");

    let (reserved, eligible): (Vec<Uuid>, Vec<Uuid>) = sqlx::query_as(
        "SELECT r.supply_items, ARRAY(SELECT s.id FROM relay_hosted.text_request_api_supply(r,o,clock_timestamp()) s)
         FROM relay_hosted.text_requests r JOIN relay_hosted.text_offers o ON o.id=r.offer_id WHERE r.id=$1",
    )
    .bind(third_id)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(reserved.contains(&backup.item));
    assert_eq!(eligible, [a.item]);
    assert_eq!(
        a.provider.sends.load(SeqCst),
        2 + 3,
        "two checks and three hops"
    );
    assert_eq!(backup.provider.sends.load(SeqCst), 1, "qualification only");

    // Expiry after reservation also fences the physical claim.
    let mut lock = f.admin.begin().await.unwrap();
    lock_source(&mut *lock, a.id).await;
    let resume = call_at(&f, &worker_b, &f.bearer, "expired-at-claim", true, &second);
    let expire = async {
        wait_for_worker(&f.admin, "claim_text_candidate", Some("advisory"), 0.0).await;
        assert_eq!(
            sqlx::query("UPDATE relay_hosted.gemini_continuation_bindings SET expires_at=clock_timestamp() WHERE parent_id=$1")
                .bind(first_id)
                .execute(&mut *lock)
                .await
                .unwrap()
                .rows_affected(),
            1
        );
        lock.commit().await.unwrap();
    };
    let (expired, ()) = tokio::join!(resume, expire);
    let expired_id = request_id(&expired);
    continuation_error(expired).await;
    assert_eq!(receipt(&f, expired_id).await["accounting"], "released");
    text_stream_fixture::wait_for_unclaimed_diagnostic(
        &f,
        expired_id,
        "relay_continuation_unavailable",
    )
    .await;
    assert_eq!(inference::reconcile_due(&f.worker).await.unwrap(), 0);
    let retained: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM relay_hosted.gemini_continuation_bindings WHERE parent_id=$1)",
    )
    .bind(first_id)
    .fetch_one(&f.admin)
    .await
    .unwrap();
    assert!(!retained);
    unavailable(call(&f, &f.bearer, "expired-new", true, &second).await).await;

    sqlx::query(
        "INSERT INTO relay_hosted.source_model_blocks(installation_id,source_id,model)
         SELECT installation_id,$1,$2 FROM relay_hosted.service_control",
    )
    .bind(a.id)
    .bind(GEMINI)
    .execute(&f.admin)
    .await
    .unwrap();
    unavailable(call(&f, &f.bearer, "retired-supplier", false, &third).await).await;
    assert_eq!(
        call(&f, &f.bearer, "ordinary", false, &body(None, 64))
            .await
            .status(),
        200
    );
    assert_eq!(
        a.provider.sends.load(SeqCst),
        5,
        "two checks and three hops"
    );
    assert_eq!(
        backup.provider.sends.load(SeqCst),
        2,
        "check and fresh request only"
    );

    drop(worker_b);
    f.restart().await;
    let repeat = call(&f, &f.bearer, "decode-third", false, &third).await;
    assert_eq!(repeat.status(), 409);
    assert_eq!(request_id(&repeat), third_id);
    assert_eq!(
        repeat.json::<Value>().await.unwrap()["error"]["message"],
        "relay_request_result_unavailable"
    );
    let conflict = call(
        &f,
        &f.bearer,
        "decode-third",
        false,
        &body(Some(SECOND_REQUEST), 129),
    )
    .await;
    assert_eq!(conflict.status(), 409);
    assert!(!conflict.headers().contains_key("x-request-id"));
    assert_eq!(
        conflict.json::<Value>().await.unwrap()["error"]["message"],
        "relay_idempotency_conflict"
    );
    unavailable(call(&f, &f.bearer, "new-worker", false, &third).await).await;
    let requests: i64 = sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_requests")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(requests, 5);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn gemini_continuation_rejects_an_ambiguous_token_after_restart() {
    let mut f = Fixture::new().await;
    let source = qualify_native(&f, WireApi::Gemini, GEMINI).await;
    for op in ["decode-a", "decode-b"] {
        let first = call(&f, &f.bearer, op, false, &body(None, 64)).await;
        assert_eq!(first.status(), 200);
        assert_eq!(
            first.json::<Value>().await.unwrap()["candidates"][0]["continuationToken"],
            FIRST
        );
    }
    let tags: Vec<(i32, bool)> = sqlx::query_as(
        "SELECT octet_length(token_tag),ambiguous FROM relay_hosted.gemini_continuation_bindings WHERE key_id=$1",
    )
    .bind(f.key)
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(tags, [(32, true)]);

    f.restart().await;
    unavailable(
        call(
            &f,
            &f.bearer,
            "ambiguous",
            false,
            &body(Some(FIRST_REQUEST), 64),
        )
        .await,
    )
    .await;
    assert_eq!(
        source.provider.sends.load(SeqCst),
        3,
        "one check, two initial hops"
    );
    let requests: i64 = sqlx::query_scalar("SELECT count(*) FROM relay_hosted.text_requests")
        .fetch_one(&f.admin)
        .await
        .unwrap();
    assert_eq!(requests, 2);
}
