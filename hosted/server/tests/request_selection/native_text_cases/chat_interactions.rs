use super::*;

pub(super) const CHAT: &str = "fixture/chat-alias";
pub(super) const INTERACTIONS: &str = "fixture-interactions";

fn chat_usage() -> Value {
    json!({"prompt_tokens":8,"prompt_tokens_details":{"cached_tokens":5},
        "completion_tokens":6,"completion_tokens_details":{"reasoning_tokens":4},"total_tokens":14})
}

fn interaction_usage() -> Value {
    json!({"total_input_tokens":8,"total_cached_tokens":5,"total_output_tokens":2,
        "total_thought_tokens":4,"total_tool_use_tokens":0,"total_tokens":14,
        "input_tokens_by_modality":[{"modality":"text","tokens":8}]})
}

fn chat_reply() -> Value {
    json!({"id":"chatcmpl-fixture","model":CHAT,"object":"chat.completion",
        "choices":[{"index":0,"message":{"role":"assistant","content":"OK ✓"},"finish_reason":"stop"}],
        "usage":chat_usage()})
}

fn interaction_reply() -> Value {
    json!({"id":"interaction-fixture","model":INTERACTIONS,"object":"interaction","status":"completed",
        "steps":[{"type":"model_output","content":[{"type":"text","text":"OK ✓"}]}],
        "usage":interaction_usage()})
}

fn full_history() -> Value {
    json!([
        {"type":"user_input","content":[{"type":"text","text":"One"}]},
        {"type":"model_output","content":[{"type":"text","text":"Two"}]},
        {"type":"user_input","content":[{"type":"text","text":"Three"}]}
    ])
}

pub(super) async fn chat_supplier(
    State(s): State<Arc<Provider>>,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert_eq!(h["authorization"], "Bearer fixture-supplier");
    assert!(!h.contains_key("x-goog-api-key") && !h.contains_key("idempotency-key"));
    assert_eq!(body["model"], CHAT);
    assert!(body["messages"].is_array() && body["max_completion_tokens"].is_u64());
    let stream = body["stream"] == true;
    if stream {
        assert_eq!(body["stream_options"]["include_usage"], true);
    }
    supplier(&s, stream, chat_reply())
}

pub(super) async fn interactions_supplier(
    State(s): State<Arc<Provider>>,
    uri: axum::http::Uri,
    h: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert_eq!(uri.path(), "/v1/interactions");
    gemini_cache_fixture::assert_headers(&h);
    assert_eq!(body["model"], INTERACTIONS);
    assert_eq!(body["store"], false);
    assert!(body["generation_config"]["max_output_tokens"].is_u64());
    assert!(body["previous_interaction_id"].is_null());
    if body["system_instruction"] == "history fixture" {
        assert_eq!(body["input"], full_history());
    }
    supplier(&s, body["stream"] == true, interaction_reply())
}

fn chat_frames() -> Vec<Bytes> {
    let frame = |choices: Value, usage| {
        data(json!({"id":"chatcmpl-fixture","model":CHAT,
        "object":"chat.completion.chunk","choices":choices,"usage":usage}))
    };
    vec![
        frame(
            json!([{"index":0,"delta":{"role":"assistant","content":"OK ✓"},"finish_reason":null}]),
            Value::Null,
        ),
        frame(
            json!([{"index":0,"delta":{},"finish_reason":"stop"}]),
            Value::Null,
        ),
        frame(json!([]), chat_usage()),
        Bytes::from_static(b"data: [DONE]\n\n"),
    ]
}

fn interaction_frames() -> Vec<Bytes> {
    vec![
        data(
            json!({"event_type":"interaction.created","interaction":{"id":"interaction-fixture",
            "model":INTERACTIONS,"status":"in_progress"}}),
        ),
        data(json!({"event_type":"step.start","index":0,"step":{"type":"model_output"}})),
        data(
            json!({"event_type":"step.delta","index":0,"delta":{"type":"text","text":"OK ✓"},
            "metadata":{"total_usage":interaction_usage()}}),
        ),
        data(json!({"event_type":"step.stop","index":0})),
        data(
            json!({"event_type":"interaction.completed","interaction":{"id":"interaction-fixture",
            "model":INTERACTIONS,"status":"completed"}}),
        ),
    ]
}

fn arm(source: &Source, frames: &[Bytes]) {
    let writer = StreamWriter::arm(source, "text/event-stream");
    for frame in frames {
        writer.write(frame.clone());
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn qualification_checks_the_exact_model_and_native_endpoint_before_sending() {
    let f = Fixture::new().await;
    let q = qualifier(&f).await;
    let catalogs = Arc::new(AtomicUsize::new(0));
    let reads = catalogs.clone();
    let provider = Arc::new(Provider::default());
    let listener = Listener::start(
        Router::new()
            .route(
                "/v1/models",
                get(move || {
                    let chat = reads.fetch_add(1, SeqCst) > 0;
                    async move {
                        let path = if chat {
                            "/chat/completions"
                        } else {
                            "/responses"
                        };
                        Json(json!({"data":[
                            {"id":CHAT,"supported_endpoints":[path]},
                            {"id":CHAT.to_uppercase(),"supported_endpoints":["/chat/completions"]}
                        ]}))
                    }
                }),
            )
            .route("/v1/chat/completions", post(chat_supplier))
            .with_state(provider.clone()),
    )
    .await;
    let mut source = Source {
        id: Uuid::new_v4(),
        item: Uuid::new_v4(),
        provider,
        listener,
    };
    f.vault
        .put(source.id, Purpose::Provider, 0, b"fixture-supplier")
        .await
        .unwrap();
    let profile = tempfile::NamedTempFile::new().unwrap();
    for expected in [false, true] {
        let spec = native_profile(f.scope, &source, WireApi::ChatCompletions, CHAT, 1000, 0);
        fs::write(profile.path(), spec.to_string()).unwrap();
        let scope = qualification::scope(&q, &f.origin).await.unwrap();
        let result =
            qualification::check(scope, &f.vault, profile.path(), &OutboundPolicy::default()).await;
        assert_eq!(result.is_ok(), expected, "{result:?}");
        assert_eq!(source.provider.sends.load(SeqCst), usize::from(expected));
        source.item = Uuid::new_v4();
    }
    assert_eq!(catalogs.load(SeqCst), 2);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn hosted_interactions_dispatches_full_history_without_provider_storage() {
    let f = Fixture::new().await;
    let wire = WireApi::GeminiInteractions;
    let source = qualify_native(&f, wire, INTERACTIONS).await;
    let mut body = hosted_probe_body(wire, INTERACTIONS, "One", 64, false);
    body["input"] = full_history();
    body["system_instruction"] = json!("history fixture");
    body["store"] = json!(false);
    let reply = f
        .http
        .post(format!("{}/v1/interactions", f.server.url))
        .header("x-goog-api-key", &f.bearer)
        .json(&body)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let id = request_id(&reply);
    assert_eq!(reply.json::<Value>().await.unwrap(), interaction_reply());
    assert_usage(&receipt(&f, id).await, "6");
    assert_eq!(source.provider.sends.load(SeqCst), 2);
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL; set RELAY_TEST_PG_BIN"]
async fn hosted_chat_and_interactions_dispatch_and_settle_native_json_and_sse() {
    let f = Fixture::new().await;
    for (wire, model, native, frames) in [
        (WireApi::ChatCompletions, CHAT, chat_reply(), chat_frames()),
        (
            WireApi::GeminiInteractions,
            INTERACTIONS,
            interaction_reply(),
            interaction_frames(),
        ),
    ] {
        let source = qualify_native(&f, wire, model).await;
        // A cheaper Responses binding for this exact model cannot serve either protocol.
        stock(
            &f.admin,
            f.scope,
            &f.b,
            Uuid::new_v4(),
            model,
            1000,
            ["1", ".1", "2"],
        )
        .await;
        let path = hosted_text_path(wire, model, false).unwrap();
        let request = |path: &str, body: &Value| {
            let request = f.http.post(format!("{}{path}", f.server.url)).json(body);
            if wire == WireApi::ChatCompletions {
                request.bearer_auth(&f.bearer)
            } else {
                request.header("x-goog-api-key", &f.bearer)
            }
        };
        let text = |stream| hosted_probe_body(wire, model, "Fixture text", 64, stream);
        let reject = request(&path, &text(true)).send().await.unwrap();
        assert_eq!(
            reject.status(),
            403,
            "streaming needs its own qualification"
        );
        assert_eq!(source.provider.sends.load(SeqCst), 1);
        let operation = format!("{}-json", wire.as_str());
        let keyed = |body: &Value| request(&path, body).header("idempotency-key", &operation);
        let reply = keyed(&text(false))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let id = request_id(&reply);
        assert_eq!(reply.json::<Value>().await.unwrap(), native);
        let status = receipt(&f, id).await;
        assert_usage(&status, "6");
        assert_eq!(status["basis"], "provider_final");
        assert_eq!(status["charge_micro_usd"], "41");
        let repeated = keyed(&text(false)).send().await.unwrap();
        assert_eq!(repeated.status(), 409);
        assert_eq!(request_id(&repeated), id);
        assert_eq!(
            repeated.json::<Value>().await.unwrap()["error"]["code"],
            "relay_request_result_unavailable"
        );
        // The stream is not qualified yet. A previously used operation label
        // must still conflict before selecting a new route or opening SSE.
        let conflict = keyed(&text(true)).send().await.unwrap();
        assert_eq!(conflict.status(), 409);
        assert_eq!(conflict.headers()["content-type"], "application/json");
        assert!(!conflict.headers().contains_key("x-request-id"));
        assert_eq!(
            conflict.json::<Value>().await.unwrap()["error"]["code"],
            "relay_idempotency_conflict"
        );
        assert_eq!(source.provider.sends.load(SeqCst), 2);
        assert_eq!(receipt(&f, id).await, status);

        if wire == WireApi::GeminiInteractions {
            for (field, value) in [
                ("previous_interaction_id", json!("interaction-fixture")),
                ("continuation_token", json!("checkpoint")),
                ("store", json!(true)),
                ("tools", json!([])),
            ] {
                let mut body = text(false);
                body[field] = value;
                assert_eq!(request(&path, &body).send().await.unwrap().status(), 400);
            }
            assert_eq!(source.provider.sends.load(SeqCst), 2);
            // The beta ingress spelling does not rewrite the approved stable upstream.
            let beta = request("/v1beta/interactions", &text(false))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
            assert_eq!(beta.json::<Value>().await.unwrap(), native);
        }

        arm(&source, &frames);
        text_stream_fixture::check(&f, &qualifier(&f).await, Uuid::new_v4(), source.item)
            .await
            .unwrap();
        for include_usage in [false, true] {
            let mut body = text(true);
            if wire == WireApi::ChatCompletions {
                body["stream_options"] = json!({"include_usage":include_usage});
            } else if include_usage {
                continue;
            }
            arm(&source, &frames);
            let reply = request(&path, &body)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
            let id = request_id(&reply);
            let mut visible = frames.clone();
            if wire == WireApi::ChatCompletions && !include_usage {
                visible.remove(2);
            }
            assert_eq!(reply.bytes().await.unwrap(), visible.concat());
            let status = receipt(&f, id).await;
            assert_usage(&status, "6");
            assert_eq!(status["execution"], "completed");
            assert_eq!(status["charge_micro_usd"], "41");
        }

        // A usage frame without the protocol's terminal does not confirm success.
        arm(&source, &frames[..frames.len() - 1]);
        let cut = format!("{}-cut", wire.as_str());
        let interrupted = || request(&path, &text(true)).header("idempotency-key", &cut);
        let reply = interrupted()
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let id = request_id(&reply);
        let body = reply.text().await.unwrap();
        assert!(body.contains("relay_outcome_pending"));
        assert!(!body.contains("data: [DONE]") && !body.contains("interaction.completed"));
        let status = receipt(&f, id).await;
        assert_usage(&status, "6");
        assert_eq!(status["execution"], "uncertain");
        assert_eq!(status["accounting"], "pending");
        let sends = source.provider.sends.load(SeqCst);
        let repeated = interrupted().send().await.unwrap();
        assert_eq!(repeated.status(), 409);
        assert_eq!(request_id(&repeated), id);
        assert_eq!(
            repeated.json::<Value>().await.unwrap()["error"]["code"],
            "relay_request_in_progress"
        );
        assert_eq!(source.provider.sends.load(SeqCst), sends);
        assert_eq!(f.b.provider.sends.load(SeqCst), 0);
    }
}
