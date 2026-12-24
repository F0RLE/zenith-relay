use super::*;
use zenith_relay_core::ProtocolFeature;
use zenith_relay_core::model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle};

#[tokio::test]
async fn source_payment_and_model_refusals_preserve_scope_and_safe_fallback() {
    for (scenario, rejection_status, rejection_code) in [
        (
            "payment",
            StatusCode::PAYMENT_REQUIRED,
            "insufficient_balance",
        ),
        ("billing", StatusCode::PAYMENT_REQUIRED, "billing_error"),
        ("uncertain", StatusCode::PAYMENT_REQUIRED, "billing_error"),
        (
            "throttle",
            StatusCode::TOO_MANY_REQUESTS,
            "future_quota_hint",
        ),
        ("missing", StatusCode::NOT_FOUND, "model_not_found"),
        (
            "unsupported",
            StatusCode::NOT_ACCEPTABLE,
            "model_not_supported",
        ),
        ("access", StatusCode::FORBIDDEN, "model_not_available"),
        (
            "fallback",
            StatusCode::PAYMENT_REQUIRED,
            "insufficient_balance",
        ),
    ] {
        let payment = rejection_status == StatusCode::PAYMENT_REQUIRED;
        let observed = Arc::new(Mutex::new(Vec::<String>::new()));
        let captured = observed.clone();
        let upstream = spawn(Router::new().route(
            "/v1/responses",
            post(move |Json(body): Json<Value>| {
                let model = body["model"].as_str().unwrap().to_owned();
                captured.lock().unwrap().push(model.clone());
                async move {
                    if payment || model == "synthetic-blocked" {
                        let mut error =
                            json!({"code":rejection_code,"message":"Synthetic refusal"});
                        if rejection_code == "billing_error" {
                            error["type"] = "billing_error".into();
                        }
                        if scenario == "throttle" {
                            error["message"] = "not insufficient balance".into();
                            // Keep the wait beyond the gateway's bounded retry window.
                            error["retry_after"] = 120.into();
                        }
                        (rejection_status, Json(json!({"error":error}))).into_response()
                    } else {
                        Json(json!({"id":"resp_synthetic","status":"completed","output":[]}))
                            .into_response()
                    }
                }
            }),
        ))
        .await;
        let healthy = spawn(Router::new().route(
            "/v1/responses",
            post(|| async {
                Json(json!({"id":"resp_synthetic_reserve","status":"completed","output":[]}))
            }),
        ))
        .await;
        let mut sources = Vec::new();
        let has_reserve = matches!(scenario, "fallback" | "uncertain");
        for (id, server, priority) in [("primary", &upstream, 20), ("reserve", &healthy, 0)] {
            if id == "reserve" && !has_reserve {
                continue;
            }
            let mut source = RuntimeSource::unrestricted(ProviderSource {
                id: id.into(),
                name: "Synthetic API".into(),
                base_url: format!("{}/v1", server.base_url),
                api_key: SOURCE_KEY.into(),
                proxy_url: None,
                wire_api: WireApi::Responses,
                models: vec!["synthetic-blocked".into(), "synthetic-ready".into()],
            });
            source.policy.priority = priority;
            sources.push(source);
        }
        let runtime = Arc::new(
            GatewayRuntime::from_pool(
                sources,
                vec![RuntimeLocalKey::unrestricted(LocalGatewayKey {
                    id: "synthetic-key".into(),
                    secret: LOCAL_KEY.into(),
                })],
                GatewayRuntimeOptions {
                    route_recovery_enabled: payment,
                    ..Default::default()
                },
                Arc::new(|_| {}),
            )
            .unwrap(),
        );
        let server = spawn(gateway::router(runtime.clone())).await;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(4))
            .build()
            .unwrap();
        for model in ["synthetic-blocked", "synthetic-ready"] {
            let response = client
                .post(format!("{}/v1/responses", server.base_url))
                .bearer_auth(LOCAL_KEY)
                .json(&json!({"model":model,"input":"Synthetic input","stream":false}))
                .send()
                .await
                .unwrap_or_else(|error| panic!("{scenario}/{model}: {error}"));
            let expected = if scenario != "fallback"
                && ((payment && !has_reserve) || model == "synthetic-blocked")
            {
                rejection_status
            } else {
                StatusCode::OK
            };
            assert_eq!(response.status(), expected, "{scenario}/{model}");
            if expected == StatusCode::PAYMENT_REQUIRED {
                assert_eq!(response.headers()["x-should-retry"], "false");
            }
            let body: Value = response.json().await.unwrap();
            if expected == StatusCode::PAYMENT_REQUIRED {
                assert_eq!(body["error"]["code"], rejection_code);
                assert_eq!(body["error"]["type"], "billing_error");
            }
        }
        let order = runtime.candidate_runtime_order();
        let primary = order
            .iter()
            .find(|candidate| candidate.member_key == "source:primary")
            .unwrap();
        assert_eq!(primary.balance_wait, payment);
        assert!(!primary.quota_wait);
        assert_eq!(primary.all_models_have_retry, payment);
        if !payment {
            assert!(primary.available);
            assert_eq!(primary.model_retries.len(), 1);
            assert_eq!(primary.model_retries[0].model, "synthetic-blocked");
        }
        if payment && !has_reserve {
            let mut socket = client
                .get(format!("{}/v1/responses", server.base_url))
                .bearer_auth(LOCAL_KEY)
                .upgrade()
                .send()
                .await
                .unwrap()
                .into_websocket()
                .await
                .unwrap();
            socket
                .send(ClientWsMessage::Text(
                    json!({"type":"response.create","model":"synthetic-ready","input":"Synthetic input"}).to_string(),
                ))
                .await
                .unwrap();
            let frame =
                receive_websocket_data_with_timeout(&mut socket, Duration::from_secs(4)).await;
            let ClientWsMessage::Text(frame) = frame else {
                panic!("expected an error frame")
            };
            let frame: Value = serde_json::from_str(&frame).unwrap();
            assert_eq!(frame["status"], 402);
            assert_eq!(frame["error"]["code"], rejection_code);
        }
        assert_eq!(observed.lock().unwrap().len(), if payment { 1 } else { 2 });
        if has_reserve {
            let reserve = order
                .iter()
                .find(|candidate| candidate.member_key == "source:reserve")
                .unwrap();
            assert!(reserve.available);
            // Ambiguous billing never replays the first request. A new
            // independent request can still use the healthy source.
            assert_eq!(
                reserve.dispatches,
                if scenario == "uncertain" { 1 } else { 2 }
            );
        }
    }
}

#[tokio::test]
async fn reasoning_checks_exact_capabilities_and_preserves_supported_native_extensions() {
    for (client, upstream_wire_api) in WireApi::ALL
        .map(|protocol| (protocol, protocol))
        .into_iter()
        .chain([(WireApi::Responses, WireApi::Messages)])
    {
        for (reasoning_status, declared_effort) in [
            (CapabilityStatus::Unsupported, None),
            (CapabilityStatus::Declared, Some("low")),
            (CapabilityStatus::Declared, Some("high")),
        ] {
            for reference_support in [false, true] {
                let observed = Arc::new(Mutex::new(Vec::new()));
                let captured = observed.clone();
                let response_body = match upstream_wire_api {
                    WireApi::GeminiInteractions => {
                        json!({"id":"interaction_synthetic","status":"completed","outputs":[{"type":"text","text":"synthetic response"}]})
                    }
                    WireApi::Responses => json!({
                        "id":"resp_synthetic",
                        "status":"completed",
                        "output":[],
                        "model":"synthetic-model",
                        "usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}
                    }),
                    WireApi::ChatCompletions => json!({
                        "id":"chatcmpl_synthetic",
                        "object":"chat.completion",
                        "model":"synthetic-model",
                        "choices":[{"index":0,"message":{"role":"assistant","content":"synthetic response"},"finish_reason":"stop"}],
                        "usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}
                    }),
                    WireApi::Messages => json!({
                        "id":"msg_synthetic",
                        "type":"message",
                        "role":"assistant",
                        "content":[{"type":"text","text":"synthetic response"}],
                        "stop_reason":"end_turn",
                        "usage":{"input_tokens":3,"output_tokens":2}
                    }),
                    WireApi::Gemini => json!({
                        "responseId":"gemini_synthetic",
                        "candidates":[{"index":0,"content":{"role":"model","parts":[{"text":"synthetic response"}]},"finishReason":"STOP"}],
                        "usageMetadata":{"promptTokenCount":3,"candidatesTokenCount":2,"totalTokenCount":5}
                    }),
                };
                let upstream =
                    spawn(Router::new().fallback(post(move |Json(body): Json<Value>| {
                        captured.lock().unwrap().push(body);
                        async move { Json(response_body) }
                    })))
                    .await;
                let mut source = RuntimeSource::unrestricted(ProviderSource {
                    id: "synthetic-source".into(),
                    name: "Synthetic source".into(),
                    base_url: format!("{}/v1", upstream.base_url),
                    api_key: SOURCE_KEY.into(),
                    proxy_url: None,
                    wire_api: upstream_wire_api,
                    models: vec!["synthetic-model".into()],
                });
                source.protocol_config.endpoint_hint = Some(upstream_wire_api);
                source.protocol_config.capabilities = vec![ModelEndpointCapability {
                    model_id: "synthetic-model".into(),
                    upstream_wire_api,
                    status: CapabilityStatus::Unknown,
                    origin: CapabilityOrigin::Catalog,
                    checked_at_ms: 1,
                    features: [(ProtocolFeature::Reasoning, reasoning_status)].into(),
                    reasoning_efforts: declared_effort.into_iter().map(str::to_owned).collect(),
                    token_limits: Default::default(),
                    service_tiers: None,
                }];
                let runtime = GatewayRuntime::from_pool(
                vec![source],
                vec![RuntimeLocalKey::unrestricted(LocalGatewayKey {
                    id: "synthetic-key".into(),
                    secret: LOCAL_KEY.into(),
                })],
                GatewayRuntimeOptions {
                    model_metadata_catalog: Some(ModelMetadataCatalogHandle::new(
                        ModelMetadataCatalog::from_models_dev_json(&json!({
                            "vendor/synthetic-model": {"reasoning":reference_support,"reasoning_effort_levels":["low","high"]}
                        }).to_string()).unwrap()
                    )),
                    ..GatewayRuntimeOptions::default()
                },
                Arc::new(|_| {}),
            )
            .unwrap();
                let gateway = spawn(gateway::router(Arc::new(runtime))).await;
                let (path, body, field) = native_request(client);
                let response = reqwest::Client::new()
                    .post(format!("{}{path}", gateway.base_url))
                    .bearer_auth(LOCAL_KEY)
                    .json(&body)
                    .send()
                    .await
                    .unwrap();
                let supports_request = reference_support
                    && reasoning_status != CapabilityStatus::Unsupported
                    && (client == WireApi::Messages || declared_effort == Some("high"));
                if !supports_request {
                    assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{client:?}");
                    assert!(observed.lock().unwrap().is_empty());
                } else if client == upstream_wire_api {
                    assert_eq!(response.status(), StatusCode::OK, "{client:?}");
                    assert_eq!(
                        observed.lock().unwrap()[0][field],
                        body[field],
                        "{client:?}"
                    );
                } else {
                    assert_eq!(response.status(), StatusCode::OK);
                    assert_eq!(observed.lock().unwrap().len(), 1);
                }
            }
        }
    }
}

#[tokio::test]
async fn interleaved_system_checks_exact_route_evidence_before_reserving_or_sending() {
    for client in [WireApi::Responses, WireApi::Messages] {
        for reference in [None, Some(false), Some(true)] {
            for status in [
                CapabilityStatus::Unknown,
                CapabilityStatus::Confirmed,
                CapabilityStatus::Unsupported,
            ] {
                let observed = Arc::new(Mutex::new(Vec::new()));
                let captured = observed.clone();
                let upstream = spawn(Router::new().fallback(post(move |Json(body): Json<Value>| {
                    captured.lock().unwrap().push(body);
                    async move { Json(json!({
                        "id":"msg_synthetic", "type":"message", "role":"assistant",
                        "content":[{"type":"text","text":"Synthetic result"}],
                        "stop_reason":"end_turn", "usage":{"input_tokens":3,"output_tokens":2}
                    })) }
                }))).await;
                let mut source = RuntimeSource::unrestricted(ProviderSource {
                    id: "synthetic-source".into(),
                    name: "Synthetic source".into(),
                    base_url: format!("{}/v1", upstream.base_url),
                    api_key: SOURCE_KEY.into(),
                    proxy_url: None,
                    wire_api: WireApi::Messages,
                    models: vec!["synthetic-model".into()],
                });
                source.protocol_config.endpoint_hint = Some(WireApi::Messages);
                source.protocol_config.capabilities = vec![ModelEndpointCapability {
                    model_id: "synthetic-model".into(),
                    upstream_wire_api: WireApi::Messages,
                    status: CapabilityStatus::Declared,
                    origin: CapabilityOrigin::Manual,
                    checked_at_ms: 1,
                    features: [(ProtocolFeature::InterleavedSystem, status)].into(),
                    reasoning_efforts: Vec::new(),
                    token_limits: Default::default(),
                    service_tiers: None,
                }];
                let metadata = json!({"vendor/synthetic-model":{
                    "reasoning":false, "interleaved_system":reference
                }});
                let runtime = Arc::new(
                    GatewayRuntime::from_pool(
                        vec![source],
                        vec![RuntimeLocalKey::unrestricted(LocalGatewayKey {
                            id: "synthetic-key".into(),
                            secret: LOCAL_KEY.into(),
                        })],
                        GatewayRuntimeOptions {
                            model_metadata_catalog: Some(ModelMetadataCatalogHandle::new(
                                ModelMetadataCatalog::from_models_dev_json(&metadata.to_string())
                                    .unwrap(),
                            )),
                            ..GatewayRuntimeOptions::default()
                        },
                        Arc::new(|_| {}),
                    )
                    .unwrap(),
                );
                let gateway = spawn(gateway::router(runtime.clone())).await;
                let history = json!([
                    {"role":"user","content":"Earlier task"},
                    {"role":"assistant","content":"Earlier answer"},
                    {"role":"user","content":"Current task"},
                    {"role":"system","content":"Current instruction"}
                ]);
                let body = if client == WireApi::Messages {
                    json!({"model":"synthetic-model", "max_tokens":64, "messages":history})
                } else {
                    json!({"model":"synthetic-model", "input":history})
                };
                let path = if client == WireApi::Messages {
                    "messages"
                } else {
                    "responses"
                };
                let response = reqwest::Client::new()
                    .post(format!("{}/v1/{path}", gateway.base_url))
                    .bearer_auth(LOCAL_KEY)
                    .json(&body)
                    .send()
                    .await
                    .unwrap();
                let excluded = reference == Some(false) || status == CapabilityStatus::Unsupported;
                let available = reference == Some(true) || status.available();
                let allowed = !excluded && (client == WireApi::Messages || available);
                assert_eq!(
                    response.status(),
                    if allowed {
                        StatusCode::OK
                    } else {
                        StatusCode::BAD_REQUEST
                    },
                    "client={client:?} reference={reference:?} route={status:?}"
                );
                let _ = response.bytes().await.unwrap();
                let requests = observed.lock().unwrap();
                assert_eq!(requests.len(), usize::from(allowed));
                assert_eq!(
                    runtime.candidate_runtime_order()[0].dispatches,
                    u64::from(allowed)
                );
                if allowed {
                    if client == WireApi::Messages {
                        assert_eq!(requests[0]["messages"], body["messages"]);
                    } else {
                        assert_eq!(requests[0]["messages"][3]["role"], "system");
                        assert_eq!(
                            requests[0]["messages"][3]["content"][0]["text"],
                            "Current instruction"
                        );
                    }
                }
            }
        }
    }
}

fn native_request(protocol: WireApi) -> (&'static str, Value, &'static str) {
    match protocol {
        WireApi::GeminiInteractions => (
            "/v1beta/interactions",
            json!({"model":"synthetic-model","input":"synthetic input","generation_config":{"thinking_level":"high"}}),
            "generation_config",
        ),
        WireApi::Responses => (
            "/v1/responses",
            json!({"model":"synthetic-model", "input":"synthetic input",
                "reasoning":{"effort":"high", "summary":"auto"}}),
            "reasoning",
        ),
        WireApi::ChatCompletions => (
            "/v1/chat/completions",
            json!({"model":"synthetic-model", "messages":[{"role":"user","content":"synthetic input"}],
                "reasoning_effort":"high"}),
            "reasoning_effort",
        ),
        WireApi::Messages => (
            "/v1/messages",
            json!({"model":"synthetic-model", "max_tokens":2048,
                "messages":[{"role":"user","content":"synthetic input"}],
                "thinking":{"type":"enabled","budget_tokens":1024}}),
            "thinking",
        ),
        WireApi::Gemini => (
            "/v1beta/models/synthetic-model:generateContent",
            json!({"contents":[{"role":"user","parts":[{"text":"synthetic input"}]}],
                "generationConfig":{"thinkingConfig":{"thinkingLevel":"HIGH","includeThoughts":true}}}),
            "generationConfig",
        ),
    }
}
