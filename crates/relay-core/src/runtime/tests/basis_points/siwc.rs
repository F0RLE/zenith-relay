use super::*;

mod admission;
mod cache_context;
mod cache_policy;
mod catalog;
mod compaction_recovery;
mod continuation;
mod errors;
mod inventory;
mod json;
mod output_limits;
mod queue;
mod reasoning;
mod streaming;
mod transport;
pub(super) mod upstream;
mod warmup;

async fn runtime(siwc: &AccessServer, native: &AccessServer) -> Arc<GatewayRuntime> {
    runtime_with_sources(siwc, native, Vec::new()).await
}

async fn runtime_with_sources(
    siwc: &AccessServer,
    native: &AccessServer,
    sources: Vec<RuntimeSource>,
) -> Arc<GatewayRuntime> {
    siwc.state
        .websocket_generations
        .store(true, Ordering::SeqCst);
    native
        .state
        .websocket_generations
        .store(true, Ordering::SeqCst);
    let mut runtime = retry_admission::pool_runtime_with_sources(siwc, 1, true, sources).await;
    let account = runtime
        .account_state
        .executors
        .get_mut("synthetic-account-0")
        .unwrap();
    account.transport = OAuthClientKind::Siwc.transport();
    account.responses_url = siwc.responses_url.clone();
    runtime
        .account_state
        .executors
        .get_mut("synthetic-account-1")
        .unwrap()
        .responses_url = native.responses_url.clone();
    Arc::new(runtime)
}

#[tokio::test]
async fn account_wake_sends_one_short_generation_to_the_selected_siwc_connection() {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    *crate::poison::mutex(&siwc.state.generation_body) = json!({
        "id":"synthetic-wake", "status":"completed", "model":"gpt-test", "output":[{
            "type":"message","role":"assistant","content":[{"type":"output_text","text":"OK"}]
        }],
        "usage":{"input_tokens":4, "output_tokens":1, "total_tokens":5},
    });
    let runtime = runtime(&siwc, &native).await;
    let response = crate::gateway::execute_account_wake(
        runtime,
        crate::gateway::AccountWakeRequest {
            local_key_id: "system-gateway-key".into(),
            account_id: "synthetic-account-0".into(),
            model_id: "gpt-test".into(),
            output_token_cap: 8,
        },
    )
    .await;
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["usage"]["output_tokens"],
        1
    );
    let bodies = crate::poison::mutex(&siwc.state.generation_bodies);
    assert_eq!(bodies.len(), 1);
    assert_eq!(
        bodies[0]["input"],
        json!([{"role":"user","content":"Say OK."}])
    );
    assert_eq!(bodies[0]["store"], false);
    assert!(bodies[0].get("max_output_tokens").is_none());
    assert!(bodies[0].get("tools").is_none());
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn siwc_uses_websocket_upstream_for_both_client_modes_and_preserves_tool_history() {
    for (stream, debug) in [(false, false), (true, false), (false, true), (true, true)] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        siwc.state.stream_generations.store(true, Ordering::SeqCst);
        *crate::poison::mutex(&siwc.state.generation_body) = json!({
            "id":"synthetic-siwc-response","status":"completed","output":[{
                "type":"message","role":"assistant","content":[{
                    "type":"output_text","text":"Synthetic SIWC answer"
                }]
            }]
        });
        let events = Arc::new(Mutex::new(Vec::<crate::UsageEvent>::new()));
        let captured = events.clone();
        let finished = Arc::new(Notify::new());
        let notified = finished.clone();
        let mut runtime = runtime(&siwc, &native).await;
        let settings = Arc::get_mut(&mut runtime).unwrap();
        settings.diagnostics_enabled = if debug { || true } else { || false };
        settings.usage = Arc::new(move |event| {
            crate::poison::mutex(&captured).push(event);
            notified.notify_one();
        });
        let (base, task) = recovery::gateway(runtime).await;
        let input = json!([
            {"type":"function_call","name":"lookup","call_id":"call_synthetic","arguments":"{}"},
            {"type":"function_call_output","call_id":"call_synthetic","output":"Synthetic result"}
        ]);
        let response = retry_admission::bounded_client()
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(
                &json!({"model":"gpt-test","input":input,"stream":stream,"tools":[{
                    "type":"function","name":"lookup","parameters":{"type":"object"}
                }]}),
            )
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{text}");
        assert!(text.contains("Synthetic SIWC answer"), "{text}");
        if stream {
            assert!(text.contains("response.completed"), "{text}");
        } else {
            assert_eq!(
                serde_json::from_str::<Value>(&text).unwrap()["status"],
                "completed"
            );
        }
        tokio::time::timeout(Duration::from_secs(3), finished.notified())
            .await
            .unwrap();
        let events = crate::poison::mutex(&events);
        let attempts: Vec<_> = events
            .iter()
            .filter(|event| !event.is_request_completion())
            .collect();
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].attempt, 1);
        crate::gateway::test_support::assert_output_timing(attempts[0]);
        let transport = attempts[0].routing.as_ref().unwrap().transport.as_ref();
        assert_eq!(transport.is_some(), debug);
        if debug {
            assert_eq!(transport.unwrap().session_wait_ms, Some(0));
        }
        if debug && !stream {
            let transport = transport.unwrap();
            assert_eq!(transport.upstream_response_ms, Some(attempts[0].latency_ms));
            assert!(transport.client_response_ready_ms.unwrap() >= attempts[0].latency_ms);
        }
        let bodies = crate::poison::mutex(&siwc.state.generation_bodies);
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["stream"], true);
        assert_eq!(bodies[0]["store"], false);
        assert_eq!(bodies[0]["input"][0]["type"], "additional_tools");
        assert_eq!(bodies[0]["input"][0]["role"], "developer");
        if let Some(payload) = transport.map(|t| t.request_payload.as_ref().unwrap()) {
            let frames = crate::poison::mutex(&siwc.state.websocket_bodies);
            let frame = &frames[0];
            let sizes = payload.socket_frame_bytes.unwrap();
            let declaration = crate::json_size::serialized_bytes(&frame["input"][0]);
            let root = frame
                .get("tools")
                .map_or(0, crate::json_size::serialized_bytes);
            assert_eq!(sizes.tools, declaration + root);
            assert_eq!(
                payload.json_bytes,
                crate::json_size::serialized_bytes(frame)
            );
            assert_eq!(
                sizes.tools + sizes.input + sizes.instructions + sizes.other,
                payload.json_bytes
            );
        }
        assert_eq!(bodies[0]["input"][1], input[0]);
        assert_eq!(bodies[0]["input"][2], input[1]);
        assert_eq!(siwc.state.access_requests.load(Ordering::SeqCst), 0);
        assert_eq!(
            siwc.state.http_generation_requests.load(Ordering::SeqCst),
            0
        );
        assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);
        assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
        task.abort();
    }
}

#[tokio::test]
async fn siwc_compaction_keeps_the_generation_prefix_and_reuses_the_checkpoint() {
    for (endpoint, stream, foreign, large) in [
        ("responses", false, false, false),
        ("responses", true, false, true),
        ("responses/compact", false, false, false),
        ("responses/compact", false, false, true),
        ("responses/compact", false, true, false),
        ("responses", true, true, false),
    ] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        siwc.state.stream_generations.store(true, Ordering::SeqCst);
        let summary = json!({
            "id":"synthetic-siwc-summary","status":"completed","output":[{
                "type":"message","role":"assistant","content":[{
                    "type":"output_text","text":"Keep the synthetic task and its next step."
                }]
            }], "usage":{"input_tokens":40,"output_tokens":10}
        });
        let mut ordinary = summary.clone();
        ordinary["id"] = json!("synthetic-siwc-ordinary");
        let mut followup = summary.clone();
        followup["id"] = json!("synthetic-siwc-followup");
        crate::poison::mutex(&siwc.state.generation_replies).extend([
            (StatusCode::OK, ordinary),
            (StatusCode::OK, summary),
            (StatusCode::OK, followup),
        ]);
        let runtime = runtime(&siwc, &native).await;
        for (account, zone) in [
            ("synthetic-account-0", "Asia/Tokyo"),
            ("synthetic-account-1", "Europe/Amsterdam"),
        ] {
            runtime
                .set_account_proxy_timezone(
                    account,
                    Some(crate::request_timezone::ProxyTimezone {
                        timezone: zone.into(),
                        observed_at_ms: crate::unix_time_ms(),
                    }),
                )
                .unwrap();
        }
        if foreign {
            compaction_recovery::siwc_only(&runtime);
        }
        let (base, task) = recovery::gateway(runtime).await;
        let client = retry_admission::bounded_client();
        let history = "Synthetic task history <environment_context><timezone>UTC</timezone></environment_context>";
        let input = if foreign {
            json!([
                {"role":"user","content":"Retained task history"},
                {"type":"compaction","encrypted_content":"foreign-compact"},
                {"role":"user","content":history}
            ])
        } else {
            json!([{"role":"user","content":history}])
        };
        let mut request = if large {
            catalog::request(false)
        } else {
            json!({"model":"gpt-test","stream":false,
                "tools":[{"type":"function","name":"lookup","parameters":{"type":"object"}}],
                "parallel_tool_calls":false,
                "reasoning":{"effort":"high"},
                "prompt_cache_key":"synthetic-siwc-compaction",
                "prompt_cache_options":{"mode":"implicit","ttl":"30m"}})
        };
        request["tool_choice"] = json!("auto");
        request["input"] = input.clone();
        let session = "synthetic-siwc-compaction";
        let ordinary = client
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .header("x-codex-session-id", session)
            .json(&request)
            .send()
            .await
            .unwrap();
        assert_eq!(ordinary.status(), StatusCode::OK);
        assert_eq!(
            ordinary.json::<Value>().await.unwrap()["id"],
            "synthetic-siwc-ordinary"
        );
        let cache_key = request["prompt_cache_key"].clone();
        request["stream"] = json!(stream);
        if endpoint == "responses" {
            request["input"]
                .as_array_mut()
                .unwrap()
                .push(json!({"type":"compaction_trigger"}));
        } else if foreign {
            // A self-contained compacted window makes the old predecessor redundant.
            request["previous_response_id"] = json!("resp_before_foreign_checkpoint");
        }
        let response = client
            .post(format!("{base}/v1/{endpoint}"))
            .bearer_auth("local-secret")
            .header("x-codex-session-id", session)
            .json(&request)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        let body = if stream {
            text.lines()
                .filter_map(|line| serde_json::from_str::<Value>(line.strip_prefix("data: ")?).ok())
                .find(|event| event["type"] == "response.completed")
                .expect("completed compaction stream")["response"]
                .clone()
        } else {
            serde_json::from_str::<Value>(&text).unwrap()
        };
        assert_eq!(status, StatusCode::OK, "{endpoint}: {body}");
        if endpoint == "responses/compact" {
            assert_eq!(body["object"], "response.compaction");
        }
        assert_eq!(body["output"][0]["type"], "compaction");
        assert_eq!(body["usage"]["input_tokens"], 40);
        {
            let frames = crate::poison::mutex(&siwc.state.websocket_bodies);
            let [normal, compacted] = frames.as_slice() else {
                panic!("one ordinary and one summary generation, no discovery round");
            };
            assert!(
                normal["input"]
                    .to_string()
                    .contains("<timezone>Asia/Tokyo</timezone>")
            );
            assert!(!normal["input"].to_string().contains("Europe/Amsterdam"));
            assert_eq!(compacted["tool_choice"], "none");
            let mut prefix = compacted.clone();
            let instruction = prefix["input"].as_array_mut().unwrap().pop().unwrap();
            assert!(
                instruction["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .starts_with("Summarize this conversation")
            );
            prefix["tool_choice"] = normal["tool_choice"].clone();
            assert_eq!(
                prefix, *normal,
                "{endpoint}: large={large}, foreign={foreign}"
            );
            assert!(!compacted["input"].to_string().contains("foreign-compact"));
            assert_eq!(normal["prompt_cache_key"], cache_key);
            assert!(
                normal["input"][0]["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|tool| tool["name"] == if large { "relay_catalog" } else { "lookup" })
            );
        }
        let mut followup_input = if foreign {
            // Compaction can replace the checkpoint but retain past user messages.
            json!([input[0], input[2]])
        } else {
            json!([])
        };
        followup_input.as_array_mut().unwrap().extend([
            body["output"][0].clone(),
            json!({"role":"user","content":"Continue the synthetic task"}),
        ]);
        let response = client
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .header("x-codex-session-id", session)
            .json(
                &json!({"model":"gpt-test","input":followup_input,"stream":false,
                "prompt_cache_key":cache_key}),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bodies = crate::poison::mutex(&siwc.state.generation_bodies);
        assert_eq!(bodies.len(), 3);
        let restored = bodies[2]["input"].to_string();
        assert!(restored.contains("Keep the synthetic task"));
        assert_eq!(restored.contains("Retained task history"), foreign);
        assert!(!restored.contains("encrypted_content"));
        assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
        task.abort();
    }
}

#[tokio::test]
async fn siwc_compaction_rejects_tool_output_instead_of_executing_or_wrapping_it() {
    for endpoint in ["responses", "responses/compact"] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        siwc.state.stream_generations.store(true, Ordering::SeqCst);
        *crate::poison::mutex(&siwc.state.generation_body) = json!({
            "id":"synthetic-summary-with-tool","status":"completed","model":"gpt-test",
            "output":[
                {"type":"message","role":"assistant","content":[{"type":"output_text","text":"Synthetic summary"}]},
                {"type":"function_call","id":"fc_synthetic","call_id":"call_synthetic",
                    "name":"relay_catalog","arguments":"{\"names\":[\"files.read\"]}","status":"completed"}
            ]
        });
        let (base, task) = recovery::gateway(runtime(&siwc, &native).await).await;
        let mut request = catalog::request(false);
        if endpoint == "responses" {
            request["input"]
                .as_array_mut()
                .unwrap()
                .push(json!({"type":"compaction_trigger"}));
        }
        let response = retry_admission::bounded_client()
            .post(format!("{base}/v1/{endpoint}"))
            .bearer_auth("local-secret")
            .json(&request)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY, "{endpoint}");
        assert!(
            response
                .json::<Value>()
                .await
                .unwrap()
                .get("output")
                .is_none()
        );
        assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 1);
        assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
        task.abort();
    }
}

#[tokio::test]
async fn foreign_compaction_skips_siwc_and_preserves_history_on_native_codex() {
    for endpoint in ["responses", "responses/compact"] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        let checkpoint = json!({
            "type":"compaction","id":"cmp_external","encrypted_content":"foreign-synthetic"
        });
        let output = if endpoint == "responses/compact" {
            // The mock serves Responses but has no legacy standalone compact
            // endpoint, so native Codex falls back to the Responses trigger.
            native
                .state
                .stream_generations
                .store(true, Ordering::SeqCst);
            json!([{"type":"compaction","encrypted_content":"native-synthetic"}])
        } else {
            json!([{"type":"message","role":"assistant","content":[
                {"type":"output_text","text":"Continued the synthetic task"}
            ]}])
        };
        *crate::poison::mutex(&native.state.generation_body) =
            json!({"id":"native-response","status":"completed","output":output});

        let runtime = runtime(&siwc, &native).await;
        let (base, task) = recovery::gateway(runtime).await;
        let input = json!([
            checkpoint,
            {"type":"function_call","call_id":"call_lookup","name":"lookup","arguments":"{}"},
            {"type":"function_call_output","call_id":"call_lookup","output":"Synthetic result"},
            {"role":"user","content":"Continue the synthetic task"}
        ]);
        let response = retry_admission::bounded_client()
            .post(format!("{base}/v1/{endpoint}"))
            .bearer_auth("local-secret")
            .header("x-codex-session-id", "native-compaction")
            .json(&json!({"model":"gpt-test","input":input,"stream":false,
                "previous_response_id":"resp_external_codex"}))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body: Value = response.json().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{endpoint}: {body}");
        assert_eq!(body["output"], output, "{endpoint}");
        assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 0);
        let bodies = crate::poison::mutex(&native.state.generation_bodies);
        assert_eq!(bodies.len(), 1, "{endpoint}");
        let sent_input = bodies[0]["input"].as_array().unwrap();
        let original_input = input.as_array().unwrap();
        assert!(
            bodies[0].get("previous_response_id").is_none(),
            "{endpoint}"
        );
        assert_eq!(
            sent_input.get(..original_input.len()),
            Some(original_input.as_slice()),
            "{endpoint}"
        );
        if endpoint == "responses/compact" {
            assert_eq!(body["object"], "response.compaction");
            assert_eq!(sent_input.last().unwrap()["type"], "compaction_trigger");
        } else {
            assert_eq!(sent_input.len(), original_input.len());
        }
        task.abort();
    }
}

#[tokio::test]
async fn siwc_compaction_rejects_foreign_state_and_never_falls_back_after_dispatch() {
    for endpoint in ["responses", "responses/compact"] {
        for foreign_checkpoint in [true, false] {
            let siwc = AccessServer::start(json!([]), false).await;
            let native = AccessServer::start(json!([]), false).await;
            *crate::poison::mutex(&siwc.state.generation_status) = StatusCode::NOT_FOUND;
            *crate::poison::mutex(&siwc.state.generation_body) =
                json!({"error":{"code":"route_not_found","message":"Synthetic rejection"}});
            let usage = Arc::new(Mutex::new(Vec::<crate::UsageEvent>::new()));
            let captured = usage.clone();
            let mut runtime = runtime(&siwc, &native).await;
            Arc::get_mut(&mut runtime).unwrap().usage =
                Arc::new(move |event| crate::poison::mutex(&captured).push(event));
            if foreign_checkpoint {
                assert!(runtime.update_key_scope(
                    "key-1",
                    crate::CandidateScope {
                        account_ids: Some(BTreeSet::from(["synthetic-account-0".into()])),
                        ..Default::default()
                    }
                ));
            }
            runtime.set_route_recovery_enabled(true);
            let (base, task) = recovery::gateway(runtime).await;
            let input = if foreign_checkpoint {
                json!([
                    {"role":"user","content":"Retained message from the old chat"},
                    {"type":"compaction","encrypted_content":"foreign-synthetic"},
                    {"role":"user","content":"Continue on the new connection"}
                ])
            } else {
                json!([{"type":"compaction_trigger"}])
            };
            let response = retry_admission::bounded_client()
                .post(format!("{base}/v1/{endpoint}"))
                .bearer_auth("local-secret")
                .json(&json!({"model":"gpt-test","input":input,"stream":false}))
                .send()
                .await
                .unwrap();
            let expected_status = if foreign_checkpoint {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::NOT_FOUND
            };
            assert_eq!(response.status(), expected_status, "{endpoint}");
            assert_eq!(
                siwc.state.generation_requests.load(Ordering::SeqCst),
                usize::from(!foreign_checkpoint),
                "{endpoint}"
            );
            assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
            if foreign_checkpoint {
                assert_eq!(response.headers()["x-should-retry"], "false");
                assert!(!response.headers().contains_key("retry-after"));
                let body: Value = response.json().await.unwrap();
                assert_eq!(body["error"]["code"], "adapter_compaction_unsupported");
                assert_eq!(body["error"]["param"], "input");
                assert!(
                    body["error"]["message"]
                        .as_str()
                        .unwrap()
                        .contains("provider and account that compacted this chat")
                );
                let usage = crate::poison::mutex(&usage);
                assert_eq!(usage.len(), 1, "{endpoint}");
                let event = &usage[0];
                assert_eq!(event.http_status, 400);
                assert_eq!(event.source_id, "relay");
                assert_eq!(event.attempt, 0);
                assert!(event.candidate_id.is_none());
                assert!(event.total_tokens.is_none());
                assert!(event.cooldown_scope.is_none());
                assert!(event.retry_at_ms.is_none());
                assert!(
                    !serde_json::to_string(event)
                        .unwrap()
                        .contains("foreign-synthetic")
                );
            }
            task.abort();
        }
    }
}

#[tokio::test]
async fn siwc_compact_empty_summary_preserves_usage_without_redispatch() {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    *crate::poison::mutex(&siwc.state.generation_body) = json!({
        "id":"synthetic-empty-summary","status":"completed","output":[],
        "usage":{"input_tokens":12,"output_tokens":3,"total_tokens":15}
    });
    let usage = Arc::new(Mutex::new(Vec::<crate::UsageEvent>::new()));
    let captured = usage.clone();
    let mut runtime = runtime(&siwc, &native).await;
    Arc::get_mut(&mut runtime).unwrap().usage =
        Arc::new(move |event| crate::poison::mutex(&captured).push(event));
    runtime.set_route_recovery_enabled(true);
    let (base, task) = recovery::gateway(runtime).await;

    let response = retry_admission::bounded_client()
        .post(format!("{base}/v1/responses/compact"))
        .bearer_auth("local-secret")
        .json(&json!({
            "model":"gpt-test","input":[{"role":"user","content":"Summarize"}],"stream":false
        }))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(
        body["error"]["code"],
        crate::error_codes::COMPACTION_RESPONSE_INVALID
    );
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 1);
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);

    let usage = crate::poison::mutex(&usage);
    assert_eq!(usage.len(), 1);
    assert!(!usage[0].success);
    assert_eq!(usage[0].total_tokens, Some(15));
    assert_eq!(
        usage[0].error_category.as_deref(),
        Some(crate::error_codes::COMPACTION_RESPONSE_INVALID)
    );
    task.abort();
}

#[tokio::test]
async fn siwc_quota_rejection_before_output_rotates_to_the_next_pool_account() {
    for client_stream in [false, true] {
        for rejection in ["http", "sse"] {
            let exhausted = AccessServer::start(json!([]), false).await;
            let next = AccessServer::start(json!([]), false).await;
            let error = json!({
                "code":"subscription_sharing_usage_limit_exceeded",
                "type":"invalid_request_error",
                "message":"Synthetic subscription sharing usage limit exceeded"
            });
            if rejection != "http" {
                exhausted
                    .state
                    .stream_generations
                    .store(true, Ordering::SeqCst);
                crate::poison::mutex(&exhausted.state.stream_prefixes).push_back(
                    format!(
                        "data: {}\n\n",
                        json!({"type":"response.failed","response":{
                            "id":"synthetic-quota-rejection","status":"failed","error":error
                        }})
                    )
                    .into_bytes(),
                );
            } else {
                *crate::poison::mutex(&exhausted.state.generation_status) =
                    StatusCode::TOO_MANY_REQUESTS;
                *crate::poison::mutex(&exhausted.state.generation_body) = json!({"error":error});
            }
            next.state.stream_generations.store(true, Ordering::SeqCst);
            *crate::poison::mutex(&next.state.generation_body) = json!({
                "id":"synthetic-next-account","status":"completed","output":[{
                    "type":"message","role":"assistant","content":[{
                        "type":"output_text","text":"Next SIWC pool account answered"
                    }]
                }]
            });
            let mut runtime = runtime(&exhausted, &next).await;
            runtime.set_route_recovery_enabled(true);
            let transitions = Arc::new(Mutex::new(Vec::new()));
            let captured = transitions.clone();
            Arc::get_mut(&mut runtime).unwrap().usage = Arc::new(move |event| {
                if !event.is_request_completion() {
                    crate::poison::mutex(&captured)
                        .push((event.attempt, event.routing.unwrap().attempt_transition));
                }
            });
            Arc::get_mut(&mut runtime)
                .unwrap()
                .preserve_oauth_request_ownership = true;
            let hints = Arc::new(Mutex::new(Vec::new()));
            let capture = hints.clone();
            runtime.set_siwc_quota_callback(move |candidate, member| {
                crate::poison::mutex(&capture).push((candidate.to_owned(), member.to_owned()));
            });
            Arc::get_mut(&mut runtime)
                .unwrap()
                .account_state
                .executors
                .get_mut("synthetic-account-1")
                .unwrap()
                .transport = OAuthClientKind::Siwc.transport();
            let (base, task) = recovery::gateway(runtime.clone()).await;
            let client = retry_admission::bounded_client();
            for _ in 0..2 {
                let response = client.post(format!("{base}/v1/responses"))
                    .bearer_auth("local-secret")
                    .json(&json!({"model":"gpt-test","input":"Synthetic input","stream":client_stream}))
                    .send().await.unwrap();
                let status = response.status();
                let text = response.text().await.unwrap();
                assert_eq!(
                    status,
                    StatusCode::OK,
                    "stream={client_stream}, refusal={rejection}: {text}"
                );
                assert!(text.contains("Next SIWC pool account answered"), "{text}");
            }
            assert_eq!(
                exhausted.state.generation_requests.load(Ordering::SeqCst),
                1
            );
            assert_eq!(next.state.generation_requests.load(Ordering::SeqCst), 2);
            assert_eq!(
                *crate::poison::mutex(&transitions),
                [
                    (1, None),
                    (2, Some(crate::AttemptTransition::RouteSwitch)),
                    (1, None)
                ]
            );
            assert_eq!(
                *crate::poison::mutex(&hints),
                [(
                    "synthetic-account-0".to_owned(),
                    "account:synthetic-account-0".to_owned()
                )]
            );
            let order = runtime.candidate_runtime_order_for_key("key-1");
            let waiting = order
                .iter()
                .find(|candidate| candidate.candidate_id == "synthetic-account-0")
                .unwrap();
            assert!(!waiting.available);
            assert!(waiting.quota_wait);
            let retry_at_ms = waiting.next_retry_at_ms.unwrap();
            let observed_at_ms = crate::unix_time_ms();
            runtime.set_account_scheduling_resources(crate::AccountSchedulingResources {
                quota_references: std::collections::BTreeMap::from([(
                    "synthetic-account-0".into(),
                    crate::CandidateQuotaReference {
                        block_when_exhausted: false,
                        source_account_id: "synthetic-linked-codex".into(),
                        remaining_basis_points: 8_400,
                        observed_at_ms,
                        valid_until_ms: Some(retry_at_ms + 60_000),
                        expected_reset_at_ms: None,
                    },
                )]),
                ..Default::default()
            });
            let scheduler = runtime.lock_scheduler();
            let candidate_at = |now| {
                scheduler
                    .runtime_order(now)
                    .into_iter()
                    .find(|candidate| candidate.candidate_id == "synthetic-account-0")
                    .unwrap()
            };
            assert!(candidate_at(retry_at_ms - 1).quota_wait);
            let recovered = candidate_at(retry_at_ms);
            assert!(recovered.available);
            assert!(!recovered.quota_wait);
            assert_eq!(
                scheduler.candidate("synthetic-account-0").unwrap().health,
                CandidateHealth::Healthy
            );
            drop(scheduler);
            let reset = observed_at_ms + 3 * 60 * 60_000;
            runtime.set_account_scheduling_resources(crate::AccountSchedulingResources {
                quota_references: std::collections::BTreeMap::from([(
                    "synthetic-account-0".into(),
                    crate::CandidateQuotaReference {
                        block_when_exhausted: true,
                        source_account_id: "synthetic-linked-excel".into(),
                        remaining_basis_points: 0,
                        observed_at_ms,
                        valid_until_ms: Some(observed_at_ms + 60_000),
                        expected_reset_at_ms: Some(reset),
                    },
                )]),
                ..Default::default()
            });
            let shared = runtime
                .candidate_runtime_order_for_key("key-1")
                .into_iter()
                .find(|candidate| candidate.candidate_id == "synthetic-account-0")
                .unwrap();
            assert!(shared.linked_quota_wait && shared.quota_wait);
            assert_eq!(shared.recovery_at_ms, Some(reset));
            task.abort();
        }
    }
}

#[tokio::test]
async fn siwc_quota_after_output_does_not_replay_on_another_account() {
    for stream in [false, true] {
        let siwc = AccessServer::start(json!([]), false).await;
        let next = AccessServer::start(json!([]), false).await;
        siwc.state.stream_generations.store(true, Ordering::SeqCst);
        let events = [
            json!({"type":"response.output_text.delta","output_index":0,
                "content_index":0,"delta":"Synthetic partial answer"}),
            json!({"type":"response.failed","response":{"status":"failed","error":{
                "code":"subscription_sharing_usage_limit_exceeded",
                "message":"Synthetic quota rejection after output"
            }}}),
        ];
        crate::poison::mutex(&siwc.state.stream_prefixes).push_back(
            events
                .iter()
                .map(|event| format!("data: {event}\n\n"))
                .collect::<String>()
                .into_bytes(),
        );
        let runtime = runtime(&siwc, &next).await;
        let (base, task) = recovery::gateway(runtime).await;
        let response = retry_admission::bounded_client()
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(&json!({"model":"gpt-test","input":"Synthetic input","stream":stream}))
            .send()
            .await
            .unwrap();
        let text = response.text().await.unwrap();
        assert!(
            text.contains("quota") || text.contains("usage_limit_exceeded"),
            "{text}"
        );
        assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 1);
        assert_eq!(next.state.generation_requests.load(Ordering::SeqCst), 0);
        task.abort();
    }
}

#[tokio::test]
async fn siwc_handshake_rejection_never_replays_repairs_or_changes_billing() {
    for (status, code) in [
        (StatusCode::BAD_REQUEST, "invalid_access_program"),
        (StatusCode::BAD_REQUEST, "unsupported_access_program"),
        (StatusCode::FORBIDDEN, "access_program_not_enabled"),
        (StatusCode::FORBIDDEN, "invalid_workspace_selected"),
        (
            StatusCode::UNAUTHORIZED,
            "subscription_sharing_invalid_user",
        ),
        (
            StatusCode::FORBIDDEN,
            "subscription_sharing_user_not_eligible",
        ),
        (
            StatusCode::TOO_MANY_REQUESTS,
            "synthetic_unknown_rate_limit",
        ),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "subscription_sharing_usage_unavailable",
        ),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "subscription_sharing_user_unavailable",
        ),
        (
            StatusCode::FORBIDDEN,
            "subscription_sharing_route_not_supported",
        ),
        (StatusCode::FORBIDDEN, "chatpass_v2_scope_not_authorized"),
        (
            StatusCode::FORBIDDEN,
            "chatpass_v2_invalid_authorization_context",
        ),
        (
            StatusCode::BAD_REQUEST,
            "subscription_sharing_unsupported_capability",
        ),
        (StatusCode::BAD_REQUEST, "invalid_encrypted_content"),
    ] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        *crate::poison::mutex(&siwc.state.websocket_upgrade_reply) = Some(AccessReply {
            status,
            body: json!({"error":{"code":code,"message":"Synthetic rejection"}}),
        });
        let runtime = runtime(&siwc, &native).await;
        runtime.set_route_recovery_enabled(true);
        let (base, task) = recovery::gateway(runtime.clone()).await;
        let response = retry_admission::bounded_client()
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(&json!({"model":"gpt-test","input":"Synthetic input","stream":false}))
            .send()
            .await
            .unwrap_or_else(|error| panic!("{code}: {error}"));
        assert_eq!(response.status(), status);
        assert_eq!(
            response.json::<Value>().await.unwrap()["error"]["code"],
            code
        );
        assert_eq!(
            siwc.state.generation_requests.load(Ordering::SeqCst),
            0,
            "{code}"
        );
        assert_eq!(
            siwc.state.websocket_requests.load(Ordering::SeqCst),
            1,
            "{code}"
        );
        assert_eq!(
            siwc.state.http_generation_requests.load(Ordering::SeqCst),
            0,
            "{code}"
        );
        assert_eq!(
            native.state.generation_requests.load(Ordering::SeqCst),
            0,
            "{code}"
        );
        assert_eq!(
            runtime
                .lock_scheduler()
                .candidate("synthetic-account-0")
                .unwrap()
                .health,
            CandidateHealth::Healthy
        );
        task.abort();
    }
}

#[tokio::test]
async fn siwc_eligibility_refusal_does_not_block_a_later_client_request() {
    let siwc = AccessServer::start(json!([]), false).await;
    siwc.state
        .websocket_generations
        .store(true, Ordering::SeqCst);
    *crate::poison::mutex(&siwc.state.generation_status) = StatusCode::FORBIDDEN;
    *crate::poison::mutex(&siwc.state.generation_body) = json!({"error":{
        "code":"subscription_sharing_user_not_eligible","message":"Synthetic eligibility refusal"
    }});
    let mut runtime = retry_admission::pool_runtime(&siwc, 1, false).await;
    let account = runtime
        .account_state
        .executors
        .get_mut("synthetic-account-0")
        .unwrap();
    account.transport = OAuthClientKind::Siwc.transport();
    let runtime = Arc::new(runtime);
    runtime.set_route_recovery_enabled(true);
    let (base, task) = recovery::gateway(runtime).await;
    let client = retry_admission::bounded_client();
    for expected in [StatusCode::FORBIDDEN, StatusCode::OK] {
        let response = client
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(&json!({"model":"gpt-test","input":"Synthetic input","stream":false}))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, expected, "{body}");
        *crate::poison::mutex(&siwc.state.generation_status) = StatusCode::OK;
        *crate::poison::mutex(&siwc.state.generation_body) = json!({
            "id":"resp_synthetic_eligible","status":"completed","output":[{
                "type":"message","role":"assistant","content":[{
                    "type":"output_text","text":"Synthetic recovery"
                }]
            }]
        });
    }
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 2);
    task.abort();
}

#[tokio::test]
async fn siwc_unsupported_temperature_selects_a_compatible_route_without_losing_the_value() {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    let runtime = runtime(&siwc, &native).await;
    let (base, task) = recovery::gateway(runtime).await;
    let client = retry_admission::bounded_client();
    let response = client
        .post(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .json(&json!({"model":"gpt-test","input":"Synthetic input","temperature":0.3}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 0);
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 1);
    assert_eq!(
        crate::poison::mutex(&native.state.generation_bodies)[0]["temperature"],
        0.3
    );
    task.abort();
}

#[tokio::test]
async fn native_account_subscription_reset_is_not_shortened() {
    let server = AccessServer::start(json!([]), false).await;
    let reset_at = crate::unix_time_ms() / 1_000 + 6 * 24 * 60 * 60;
    *crate::poison::mutex(&server.state.generation_status) = StatusCode::TOO_MANY_REQUESTS;
    *crate::poison::mutex(&server.state.generation_body) = json!({"error":{
        "type":"usage_limit_reached","plan_type":"plus","resets_at":reset_at
    }});
    let runtime = Arc::new(retry_admission::pool_runtime(&server, 0, true).await);
    let (base, task) = recovery::gateway(runtime.clone()).await;
    let response = retry_admission::bounded_client()
        .post(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .json(&json!({"model":"gpt-test","input":"Synthetic input","stream":false}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let snapshot = runtime.candidate_runtime_order();
    let deadline = snapshot[0].next_retry_at_ms.unwrap();
    assert!(deadline >= reset_at * 1_000);
    assert!(deadline < (reset_at + 1) * 1_000);
    assert_eq!(server.state.generation_requests.load(Ordering::SeqCst), 1);
    task.abort();
}

#[tokio::test]
async fn siwc_admission_detail_survives_without_billing_fallback() {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    let runtime = runtime(&siwc, &native).await;
    let (base, task) = recovery::gateway(runtime).await;
    let client = retry_admission::bounded_client();
    *crate::poison::mutex(&siwc.state.websocket_upgrade_reply) = Some(AccessReply {
        status: StatusCode::FORBIDDEN,
        body: json!({"detail":"Synthetic region restriction"}),
    });
    let response = client
        .post(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .json(&json!({"model":"gpt-test","input":"Synthetic input"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({"detail":"Synthetic region restriction"})
    );
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 0);
    assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);
    assert_eq!(
        siwc.state.http_generation_requests.load(Ordering::SeqCst),
        0
    );
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
    task.abort();
}
