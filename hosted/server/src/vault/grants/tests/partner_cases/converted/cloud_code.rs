use super::*;

mod claim {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/text_claim_fixture.rs"
    ));
}

const HOST: &str = "cloudcode-pa.googleapis.com";
const POST: &str = "POST /v1internal:generateContent";
const STREAM: &str = "POST /v1internal:streamGenerateContent?alt=sse";
const SIGNATURE: &str = "c2lnbmVk";

fn part(tool: bool) -> Value {
    if tool {
        json!({"functionCall":{"id":"call_1","name":"echo","args":{"value":"OK"}},
               "thoughtSignature":SIGNATURE})
    } else {
        json!({"text":"done"})
    }
}

fn usage() -> Value {
    json!({"promptTokenCount":8,"cachedContentTokenCount":2,"candidatesTokenCount":1,
           "totalTokenCount":9})
}

fn frames(tool: bool, cut: bool) -> Vec<u8> {
    let mut events = vec![json!({
        "modelVersion":"model",
        "candidates":[{"index":0,"content":{"role":"model","parts":[part(tool)]}}],
        "usageMetadata":{"promptTokenCount":8,"cachedContentTokenCount":2}
    })];
    if !cut {
        events.push(json!({"candidates":[{"index":0,"finishReason":"STOP"}]}));
    }
    // This is an independent event after the candidate, not part of STOP.
    events.push(json!({"usageMetadata":usage()}));
    events
        .into_iter()
        .map(|v| format!("data: {}\n\n", json!({"response":v})))
        .collect::<String>()
        .into_bytes()
}

fn catalog() -> oauth_peer::WireStep {
    let catalog = json!({"models":{"model":{
        "maxTokens":32768,"maxOutputTokens":2048,"quotaInfo":{"remainingFraction":0.46}
    }}});
    (
        HOST.into(),
        "POST /v1internal:fetchAvailableModels".into(),
        200,
        "application/json",
        catalog.to_string().into_bytes(),
    )
}

pub(super) fn script(scenario: Scenario) -> Vec<oauth_peer::WireStep> {
    let tool = json!({"response":{"modelVersion":"model","usageMetadata":usage(),
        "candidates":[{"index":0,"content":{"role":"model","parts":[part(true)]},"finishReason":"STOP"}]}});
    let step = |path: &str, mime, bytes| (HOST.into(), path.into(), 200, mime, bytes);
    let json = |path, body: &Value| step(path, "application/json", body.to_string().into_bytes());
    let mut steps = vec![
        catalog(),
        json(POST, &tool),
        step(STREAM, "text/event-stream", frames(true, false)),
    ];
    if matches!(scenario, Scenario::Tools) {
        steps.push(json(POST, &tool));
    }
    steps.push(step(
        STREAM,
        "text/event-stream",
        frames(false, matches!(scenario, Scenario::Eof)),
    ));
    steps
}

fn continuation_script() -> Vec<oauth_peer::WireStep> {
    let mut response = json!({"response":{"modelVersion":"model","usageMetadata":usage(),
        "candidates":[{"index":0,"content":{"role":"model","parts":[part(false)]},"finishReason":"STOP"}]}});
    let post = |status, body: &Value| {
        (
            HOST.into(),
            POST.into(),
            status,
            "application/json",
            body.to_string().into_bytes(),
        )
    };
    let stream = || {
        (
            HOST.into(),
            STREAM.into(),
            200,
            "text/event-stream",
            frames(false, false),
        )
    };
    let probe = post(200, &response);
    let candidate = &mut response["response"]["candidates"][0];
    candidate["finishReason"] = json!("CONTINUATION");
    candidate["continuationToken"] = json!("/+4=");
    vec![
        catalog(),
        probe,
        stream(),
        post(415, &json!({})),
        post(200, &response),
        stream(),
    ]
}

fn decompress(request: &oauth_peer::Request) -> Vec<u8> {
    use std::io::Read;
    assert!(
        request
            .headers
            .to_ascii_lowercase()
            .contains("content-encoding: gzip")
    );
    let mut bytes = Vec::new();
    flate2::read::GzDecoder::new(request.body.as_slice())
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn native_cloud_code_continuation_and_gzip_retry_settle_per_turn_across_workers() {
    use zenith_relay_core::gateway::hosted::hosted_probe_body;
    let (cluster, admin, disabled) = fixture().await;
    let (vault, source) = browser::google_source(&admin, disabled, Antigravity).await;
    let endpoint = Antigravity.hosted_endpoint_for(Gemini).unwrap();
    text_store::install_roles(&cluster, &admin).await;
    let cfg = Config::parse(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/config.example.toml"
    )))
    .unwrap();
    let pool = async |role: &str| db::connect(&cfg, &cluster.dsn(role)).await.unwrap();
    let qualifier = pool("route_qualifier").await;
    let (scope, space) = workspace(&admin).await;
    let bearer = key(&admin, scope, space).await;
    let other = key(&admin, scope, space).await;
    let item = Uuid::new_v4();
    let (http, peer) = oauth_peer::serve_bytes(continuation_script(), "").await;
    let (_, mut policy) = device_intake::saved_binding(source, &endpoint, true);
    policy.fixture_client = Some(http);
    let spec = json!({
        "id":item,"scope":scope,"source":source,"source_label":"Fixture","endpoint":endpoint,
        "model":"model","provider_revision":1,"proxy_revision":0,"uses_proxy":false,
        "max_input_bytes":32768,"max_output_tokens":64,"tokens_per_byte":1,"overhead_tokens":0,
        "close_after_s":65,"valid_for_s":3600
    });
    let check =
        async |profile: &Value| qualify(&cluster, &qualifier, &vault, &policy, profile).await;
    check(&spec).await.unwrap();
    publish_included(&admin, item).await;
    check(&json!({"id":Uuid::new_v4(),"scope":scope,"stream_inventory":item}))
        .await
        .unwrap();
    fund(&admin, space, &pool("route_payment").await).await;

    let app = controlled_worker(&pool("route_worker").await, &vault, &policy).await;
    let mut body = hosted_probe_body(Gemini, "model", &"fixture ".repeat(1400), 64, false);
    let first = call(&app, &bearer, "decode", &body, 200).await;
    let first: Value = serde_json::from_str(&first).unwrap();
    assert_eq!(first["candidates"][0]["finishReason"], "CONTINUATION");
    assert_eq!(first["candidates"][0]["continuationToken"], "/+4=");
    payment::assert_wallet(&admin, space, CREDIT - 24, 3).await;
    let parent =
        serde_json::from_value(observed_turns(&admin, 1).await[0]["request_id"].clone()).unwrap();
    drop(app);

    let next = controlled_worker(&pool("route_worker").await, &vault, &policy).await;
    body["stream"] = json!(true);
    body["continuationToken"] = json!("_-4=");
    let mut changed = body.clone();
    changed["contents"][0]["parts"][0]["text"] = json!("unrelated");
    for (caller, op, request) in [(&other, "foreign", &body), (&bearer, "changed", &changed)] {
        assert!(
            call(&next, caller, op, request, 400)
                .await
                .contains("relay_continuation_unavailable")
        );
    }
    let stream = call(&next, &bearer, "resume", &body, 200).await;
    assert!(stream.contains("STOP") && stream.contains("usageMetadata"));
    call(&next, &bearer, "resume", &body, 409).await;
    payment::assert_wallet(&admin, space, CREDIT - 48, 5).await;
    let expired = claim::expire_gemini_at_claim(
        &admin,
        source,
        parent,
        next.oneshot(request(&bearer, "expired-at-claim", &body)),
    )
    .await
    .unwrap();
    assert_eq!(expired.status(), 400);
    let rid = expired.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let error: Value =
        serde_json::from_slice(&to_bytes(expired.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(error["error"]["message"], "relay_continuation_unavailable");
    claim::wait_for_diagnostic_link(&admin, rid, "relay_continuation_unavailable", false).await;
    payment::assert_wallet(&admin, space, CREDIT - 48, 7).await;
    let claims: i32 = sqlx::query_scalar(
        "SELECT cardinality(claims) FROM relay_hosted.partner_claim_windows WHERE connection_id=$1",
    )
    .bind(source)
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(claims, 2);
    let sends = peer.await.unwrap();
    assert_eq!(sends.len(), 6);
    verify_continuation(&admin, &sends[3..], &body).await;
}

async fn verify_continuation(db: &PgPool, sends: &[oauth_peer::Request], body: &Value) {
    let [compressed, plain, resumed] = sends else {
        panic!("expected one 415, one plain retry and one resumed decode");
    };
    assert_eq!(decompress(compressed), plain.body);
    let first: Value = serde_json::from_slice(&plain.body).unwrap();
    let decoded = decompress(resumed);
    let last: Value = serde_json::from_slice(&decoded).unwrap();
    assert!(first["request"].get("continuationToken").is_none());
    assert_eq!(last["request"]["continuationToken"], "_-4=");
    for payload in [&first, &last] {
        assert_eq!(payload["request"]["contents"], body["contents"]);
        assert!(!payload.to_string().contains("client-fixture-dialog"));
    }
    for path in [
        "/request/sessionId",
        "/request/labels/cascade_id",
        "/request/labels/trajectory_id",
    ] {
        assert!(first.pointer(path).is_some());
        assert_eq!(first.pointer(path), last.pointer(path));
    }
    let rows = observed_turns(db, 2).await;
    for (row, sent) in rows.iter().zip([compressed, resumed]) {
        assert_eq!(row["encoding"], "gzip");
        assert_eq!(row["body_bytes"], sent.body.len());
        // Gemini resumes decoding, not the input history.
        assert_eq!(row["delivery"], "full");
        assert_eq!(row["cached_input_tokens"], 2);
    }
    assert_eq!(rows[0]["physical_sends"], 2);
    assert_eq!(rows[0]["uncompressed_bytes"], plain.body.len());
    assert_eq!(rows[0]["plain_retry_bytes"], plain.body.len());
    assert_eq!(
        rows[0]["total_body_bytes"],
        compressed.body.len() + plain.body.len()
    );
    assert_eq!(rows[1]["dialog_tag"], rows[0]["dialog_tag"]);
    assert_eq!(rows[1]["source_changed"], false);
    assert_eq!(rows[1]["worker_changed"], true);
    assert_eq!(rows[1]["physical_sends"], 1);
    assert_eq!(rows[1]["uncompressed_bytes"], decoded.len());
    assert_eq!(rows[1]["total_body_bytes"], resumed.body.len());
    assert!(rows[1]["plain_retry_bytes"].is_null());
}

pub(super) fn verify(requests: &[oauth_peer::Request]) {
    for req in requests {
        assert!(req.headers.contains("Bearer fixture-private-original"));
        assert!(!req.headers.contains("idempotency-key"));
        assert!(!req.headers.contains("client-fixture-dialog"));
        let payload: Value = serde_json::from_slice(&req.body).unwrap();
        assert!(!payload.to_string().contains("client-fixture-dialog"));
        assert_eq!(payload["project"], "fixture-project");
        assert_eq!(payload["model"], "model");
        let inner = &payload["request"];
        assert!(inner["contents"].is_array());
        assert!(inner.get("input").is_none() && inner.get("messages").is_none());
        assert!(inner.get("continuationToken").is_none());
        assert_eq!(inner["generationConfig"]["maxOutputTokens"], 64);
        assert_eq!(inner["tools"][0]["functionDeclarations"][0]["name"], "echo");
    }
    let first: Value = serde_json::from_slice(&requests[2].body).unwrap();
    let last: Value = serde_json::from_slice(&requests.last().unwrap().body).unwrap();
    for path in [
        "/request/sessionId",
        "/request/labels/cascade_id",
        "/request/labels/trajectory_id",
    ] {
        assert!(first.pointer(path).is_some());
        assert_eq!(first.pointer(path), last.pointer(path));
    }
    let history = &last["request"]["contents"];
    assert_eq!(history[1]["parts"][0]["thoughtSignature"], SIGNATURE);
    assert_eq!(history[2]["parts"][0]["functionResponse"]["name"], "echo");
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn responses_qualification_tools_and_settlement() {
    run(Responses, Gemini, Scenario::Tools).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn responses_eof_keeps_confirmed_usage() {
    run(Responses, Gemini, Scenario::Eof).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn responses_worker_loss_does_not_repeat_dispatch() {
    run(Responses, Gemini, Scenario::WorkerLoss).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn chat_qualification_tools_and_settlement() {
    run(ChatCompletions, Gemini, Scenario::Tools).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn chat_eof_keeps_confirmed_usage() {
    run(ChatCompletions, Gemini, Scenario::Eof).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
async fn chat_worker_loss_does_not_repeat_dispatch() {
    run(ChatCompletions, Gemini, Scenario::WorkerLoss).await;
}
