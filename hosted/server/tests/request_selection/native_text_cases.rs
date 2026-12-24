use super::{
    gemini_cache_fixture::{self, GEMINI},
    text_stream_fixture::{StreamWriter, qualifier, read_prefix},
    *,
};
use axum::{body::Bytes, extract::Path, routing::get};
use zenith_relay_core::{
    WireApi,
    gateway::hosted::{
        MESSAGES_THREAD_BETA, MESSAGES_VERSION, hosted_probe_body, hosted_text_path,
    },
};
use zenith_relay_hosted::qualification;

mod chat_interactions;
mod gemini_cache;
mod gemini_continuations;
mod message_threads;
mod message_tools;
#[cfg(feature = "native-sdk-tests")]
mod sdk;
mod token_count;

const CLAUDE: &str = "fixture-claude";
const STOPS: [&str; 2] = ["<END>", "  Стоп\n"];
const EMPTY_GEMINI_PROMPT: &str = "Write only the stop marker.";

fn messages_reply() -> Value {
    json!({"id":"msg_fixture","type":"message","role":"assistant","model":CLAUDE,
        "content":[{"type":"text","text":"OK ✓","citations":null}],"stop_reason":"end_turn","stop_sequence":null,
        "usage":{"input_tokens":3,"cache_read_input_tokens":5,"output_tokens":2}})
}

fn stopped_messages_reply() -> Value {
    let mut reply = messages_reply();
    reply["stop_reason"] = json!("stop_sequence");
    reply["stop_sequence"] = json!(STOPS[0]);
    reply
}

fn gemini_counts() -> Value {
    json!({"promptTokenCount":8,"cachedContentTokenCount":5,"candidatesTokenCount":2,
        "thoughtsTokenCount":4,"totalTokenCount":14})
}

fn gemini_candidate() -> Value {
    json!({"index":0,"content":{"role":"model","parts":[{"text":"OK ✓"}]}})
}

fn gemini_signed_parts() -> Value {
    json!([{"text":"OK ✓","thoughtSignature":"Zml4dHVyZS1maXJzdA=="},
           {"text":"","thoughtSignature":"Zml4dHVyZS1sYXN0"}])
}

fn gemini_signed_history() -> Value {
    json!([
        {"role":"user","parts":[{"text":"Reply with OK."}]},
        {"role":"model","parts":gemini_signed_parts()},
        {"role":"user","parts":[{"text":"Continue."}]}
    ])
}

fn gemini_empty_stop() -> Value {
    json!({"candidates":[{"index":0,"content":{"role":"model"},"finishReason":"STOP"}],
        "usageMetadata":{"promptTokenCount":8,"cachedContentTokenCount":5,"totalTokenCount":8}})
}

fn native_headers(wire: WireApi, h: &HeaderMap) {
    if wire != WireApi::Messages {
        return gemini_cache_fixture::assert_headers(h);
    }
    assert!(!h.contains_key("idempotency-key"));
    assert!(!h.contains_key("authorization"));
    assert_eq!(h["x-api-key"], "fixture-supplier");
    assert_eq!(h["anthropic-version"], MESSAGES_VERSION);
    assert!(!h.contains_key("anthropic-beta"));
}

fn supplier(s: &Provider, stream: bool, value: Value) -> Response {
    s.sends.fetch_add(1, SeqCst);
    if stream {
        s.stream
            .lock()
            .unwrap()
            .take()
            .expect("native stream fixture")
            .respond()
    } else {
        Json(value).into_response()
    }
}

async fn messages(
    State(s): State<Arc<Provider>>,
    uri: axum::http::Uri,
    h: HeaderMap,
    Json(v): Json<Value>,
) -> Response {
    if v.get("thread").is_some() {
        return message_threads::supplier(&s, uri, h, v);
    }
    native_headers(WireApi::Messages, &h);
    assert!(!h.contains_key("x-claude-code-session-id"));
    assert!(v.get("metadata").is_none());
    assert_eq!(v["model"], CLAUDE);
    assert!(v["messages"].is_array());
    assert!(v["max_tokens"].as_u64().is_some());
    if v["messages"].as_array().unwrap().len() > 1 {
        assert_eq!(v["system"], "Be brief.");
        assert_eq!(v["messages"][1]["role"], "assistant");
        assert_eq!(v["messages"][1]["content"], messages_reply()["content"]);
        assert_eq!(v["messages"][2]["content"], "Reply with OK ✓");
        assert_eq!(v["stop_sequences"], json!(STOPS));
    }
    let mut reply = if v.get("stop_sequences").is_some() {
        stopped_messages_reply()
    } else {
        messages_reply()
    };
    if v.get("cache_control").is_some() {
        let mut expected = cached_message_request(v["stream"] == true);
        if v["max_tokens"] == 0 {
            assert_eq!(v["stream"], false);
            expected["max_tokens"] = json!(0);
            reply["content"] = json!([]);
            reply["stop_reason"] = json!("max_tokens");
            reply["usage"]["output_tokens"] = json!(0);
        }
        assert_eq!(v, expected);
        add_cache_write(&mut reply);
    } else if v["messages"][0]["content"] == "Report cache writes." {
        add_cache_write(&mut reply);
    }
    supplier(&s, v["stream"] == true, reply)
}

fn cached_message_request(stream: bool) -> Value {
    json!({
        "model":CLAUDE,"max_tokens":64,"stream":stream,
        "system":[{"type":"text","text":"Stable prefix.",
            "cache_control":{"type":"ephemeral","ttl":"1h"}}],
        "messages":[{"role":"user","content":"Report cache writes."}],
        "cache_control":{"type":"ephemeral","ttl":"5m"}
    })
}

fn add_cache_write(reply: &mut Value) {
    reply["usage"]["cache_creation_input_tokens"] = json!(7);
    reply["usage"]["cache_creation"] =
        json!({"ephemeral_5m_input_tokens":2,"ephemeral_1h_input_tokens":5});
}

async fn gemini(
    State(s): State<Arc<Provider>>,
    Path(action): Path<String>,
    uri: axum::http::Uri,
    h: HeaderMap,
    Json(v): Json<Value>,
) -> Response {
    native_headers(WireApi::Gemini, &h);
    if action == "fixture-gemini:countTokens" {
        return token_count::gemini_supplier(&s, uri, v);
    }
    let stream = match action.as_str() {
        "fixture-gemini:generateContent" => false,
        "fixture-gemini:streamGenerateContent" => true,
        _ => panic!("unexpected Gemini operation"),
    };
    assert_eq!(uri.query(), stream.then_some("alt=sse"));
    assert!(v["contents"].is_array());
    assert!(v["generationConfig"]["maxOutputTokens"].as_u64().is_some());
    assert_eq!(v["generationConfig"]["responseModalities"], json!(["TEXT"]));
    if v["contents"][0]["parts"][0]["text"] == gemini_continuations::PROMPT {
        return gemini_continuations::supplier(&s, stream, &v);
    }
    if v["contents"][0]["parts"][0]["text"] == EMPTY_GEMINI_PROMPT {
        assert_eq!(v["generationConfig"]["stopSequences"], json!(STOPS));
        return supplier(&s, stream, gemini_empty_stop());
    }
    let sdk = v["contents"][0]["parts"][0]["text"] == "Reply with OK.";
    if let Some(name) = v.get("cachedContent") {
        s.gemini_cache.assert_exists(name.as_str().unwrap());
        assert!(v.get("systemInstruction").is_none());
    } else if sdk {
        assert_eq!(v["generationConfig"]["maxOutputTokens"], 1000);
        if v["contents"].as_array().unwrap().len() > 1 {
            assert!(stream);
            assert_eq!(v["contents"], gemini_signed_history());
        }
    } else {
        assert_eq!(v["systemInstruction"]["parts"][0]["text"], "Be brief.");
        assert_eq!(v["contents"][1]["role"], "model");
        assert_eq!(v["contents"][1]["parts"][0]["text"], "Ready ✓");
        assert_eq!(v["contents"][2]["parts"][0]["text"], "Reply with OK ✓");
        assert_eq!(v["generationConfig"]["stopSequences"], json!(STOPS));
    }
    let mut candidate = gemini_candidate();
    if sdk && !stream {
        candidate["content"]["parts"] = gemini_signed_parts();
    }
    candidate["finishReason"] = json!("STOP");
    supplier(
        &s,
        stream,
        json!({"candidates":[candidate],"usageMetadata":gemini_counts()}),
    )
}

async fn native_source() -> Source {
    let provider = Arc::new(Provider::default());
    let listener = Listener::start(
        Router::new()
            .route("/v1/messages", post(messages))
            .route(
                "/v1/messages/count_tokens",
                post(token_count::messages_supplier),
            )
            .route(
                "/v1/models",
                get(|h: HeaderMap| async move {
                    if h.contains_key("authorization") {
                        assert_eq!(h["authorization"], "Bearer fixture-supplier");
                        assert!(!h.contains_key("x-api-key") && !h.contains_key("x-goog-api-key"));
                        Json(json!({"data":[{"id":chat_interactions::CHAT}]}))
                    } else if h.contains_key("x-goog-api-key") {
                        gemini_cache_fixture::assert_headers(&h);
                        Json(json!({"models":[{"name":format!("models/{}",chat_interactions::INTERACTIONS)}]}))
                    } else {
                        native_headers(WireApi::Messages, &h);
                        Json(json!({"data":[{"id":CLAUDE,"type":"model"}],"has_more":false}))
                    }
                }),
            )
            .route("/v1beta/models/{action}", post(gemini))
            .route("/v1/chat/completions", post(chat_interactions::chat_supplier))
            .route("/v1/interactions", post(chat_interactions::interactions_supplier))
            .route("/v1beta/interactions", post(chat_interactions::interactions_supplier))
            .merge(gemini_cache_fixture::supplier_routes())
            .route(
                "/v1beta/models",
                get(|h: HeaderMap| async move {
                    native_headers(WireApi::Gemini, &h);
                    Json(json!({"models":[{"name":format!("models/{GEMINI}"),
                    "supportedGenerationMethods":["generateContent"]}]}))
                }),
            )
            .with_state(provider.clone()),
    )
    .await;
    Source {
        id: Uuid::new_v4(),
        item: Uuid::new_v4(),
        provider,
        listener,
    }
}

fn event(kind: &str, mut data: Value) -> Bytes {
    data["type"] = json!(kind);
    Bytes::from(format!("event: {kind}\ndata: {data}\n\n"))
}

fn data(value: Value) -> Bytes {
    Bytes::from(format!("data: {value}\n\n"))
}

fn message_start() -> Bytes {
    let mut message = messages_reply();
    start_frame(&mut message)
}

fn start_frame(message: &mut Value) -> Bytes {
    message["content"] = json!([]);
    message["stop_reason"] = Value::Null;
    message["usage"]["output_tokens"] = json!(0);
    event("message_start", json!({"message":message}))
}

fn message_frames() -> [Bytes; 6] {
    message_frames_with_delta(json!({"stop_reason":"end_turn"}))
}

fn message_frames_with_delta(delta: Value) -> [Bytes; 6] {
    [
        message_start(),
        event(
            "content_block_start",
            json!({"index":0,"content_block":{"type":"text","text":""}}),
        ),
        event(
            "content_block_delta",
            json!({"index":0,"delta":{"type":"text_delta","text":"OK ✓"}}),
        ),
        event("content_block_stop", json!({"index":0})),
        event(
            "message_delta",
            json!({"delta":delta,"usage":{"output_tokens":2}}),
        ),
        event("message_stop", json!({})),
    ]
}

fn gemini_frames() -> [Bytes; 3] {
    [
        data(json!({"candidates":[gemini_candidate()]})),
        data(json!({"candidates":[{"index":0,"finishReason":"STOP"}]})),
        data(json!({"usageMetadata":gemini_counts()})),
    ]
}

async fn qualify_native(f: &Fixture, wire: WireApi, model: &str) -> Source {
    let source = prepare_native(f, wire, model).await;
    publish(&f.admin, source.item, 1, None).await;
    source
}

async fn prepare_native(f: &Fixture, wire: WireApi, model: &str) -> Source {
    prepare_native_with_input_bound(f, wire, model, 1000).await
}

fn native_profile(
    scope: Uuid,
    source: &Source,
    wire: WireApi,
    model: &str,
    max_input_bytes: i32,
    proxy_revision: i64,
) -> Value {
    let path = match wire {
        WireApi::Messages => "/v1/messages",
        WireApi::Gemini => "/v1beta",
        WireApi::ChatCompletions => "/v1/chat/completions",
        WireApi::GeminiInteractions => "/v1/interactions",
        WireApi::Responses => unreachable!("use the Responses fixture"),
    };
    json!({
        "id":source.item,"scope":scope,"source":source.id,"provider_revision":1,
        "proxy_revision":proxy_revision,"uses_proxy":proxy_revision>0,"endpoint":format!("{}{path}",source.listener.url),
        "model":model,"source_label":"Native supplier","max_input_bytes":max_input_bytes,"max_output_tokens":1000,
        "tokens_per_byte":1,"overhead_tokens":0,"close_after_s":65,"valid_for_s":1800,
    })
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn standalone_qualifier_uses_the_saved_proxy_for_gemini_once() {
    let f = Fixture::new().await;
    let c = &f._cluster;
    let root = c.temp.path();
    let direct = native_source().await;
    let proxy = native_source().await;
    f.vault
        .provision_api(
            Uuid::new_v4(),
            direct.id,
            b"fixture-supplier",
            zenith_relay_hosted::vault::ImportRoute::Proxy(proxy.listener.url.as_bytes()),
        )
        .await
        .unwrap();
    let cfg = root.join("qualifier.toml");
    fs::write(&cfg, include_str!("../../config.example.toml")).unwrap();
    let profile = root.join("gemini.json");
    let spec = native_profile(f.scope, &direct, WireApi::Gemini, GEMINI, 4000, 1);
    fs::write(&profile, spec.to_string()).unwrap();
    for _ in 0..2 {
        let mut child = support::Process(
            c.cli("route_qualifier", &cfg)
                .args(["qualify-text", "--profile"])
                .arg(&profile)
                .arg("--vault-dir")
                .arg(root.join("vault"))
                .env("ZENITH_RELAY_HOSTED_VAULT_KEY_FILE", root.join("vault-key"))
                .env(
                    "ZENITH_RELAY_HOSTED_VAULT_DATABASE_URL_FILE",
                    c.role_file("route_vault"),
                )
                .spawn()
                .unwrap(),
        );
        let status = support::exited(&mut child).await;
        assert!(status.success(), "qualify-text: {status}");
    }
    assert_eq!(proxy.provider.sends.load(SeqCst), 1);
    assert_eq!(direct.provider.sends.load(SeqCst), 0);
    let wire: String =
        sqlx::query_scalar("SELECT wire_api FROM relay_hosted.text_inventory WHERE id=$1")
            .bind(direct.item)
            .fetch_one(&f.admin)
            .await
            .unwrap();
    assert_eq!(wire, "gemini");
}

async fn prepare_native_with_input_bound(
    f: &Fixture,
    wire: WireApi,
    model: &str,
    max_input_bytes: i32,
) -> Source {
    let source = native_source().await;
    let q = qualifier(f).await;
    f.vault
        .put(source.id, Purpose::Provider, 0, b"fixture-supplier")
        .await
        .unwrap();
    let profile = tempfile::NamedTempFile::new().unwrap();
    let spec = native_profile(f.scope, &source, wire, model, max_input_bytes, 0);
    fs::write(profile.path(), spec.to_string()).unwrap();
    let scope = qualification::scope(&q, &f.origin).await.unwrap();
    qualification::check(scope, &f.vault, profile.path(), &OutboundPolicy::default())
        .await
        .unwrap();
    sqlx::query(
        "WITH price AS (
            INSERT INTO relay_hosted.text_purchase_rates(item,revision,input_rate,cached_rate,output_rate)
            VALUES($1,1,1,0.20,3) RETURNING item
         ) UPDATE relay_hosted.text_model_rules r SET admitted=true,purchase_revision=1
         FROM price p WHERE r.id=p.item",
    ).bind(source.item).execute(&f.admin).await.unwrap();
    source
}

fn request(
    f: &Fixture,
    wire: WireApi,
    model: &str,
    stream: bool,
    op: &str,
) -> reqwest::RequestBuilder {
    let mut body = hosted_probe_body(wire, model, "Reply with OK ✓", 64, stream);
    match wire {
        WireApi::Messages => {
            body["system"] = json!("Be brief.");
            body["stop_sequences"] = json!(STOPS);
            body["messages"].as_array_mut().unwrap().splice(
                0..0,
                [
                    json!({"role":"user","content":"Hello"}),
                    json!({"role":"assistant","content":messages_reply()["content"]}),
                ],
            );
        }
        WireApi::Gemini => {
            body["systemInstruction"] = json!({"parts":[{"text":"Be brief."}]});
            body["generationConfig"]["stopSequences"] = json!(STOPS);
            body["contents"].as_array_mut().unwrap().splice(
                0..0,
                [
                    json!({"role":"user","parts":[{"text":"Hello"}]}),
                    json!({"role":"model","parts":[{"text":"Ready ✓"}]}),
                ],
            );
        }
        _ => unreachable!("native fixture protocol"),
    }
    f.http
        .post(format!(
            "{}{}",
            f.server.url,
            hosted_text_path(wire, model, stream).unwrap()
        ))
        .header("idempotency-key", op)
        .json(&body)
}

fn authorized(
    request: reqwest::RequestBuilder,
    wire: WireApi,
    key: &str,
) -> reqwest::RequestBuilder {
    if wire == WireApi::Messages {
        request
            .bearer_auth(key)
            .header("anthropic-version", MESSAGES_VERSION)
    } else {
        request.header("x-goog-api-key", key)
    }
}

async fn receipt(f: &Fixture, id: Uuid) -> Value {
    f.http
        .get(format!(
            "{}/api/hosted/v1/requests/{id}/status",
            f.server.url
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

fn assert_usage(r: &Value, output: &str) {
    assert_eq!(
        (
            r["input_tokens"].as_str(),
            r["cached_tokens"].as_str(),
            r["output_tokens"].as_str()
        ),
        (Some("8"), Some("5"), Some(output))
    );
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn native_text_claude_reports_cache_write_without_losing_the_terminal() {
    let f = Fixture::new().await;
    let source = qualify_native(&f, WireApi::Messages, CLAUDE).await;
    let arm = |frames: &[Bytes]| {
        let writer = StreamWriter::arm(&source, "text/event-stream");
        for frame in frames {
            writer.write(frame.clone());
        }
    };
    let mut frames = message_frames();
    arm(&frames);
    text_stream_fixture::check(&f, &qualifier(&f).await, Uuid::new_v4(), source.item)
        .await
        .unwrap();
    let mut reply = messages_reply();
    add_cache_write(&mut reply);
    frames[0] = start_frame(&mut reply);
    arm(&frames);

    for stream in [false, true] {
        let response = f
            .http
            .post(format!("{}/v1/messages", f.server.url))
            .bearer_auth(&f.bearer)
            .header("anthropic-version", MESSAGES_VERSION)
            .json(&hosted_probe_body(
                WireApi::Messages,
                CLAUDE,
                "Report cache writes.",
                64,
                stream,
            ))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let id = request_id(&response);
        if stream {
            assert_eq!(
                response.bytes().await.unwrap().as_ref(),
                frames.concat().as_slice()
            );
        } else {
            assert_eq!(
                response.json::<Value>().await.unwrap()["usage"]["cache_creation_input_tokens"],
                7
            );
        }
        let status = receipt(&f, id).await;
        assert_eq!(status["execution"], "completed");
        assert_eq!(status["accounting"], "pending");
        assert_eq!(status["output_tokens"], "2");
        assert!(status["charge_micro_usd"].is_null() && status["input_tokens"].is_null());
        assert_eq!(
            status["cache_write_usage"],
            json!({
                "state":"unpriced","write_tokens":"7","by_ttl":{"5m":"2","1h":"5"},
                "input_tokens":"15","cached_tokens":"5","ordinary_tokens":"3"
            })
        );
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn cache_claude_uses_native_breakpoints_and_settles_json_and_sse() {
    use super::text_cache_cases::{purchase, qualify_cache, sale};

    let f = Fixture::new().await;
    let source = qualify_native(&f, WireApi::Messages, CLAUDE).await;
    let arm = |frames: &[Bytes]| {
        let writer = StreamWriter::arm(&source, "text/event-stream");
        for frame in frames {
            writer.write(frame.clone());
        }
    };
    let mut frames = message_frames();
    arm(&frames);
    text_stream_fixture::check(&f, &qualifier(&f).await, Uuid::new_v4(), source.item)
        .await
        .unwrap();
    sale(&f.admin, source.item, false).await;
    purchase(&f.admin, source.item).await;
    for stream in [false, true] {
        qualify_cache(&f.admin, source.item, f.space, stream, false).await;
    }
    let mut message = messages_reply();
    add_cache_write(&mut message);
    frames[0] = start_frame(&mut message);
    arm(&frames);

    for stream in [false, true] {
        let body = cached_message_request(stream);
        let response = f
            .http
            .post(format!("{}/v1/messages", f.server.url))
            .header("x-api-key", &f.bearer)
            .header("anthropic-version", MESSAGES_VERSION)
            .json(&body)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let id = request_id(&response);
        if stream {
            assert_eq!(
                response.bytes().await.unwrap().as_ref(),
                frames.concat().as_slice()
            );
        } else {
            assert_eq!(
                response.json::<Value>().await.unwrap()["usage"]["cache_creation_input_tokens"],
                7
            );
        }
        let status = receipt(&f, id).await;
        assert_eq!(status["basis"], "provider_final");
        assert_eq!(
            status["cache_write_usage"],
            json!({
                "state":"priced","write_tokens":"7","by_ttl":{"5m":"2","1h":"5"},
                "input_tokens":"15","cached_tokens":"5","ordinary_tokens":"3"
            })
        );
        let request = zenith_relay_core::gateway::hosted::HostedTextRequest::parse(
            &"/v1/messages".parse().unwrap(),
            &serde_json::to_vec(&body).unwrap(),
        )
        .unwrap();
        verify_receipt(
            &f.admin,
            id,
            source.item,
            69,
            request.input_bytes as i64 * 6 + 192,
            "46",
        )
        .await;
    }
    payment::assert_wallet(&f.admin, f.space, CREDIT - 138, 5).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn cache_prewarm_claude_max_tokens_zero_writes_without_generation() {
    use super::text_cache_cases::{purchase, qualify_prewarm, sale};

    let f = Fixture::new().await;
    let source = qualify_native(&f, WireApi::Messages, CLAUDE).await;
    sale(&f.admin, source.item, false).await;
    purchase(&f.admin, source.item).await;
    qualify_prewarm(&f.admin, source.item, f.space, 3).await;
    let mut body = cached_message_request(false);
    body["max_tokens"] = json!(0);
    let call = || {
        f.http
            .post(format!("{}/v1/messages", f.server.url))
            .header("x-api-key", &f.bearer)
            .header("anthropic-version", MESSAGES_VERSION)
            .header("idempotency-key", "claude-prewarm")
            .json(&body)
    };
    let response = call().send().await.unwrap().error_for_status().unwrap();
    let id = request_id(&response);
    let native = response.json::<Value>().await.unwrap();
    assert_eq!(native["content"], json!([]));
    assert_eq!(native["stop_reason"], "max_tokens");
    assert_eq!(native["usage"]["output_tokens"], 0);
    let status = receipt(&f, id).await;
    assert_eq!(status["execution"], "completed");
    assert_eq!(status["basis"], "provider_final");
    assert_eq!(status["output_tokens"], "0");
    assert_eq!(status["cache_write_usage"]["state"], "priced");
    let text = zenith_relay_core::gateway::hosted::HostedTextRequest::parse(
        &"/v1/messages".parse().unwrap(),
        &serde_json::to_vec(&body).unwrap(),
    )
    .unwrap();
    assert_eq!(status["hold_micro_usd"], (text.input_bytes * 8).to_string());
    verify_receipt(
        &f.admin,
        id,
        source.item,
        59,
        text.input_bytes as i64 * 6,
        "40",
    )
    .await;
    let repeat = call().send().await.unwrap();
    assert_eq!((repeat.status().as_u16(), request_id(&repeat)), (409, id));
    assert_eq!(source.provider.sends.load(SeqCst), 2);
    payment::assert_wallet(&f.admin, f.space, CREDIT - 59, 3).await;
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn native_text_qualified_json_and_streams_settle_without_protocol_conversion() {
    let f = Fixture::new().await;
    let owner = owner_usage_cases::owner(&f).await;
    for (wire, model, wire_name, output, charge) in [
        (WireApi::Messages, CLAUDE, "messages", "2", "21"),
        (WireApi::Gemini, GEMINI, "gemini", "6", "41"),
    ] {
        let source = qualify_native(&f, wire, model).await;
        // A cheaper Responses binding for the same model must not enter the offer's supply.
        stock(
            &f.admin,
            f.scope,
            &f.b,
            Uuid::new_v4(),
            model,
            1000,
            ["1", ".10", "2"],
        )
        .await;
        let supply: Vec<Uuid> = sqlx::query_scalar(
            "SELECT s.source_id FROM relay_hosted.text_offers o
             CROSS JOIN LATERAL relay_hosted.text_offer_supply(o) s WHERE o.inventory_id=$1",
        )
        .bind(source.item)
        .fetch_all(&f.admin)
        .await
        .unwrap();
        assert_eq!(supply, [source.id]);
        let catalog: Value = f
            .http
            .get(format!("{}/v1/models", f.server.url))
            .bearer_auth(&f.bearer)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let mut expected = published_text_model(model, 1000);
        expected["wire_api"] = json!(wire_name);
        expected["supported_endpoint_types"] = json!([wire_name]);
        assert!(catalog["data"].as_array().unwrap().contains(&expected));

        let response = authorized(
            request(&f, wire, model, true, "unqualified-stream"),
            wire,
            &f.bearer,
        )
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), 403);
        let wrong_wire = if wire == WireApi::Messages {
            WireApi::Gemini
        } else {
            WireApi::Messages
        };
        let response = authorized(
            request(&f, wrong_wire, model, false, "wrong-protocol"),
            wrong_wire,
            &f.bearer,
        )
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), 403);
        let response = authorized(
            request(&f, wire, model, false, "bad-key"),
            wire,
            "fixture-invalid-key",
        )
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), 401);
        let ambiguous = if wire == WireApi::Messages {
            "x-api-key"
        } else {
            "authorization"
        };
        let response = authorized(
            request(&f, wire, model, false, "ambiguous-key"),
            wire,
            &f.bearer,
        )
        .header(ambiguous, &f.bearer)
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), 401);
        assert_eq!(source.provider.sends.load(SeqCst), 1); // JSON qualification only.

        let json_op = format!("{wire_name}-json");
        let send_json = || {
            let req = request(&f, wire, model, false, &json_op);
            if wire == WireApi::Messages {
                req.header("x-api-key", &f.bearer)
                    .header("anthropic-version", MESSAGES_VERSION)
            } else {
                authorized(req, wire, &f.bearer)
            }
        };
        let response = send_json()
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let id = request_id(&response);
        if wire == WireApi::Messages {
            assert_eq!(
                response.headers()["request-id"].to_str().unwrap(),
                id.to_string()
            );
            assert_eq!(
                response.json::<Value>().await.unwrap(),
                stopped_messages_reply()
            );
        } else {
            let body: Value = response.json().await.unwrap();
            assert_eq!(body["candidates"][0]["finishReason"], "STOP");
            assert_eq!(body["usageMetadata"], gemini_counts());
        }
        let first = receipt(&f, id).await;
        assert_usage(&first, output);
        assert_eq!(first["execution"], "completed");
        assert_eq!(first["charge_micro_usd"], charge);
        let duplicate = send_json().send().await.unwrap();
        assert_eq!(duplicate.status(), 409);
        assert_eq!(request_id(&duplicate), id);
        let err: Value = duplicate.json().await.unwrap();
        assert_eq!(err["error"]["message"], "relay_request_result_unavailable");
        assert_eq!(first, receipt(&f, id).await);
        let changed = authorized(request(&f, wire, model, true, &json_op), wire, &f.bearer)
            .send()
            .await
            .unwrap();
        assert_eq!(changed.status(), 409);
        assert!(!changed.headers().contains_key("x-request-id"));
        assert_eq!(
            changed.json::<Value>().await.unwrap()["error"]["message"],
            "relay_idempotency_conflict"
        );
        let requests: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM relay_hosted.text_requests r
             JOIN relay_hosted.text_offers o ON o.id=r.offer_id WHERE o.inventory_id=$1",
        )
        .bind(source.item)
        .fetch_one(&f.admin)
        .await
        .unwrap();
        assert_eq!(requests, 1);

        let plain_frames = if wire == WireApi::Messages {
            message_frames().to_vec()
        } else {
            gemini_frames().to_vec()
        };
        let arm = |frames: &[Bytes]| {
            let writer = StreamWriter::arm(&source, "text/event-stream");
            for frame in frames {
                writer.write(frame.clone());
            }
            drop(writer);
        };
        arm(&plain_frames);
        text_stream_fixture::check(&f, &qualifier(&f).await, Uuid::new_v4(), source.item)
            .await
            .unwrap();
        let frames = if wire == WireApi::Messages {
            message_frames_with_delta(
                json!({"stop_reason":"stop_sequence","stop_sequence":STOPS[0]}),
            )
            .to_vec()
        } else {
            plain_frames
        };
        arm(&frames);
        let response = authorized(
            request(&f, wire, model, true, &format!("{wire_name}-sse")),
            wire,
            &f.bearer,
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
        let id = request_id(&response);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        assert_eq!(
            response.bytes().await.unwrap().as_ref(),
            frames.concat().as_slice()
        );
        let result = receipt(&f, id).await;
        assert_usage(&result, output);
        assert_eq!(result["basis"], "provider_final");
        assert_eq!(result["execution"], "completed");
        assert_eq!(result["charge_micro_usd"], charge);
        let detail = owner_usage_cases::request_detail(&owner, id).await;
        assert_eq!(detail["protocol"], wire_name);
        assert_eq!(detail["streaming"], true);
        assert_eq!(source.provider.sends.load(SeqCst), 4);

        if wire == WireApi::Gemini {
            let stopped = gemini_empty_stop();
            for stream in [false, true] {
                let frames = [
                    data(json!({"candidates":stopped["candidates"]})),
                    data(json!({"usageMetadata":stopped["usageMetadata"]})),
                ];
                if stream {
                    arm(&frames);
                }
                let path = hosted_text_path(wire, model, stream).unwrap();
                let response = authorized(
                    f.http.post(format!("{}{path}", f.server.url)).json(&json!({
                        "contents":[{"parts":[{"text":EMPTY_GEMINI_PROMPT}]}],
                        "generationConfig":{"maxOutputTokens":64,"stopSequences":STOPS}
                    })),
                    wire,
                    &f.bearer,
                )
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
                let id = request_id(&response);
                if stream {
                    assert_eq!(
                        response.bytes().await.unwrap().as_ref(),
                        frames.concat().as_slice()
                    );
                } else {
                    assert_eq!(response.json::<Value>().await.unwrap(), stopped);
                }
                let result = receipt(&f, id).await;
                assert_usage(&result, "0");
                assert_eq!(result["basis"], "provider_final");
                assert_eq!(result["execution"], "completed");
            }
            assert_eq!(source.provider.sends.load(SeqCst), 6);
        }
    }
    assert_eq!(f.sends(), (0, 0));
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn native_text_stream_errors_preserve_usage_without_claiming_completion() {
    let f = Fixture::new().await;
    for (wire, model, output) in [
        (WireApi::Messages, CLAUDE, "0"),
        (WireApi::Gemini, GEMINI, "6"),
    ] {
        let source = qualify_native(&f, wire, model).await;
        let frames = if wire == WireApi::Messages {
            message_frames().to_vec()
        } else {
            gemini_frames().to_vec()
        };
        let qualify = StreamWriter::arm(&source, "text/event-stream");
        for frame in &frames {
            qualify.write(frame.clone());
        }
        drop(qualify);
        text_stream_fixture::check(&f, &qualifier(&f).await, Uuid::new_v4(), source.item)
            .await
            .unwrap();

        let writer = StreamWriter::arm(&source, "text/event-stream");
        writer.write(frames[0].clone());
        let mut response = authorized(request(&f, wire, model, true, model), wire, &f.bearer)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let id = request_id(&response);
        read_prefix(&mut response, &frames[0]).await;
        if wire == WireApi::Messages {
            writer.write(event(
                "error",
                json!({"error":{"type":"overloaded_error",
                "message":text_stream_fixture::PRIVATE_ERROR}}),
            ));
        } else {
            writer.write(frames[1].clone());
            writer.write(frames[2].clone());
            tokio::time::timeout(Duration::from_secs(3), async {
                while receipt(&f, id).await["output_tokens"] != output {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("Gemini final usage should be recorded before EOF");
            writer.interrupt_read();
        }
        drop(writer);
        let tail = response.text().await.unwrap();
        if wire == WireApi::Messages {
            assert_eq!(
                tail,
                format!(
                    "event: error\ndata: {}\n\n",
                    json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"},
                        "request_id":id})
                )
            );
            text_stream_fixture::wait_for_diagnostic(&f, id, "messages_overloaded").await;
        } else {
            assert!(tail.contains("relay_outcome_pending"), "{tail}");
        }
        assert!(!tail.contains(text_stream_fixture::PRIVATE_ERROR));
        assert!(!tail.contains("message_stop") && !tail.contains("finishReason"));
        let result = receipt(&f, id).await;
        assert_usage(&result, output);
        assert_eq!(result["execution"], "uncertain");
        assert_eq!(result["accounting"], "pending");
        assert!(result["charge_micro_usd"].is_null());
        // Only an explicit overload counts. Interrupted reads are not health evidence.
        assert_eq!(
            super::routing_cases::supplier_failures(&f, source.item).await,
            i16::from(wire == WireApi::Messages)
        );
    }
}
