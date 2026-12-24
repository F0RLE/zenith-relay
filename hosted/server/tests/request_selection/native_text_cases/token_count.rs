use super::*;
use axum::http::{StatusCode, Uri};
use zenith_relay_core::gateway::hosted::HOSTED_TEXT_BODY_BYTES;

const CLAUDE_PATH: &str = "/v1/messages/count_tokens";
const GEMINI_PATH: &str = "/v1beta/models/fixture-gemini:countTokens";
const RESPONSES_PATH: &str = "/v1/responses/input_tokens";

pub(super) async fn messages_supplier(
    State(s): State<Arc<Provider>>,
    uri: Uri,
    headers: HeaderMap,
    Json(value): Json<Value>,
) -> Response {
    native_headers(WireApi::Messages, &headers);
    assert!(uri.query().is_none());
    assert_eq!(value["model"], CLAUDE);
    assert_eq!(value["system"], "Keep it short.");
    assert!(value.get("max_tokens").is_none());
    assert!(value.get("stream").is_none());
    s.sends.fetch_add(1, SeqCst);
    match value["messages"][0]["content"].as_str().unwrap() {
        "Limit" => (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", "9")],
            "private supplier quota message",
        )
            .into_response(),
        "Reject" => (StatusCode::BAD_REQUEST, "private supplier rejection").into_response(),
        "Oversized" => {
            Json(json!({"input_tokens":17,"private":"x".repeat(16 * 1024)})).into_response()
        }
        "Malformed" => Json(json!({"input_tokens":-1})).into_response(),
        _ => {
            Json(json!({"input_tokens":17,"metadata":"private supplier metadata"})).into_response()
        }
    }
}

pub(super) fn gemini_supplier(s: &Provider, uri: Uri, value: Value) -> Response {
    assert!(uri.query().is_none());
    if let Some(request) = value.get("generateContentRequest") {
        assert!(value.get("contents").is_none());
        assert_eq!(
            request,
            &json!({
                "model":format!("models/{GEMINI}"),
                "contents":[{"role":"user","parts":[{"text":"Hello"}]}],
                "systemInstruction":{"parts":[{"text":"Keep it short."}]},
            })
        );
    } else if value["contents"][0]["parts"][0]["text"] == "Reply with OK." {
        assert_eq!(value, json!({"contents":gemini_signed_history()}));
    } else {
        assert_eq!(value, gemini_body());
    }
    s.sends.fetch_add(1, SeqCst);
    Json(json!({"totalTokens":11,"metadata":"private supplier metadata"})).into_response()
}

fn messages_body(text: &str) -> Value {
    json!({"model":CLAUDE,"system":"Keep it short.","messages":[{"role":"user","content":text}]})
}

fn gemini_body() -> Value {
    json!({"contents":[{"role":"user","parts":[{"text":"Hello"}]}]})
}

fn messages_request(f: &Fixture, base: &str, key: &str) -> reqwest::RequestBuilder {
    f.http
        .post(format!("{base}{CLAUDE_PATH}"))
        .header("x-api-key", key)
        .header("anthropic-version", MESSAGES_VERSION)
}

fn gemini_request(f: &Fixture, base: &str, key: &str) -> reqwest::RequestBuilder {
    f.http
        .post(format!("{base}{GEMINI_PATH}"))
        .header("x-goog-api-key", key)
}

pub(super) async fn check(f: &Fixture, item: Uuid, workspace: Uuid, revision: i64, state: &str) {
    sqlx::query(
        "INSERT INTO relay_hosted.text_count_checks(item,revision,workspace_id,checked_at,valid_until,supported)
         SELECT $1,$2,$3,now()-CASE WHEN $4='expired' THEN interval '2 minutes' ELSE interval '0 seconds' END,
            now()+CASE WHEN $4='expired' THEN interval '-1 minute' ELSE interval '10 minutes' END,$4<>'unsupported'",
    )
    .bind(item)
    .bind(revision)
    .bind(workspace)
    .bind(state)
    .execute(&f.admin)
    .await
    .unwrap();
}

pub(super) async fn listed(f: &Fixture, key: &str, model: &str) -> Value {
    let list: Value = f
        .http
        .get(format!("{}/v1/models", f.server.url))
        .bearer_auth(key)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    list["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == model)
        .unwrap()
        .clone()
}

async fn error(reply: reqwest::Response, status: u16, code: &str) {
    let actual = reply.status();
    assert!(!reply.headers().contains_key("x-request-id"));
    let diagnostic = count_diagnostic(&reply);
    if status == 429 {
        assert!(reply.headers().contains_key("retry-after"));
        assert!(!reply.headers().contains_key("x-should-retry"));
    } else {
        assert_eq!(reply.headers()["x-should-retry"], "false");
    }
    let body: Value = reply.json().await.unwrap();
    assert_eq!(actual, status, "{body}");
    let error = &body["error"];
    let message = if error["type"] == "relay_error" {
        assert_eq!(error["code"], code, "{body}");
        &error["message"]
    } else {
        assert_eq!(error["message"], code, "{body}");
        &error["relay_message"]
    };
    assert!(message.as_str().unwrap().contains(' '), "{body}");
    assert_eq!(
        body.get("request_id"),
        diagnostic.map(|id| json!(id)).as_ref()
    );
    assert!(!body.to_string().contains("private supplier"));
}

fn count_diagnostic(reply: &reqwest::Response) -> Option<Uuid> {
    let id = reply.headers().get("request-id");
    if reply.url().path() == CLAUDE_PATH {
        Some(Uuid::parse_str(id.unwrap().to_str().unwrap()).unwrap())
    } else {
        assert!(id.is_none());
        None
    }
}

async fn result(reply: reqwest::Response, expected: Value) {
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.headers()["cache-control"], "no-store");
    assert!(!reply.headers().contains_key("x-request-id"));
    let _ = count_diagnostic(&reply);
    assert_eq!(reply.json::<Value>().await.unwrap(), expected);
}

async fn snapshot(f: &Fixture) -> Value {
    sqlx::query_scalar(
        "SELECT jsonb_build_array(
            (SELECT jsonb_agg(to_jsonb(w) ORDER BY w.workspace_id) FROM relay_hosted.wallets w),
            (SELECT count(*) FROM relay_hosted.text_requests),
            (SELECT count(*) FROM relay_hosted.text_purchase_attempts),
            (SELECT count(*) FROM relay_hosted.text_message_threads),
            (SELECT count(*) FROM relay_hosted.gemini_cached_contents),
            (SELECT count(*) FROM relay_hosted.text_route_waits),
            (SELECT count(*) FROM relay_hosted.request_diagnostics))",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap()
}

async fn after_pacing(f: &Fixture) {
    let milliseconds: i64 = sqlx::query_scalar(
        "SELECT coalesce(greatest(0,ceil(extract(epoch FROM (max(next_at)-clock_timestamp()))*1000)),0)::bigint
         FROM relay_hosted.text_count_pacing",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(milliseconds as u64)).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn responses_count_uses_only_qualified_supply_without_billing_or_storing_input() {
    let f = Fixture::new().await;
    let baseline = snapshot(&f).await;
    let url = format!("{}{RESPONSES_PATH}", f.server.url);
    let body = json!({
        "model":MODEL,
        "input":[{"role":"user","content":"Hello"}],
        "instructions":"Keep it short."
    });
    let request = || f.http.post(&url).bearer_auth(&f.bearer);
    let send = || request().json(&body).send();
    assert!(
        listed(&f, &f.bearer, MODEL)
            .await
            .get("count_tokens")
            .is_none()
    );
    error(send().await.unwrap(), 403, "relay_count_unavailable").await;
    assert_eq!(f.a.provider.sends.load(SeqCst), 0);
    assert_eq!(f.b.provider.sends.load(SeqCst), 0);

    // The published model is anchored to a, but only compatible supply b was checked.
    check(&f, f.b.item, f.space, 1, "verified").await;
    assert_eq!(listed(&f, &f.bearer, MODEL).await["count_tokens"], true);
    let mut stateful = body.clone();
    stateful["previous_response_id"] = json!("resp_fixture");
    error(
        request().json(&stateful).send().await.unwrap(),
        400,
        "relay_invalid_request",
    )
    .await;
    let mut marked = body.clone();
    marked["input"][0]["content"] = json!([{
        "type":"input_text","text":"Hello","prompt_cache_breakpoint":{"mode":"explicit"}
    }]);
    error(
        request().json(&marked).send().await.unwrap(),
        400,
        "relay_invalid_request",
    )
    .await;
    error(
        f.http
            .post(&url)
            .header("x-api-key", &f.bearer)
            .json(&body)
            .send()
            .await
            .unwrap(),
        401,
        "relay_invalid_key",
    )
    .await;
    let qualified = || {
        request()
            .header("idempotency-key", "fixture-count")
            .header("openai-organization", "fixture-client-organization")
            .json(&body)
            .send()
    };
    let (a, b) = tokio::join!(qualified(), qualified());
    let (a, b) = (a.unwrap(), b.unwrap());
    let (ok, busy) = if a.status() == 200 { (a, b) } else { (b, a) };
    result(
        ok,
        json!({"object":"response.input_tokens","input_tokens":12}),
    )
    .await;
    error(busy, 429, "relay_capacity").await;
    check(&f, f.b.item, f.space, 1, "unsupported").await;
    error(send().await.unwrap(), 403, "relay_count_unavailable").await;
    assert!(
        listed(&f, &f.bearer, MODEL)
            .await
            .get("count_tokens")
            .is_none()
    );
    assert_eq!(f.a.provider.sends.load(SeqCst), 0);
    assert_eq!(f.b.provider.sends.load(SeqCst), 1);
    assert_eq!(snapshot(&f).await, baseline);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn token_count_requires_scoped_evidence_and_paces_across_workers_and_keys() {
    let f = Fixture::new().await;
    let claude = prepare_native(&f, WireApi::Messages, CLAUDE).await;
    let gemini = prepare_native(&f, WireApi::Gemini, GEMINI).await;
    publish(&f.admin, claude.item, 1, None).await;
    publish(&f.admin, gemini.item, 1, None).await;
    let (_, other_key) = issue(&f.admin, f.scope, f.space).await;
    let (other_space, _) = customer_reader::add_workspace(&f).await;
    let (other_workspace_key_id, other_workspace_key) = issue(&f.admin, f.scope, other_space).await;
    let other_worker = Listener::start(
        inference::router(
            f.worker.clone(),
            &f.origin,
            f.vault.clone(),
            OutboundPolicy::default(),
            Default::default(),
        )
        .await
        .unwrap(),
    )
    .await;
    let baseline = snapshot(&f).await;
    let send_claude = |base: &str, key: &str| {
        messages_request(&f, base, key)
            .json(&messages_body("Hello"))
            .send()
    };
    let send_gemini =
        |base: &str, key: &str| gemini_request(&f, base, key).json(&gemini_body()).send();
    let initial = (
        claude.provider.sends.load(SeqCst),
        gemini.provider.sends.load(SeqCst),
    );

    assert!(
        listed(&f, &f.bearer, CLAUDE)
            .await
            .get("count_tokens")
            .is_none()
    );
    check(&f, claude.item, f.space, 1, "expired").await;
    error(
        send_claude(&f.server.url, &f.bearer).await.unwrap(),
        403,
        "relay_count_unavailable",
    )
    .await;
    check(&f, claude.item, f.space, 1, "verified").await;
    check(&f, gemini.item, f.space, 1, "verified").await;
    assert_eq!(listed(&f, &f.bearer, CLAUDE).await["count_tokens"], true);
    assert_eq!(listed(&f, &f.bearer, GEMINI).await["count_tokens"], true);
    assert!(
        listed(&f, &other_workspace_key, CLAUDE)
            .await
            .get("count_tokens")
            .is_none()
    );
    error(
        send_claude(&other_worker.url, &other_workspace_key)
            .await
            .unwrap(),
        403,
        "relay_count_unavailable",
    )
    .await;
    check(&f, claude.item, other_space, 1, "verified").await;

    // Different keys/workers/models still share one verified workspace budget.
    let (a, b) = tokio::join!(
        send_claude(&f.server.url, &f.bearer),
        send_gemini(&other_worker.url, &other_key),
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    if a.status() == 200 {
        result(a, json!({"input_tokens":17})).await;
        error(b, 429, "relay_capacity").await;
    } else {
        error(a, 429, "relay_capacity").await;
        result(b, json!({"totalTokens":11})).await;
    }
    assert_eq!(
        claude.provider.sends.load(SeqCst) + gemini.provider.sends.load(SeqCst),
        initial.0 + initial.1 + 1,
    );

    after_pacing(&f).await;
    // Different workspaces also share the physical source budget.
    let (a, b) = tokio::join!(
        send_claude(&f.server.url, &f.bearer),
        send_claude(&other_worker.url, &other_workspace_key),
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    let (ok, busy) = if a.status() == 200 { (a, b) } else { (b, a) };
    result(ok, json!({"input_tokens":17})).await;
    error(busy, 429, "relay_capacity").await;

    after_pacing(&f).await;
    let mut wrapped = json!({"generateContentRequest":{
        "model":format!("models/{GEMINI}"),
        "contents":gemini_body()["contents"],
        "systemInstruction":{"parts":[{"text":"Keep it short."}]},
    }});
    wrapped["generateContentRequest"]["cachedContent"] =
        json!(format!("cachedContents/{}", Uuid::new_v4()));
    error(
        gemini_request(&f, &other_worker.url, &other_key)
            .json(&wrapped)
            .send()
            .await
            .unwrap(),
        400,
        "relay_invalid_request",
    )
    .await;
    wrapped["generateContentRequest"]
        .as_object_mut()
        .unwrap()
        .remove("cachedContent");
    let gemini_reply = gemini_request(&f, &other_worker.url, &other_key)
        .json(&wrapped)
        .send()
        .await
        .unwrap();
    result(gemini_reply, json!({"totalTokens":11})).await;
    check(&f, gemini.item, f.space, 1, "unsupported").await;
    assert!(
        listed(&f, &f.bearer, GEMINI)
            .await
            .get("count_tokens")
            .is_none()
    );
    error(
        send_gemini(&f.server.url, &f.bearer).await.unwrap(),
        403,
        "relay_count_unavailable",
    )
    .await;
    after_pacing(&f).await;
    let proof = digest(&SHA256, other_workspace_key.as_bytes());
    let gate = |item: Option<Uuid>, revision: Option<i64>| {
        sqlx::query_scalar::<_, Value>(
            "SELECT relay_hosted.key_text_count_route($1,$2,$3,'messages',$4,128,$5,$6)",
        )
        .bind(&f.origin)
        .bind(other_workspace_key_id)
        .bind(proof.as_ref())
        .bind(CLAUDE)
        .bind(item)
        .bind(revision)
        .fetch_one(&f.worker)
    };
    assert_eq!(gate(None, None).await.unwrap()["result"], "route");
    sqlx::query(
        "WITH price AS (
            INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
            VALUES($1,2,1,0.20,3) RETURNING item
         ) UPDATE relay_hosted.text_model_rules r SET purchase_revision=2 FROM price p WHERE r.id=p.item",
    )
    .bind(claude.item)
    .execute(&f.admin)
    .await
    .unwrap();
    assert_eq!(
        gate(Some(claude.item), Some(1)).await.unwrap()["result"],
        "unoffered",
    );
    assert!(
        listed(&f, &other_workspace_key, CLAUDE)
            .await
            .get("count_tokens")
            .is_none()
    );
    assert_eq!(snapshot(&f).await, baseline);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn token_count_rejects_bad_input_and_redacts_failed_supplier_responses() {
    let f = Fixture::new().await;
    let claude = prepare_native(&f, WireApi::Messages, CLAUDE).await;
    publish(&f.admin, claude.item, 1, None).await;
    check(&f, claude.item, f.space, 1, "verified").await;
    let send = || messages_request(&f, &f.server.url, &f.bearer);
    let baseline = snapshot(&f).await;
    let initial = claude.provider.sends.load(SeqCst);
    let body = messages_body("Hello");
    for request in [
        send().bearer_auth(&f.bearer),
        messages_request(&f, &f.server.url, "wrong-key"),
    ] {
        let reply = request.json(&body).send().await.unwrap();
        assert_eq!(reply.headers()["www-authenticate"], "Bearer");
        error(reply, 401, "relay_invalid_key").await;
    }
    sqlx::query("UPDATE relay_hosted.customer_keys SET paused_at=now() WHERE id=$1")
        .bind(f.key)
        .execute(&f.admin)
        .await
        .unwrap();
    error(
        send().json(&body).send().await.unwrap(),
        401,
        "relay_invalid_key",
    )
    .await;
    sqlx::query("UPDATE relay_hosted.customer_keys SET paused_at=NULL WHERE id=$1")
        .bind(f.key)
        .execute(&f.admin)
        .await
        .unwrap();
    error(
        send()
            .header("anthropic-beta", MESSAGES_THREAD_BETA)
            .json(&body)
            .send()
            .await
            .unwrap(),
        400,
        "relay_invalid_request",
    )
    .await;
    for request in [
        send().json(&messages_body(&"x".repeat(1000))),
        send()
            .header("content-type", "application/json")
            .body(" ".repeat(HOSTED_TEXT_BODY_BYTES + 1)),
    ] {
        error(
            request.send().await.unwrap(),
            413,
            "relay_request_too_large",
        )
        .await;
    }
    let mut wrong_protocol = body;
    wrong_protocol["model"] = json!(MODEL);
    error(
        send().json(&wrong_protocol).send().await.unwrap(),
        403,
        "relay_count_unavailable",
    )
    .await;
    assert_eq!(claude.provider.sends.load(SeqCst), initial);

    for (input, status, code) in [
        ("Limit", 429, "relay_capacity"),
        ("Reject", 400, "relay_count_rejected"),
        ("Oversized", 502, "relay_count_upstream_failure"),
        ("Malformed", 502, "relay_count_upstream_failure"),
    ] {
        after_pacing(&f).await;
        let reply = send().json(&messages_body(input)).send().await.unwrap();
        if status == 429 {
            assert_eq!(reply.headers()["retry-after"], "9");
        }
        error(reply, status, code).await;
    }
    assert_eq!(claude.provider.sends.load(SeqCst), initial + 4);
    assert_eq!(snapshot(&f).await, baseline);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn token_count_503_allows_retry_before_supplier_dispatch() {
    let f = Fixture::new().await;
    let baseline = snapshot(&f).await;
    sqlx::query(
        "REVOKE EXECUTE ON FUNCTION relay_hosted.key_text_count_route(text,uuid,bytea,text,text,integer,uuid,bigint,jsonb)
         FROM route_worker",
    )
    .execute(&f.admin)
    .await
    .unwrap();
    for close_pool in [false, true] {
        if close_pool {
            f.worker.close().await;
        }
        let message =
            "Relay is temporarily unavailable. Check the original operation before resending it.";
        for (request, mut expected) in [
            (
                f.http
                    .post(format!("{}{RESPONSES_PATH}", f.server.url))
                    .bearer_auth(&f.bearer)
                    .json(&json!({"model":MODEL,"input":"Hello"})),
                json!({"error":{"type":"relay_error","code":"relay_unavailable","message":message}}),
            ),
            (
                messages_request(&f, &f.server.url, &f.bearer).json(&messages_body("Hello")),
                json!({"type":"error","error":{"type":"api_error","message":"relay_unavailable","relay_message":message}}),
            ),
            (
                gemini_request(&f, &f.server.url, &f.bearer).json(&gemini_body()),
                json!({"error":{"code":503,"status":"UNAVAILABLE","message":"relay_unavailable","relay_message":message}}),
            ),
        ] {
            let reply = request.send().await.unwrap();
            assert_eq!(reply.status(), StatusCode::SERVICE_UNAVAILABLE);
            for header in ["x-should-retry", "retry-after", "x-request-id"] {
                assert!(!reply.headers().contains_key(header));
            }
            if let Some(id) = count_diagnostic(&reply) {
                expected["request_id"] = json!(id);
            }
            assert_eq!(reply.json::<Value>().await.unwrap(), expected);
        }
    }
    assert_eq!(f.sends(), (0, 0));
    assert_eq!(snapshot(&f).await, baseline);
}
