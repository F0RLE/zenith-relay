use super::*;

#[tokio::test]
async fn siwc_quota_after_completed_discovery_never_replays_the_logical_request() {
    for stream in [false, true] {
        let owner = AccessServer::start(json!([]), false).await;
        let backup = AccessServer::start(json!([]), false).await;
        owner.state.stream_generations.store(true, Ordering::SeqCst);
        crate::poison::mutex(&owner.state.generation_replies).extend([
            (StatusCode::OK, lookup("resp_charged")),
            (
                StatusCode::TOO_MANY_REQUESTS,
                json!({"error":{"code":"subscription_sharing_usage_limit_exceeded",
                    "type":"invalid_request_error","message":"Synthetic quota refusal"}}),
            ),
        ]);
        let mut runtime = runtime(&owner, &backup).await;
        let usage = Arc::new(Mutex::new(Vec::<crate::UsageEvent>::new()));
        let capture = usage.clone();
        let settings = Arc::get_mut(&mut runtime).unwrap();
        settings
            .account_state
            .executors
            .get_mut("synthetic-account-1")
            .unwrap()
            .transport = OAuthClientKind::Siwc.transport();
        settings.diagnostics_enabled = || true;
        settings.usage = Arc::new(move |event| crate::poison::mutex(&capture).push(event));
        let (base, task) = recovery::gateway(runtime).await;
        let response = retry_admission::bounded_client()
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .header("x-codex-session-id", "synthetic-quota-after-lookup")
            .json(&request(stream))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        if !stream {
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{text}");
        }
        assert!(!text.contains("relay_catalog") && !text.contains("response.completed"));
        assert_eq!(owner.state.generation_requests.load(Ordering::SeqCst), 2);
        assert_eq!(backup.state.generation_requests.load(Ordering::SeqCst), 0);
        let frames = crate::poison::mutex(&owner.state.websocket_bodies);
        assert_eq!(frames[1]["previous_response_id"], "resp_charged");
        let events = crate::poison::mutex(&usage);
        let attempts: Vec<_> = events
            .iter()
            .filter(|e| !e.is_request_completion())
            .collect();
        assert_eq!(attempts.len(), 2);
        let [first, last] = [attempts[0], attempts[1]];
        assert_eq!(first.input_tokens, Some(100));
        assert_eq!(
            first.routing.as_ref().unwrap().attempt_outcome,
            Some(crate::AttemptOutcome::ToolDiscovery)
        );
        assert_eq!(last.http_status, 429, "{text}");
        assert_eq!(
            last.error_category.as_deref(),
            Some("upstream_quota_exhausted")
        );
        assert_eq!(
            last.routing.as_ref().unwrap().attempt_outcome,
            Some(crate::AttemptOutcome::ReturnedFailure)
        );
        task.abort();
    }
}

#[tokio::test]
async fn siwc_streaming_catalog_reports_the_http_transport_after_a_rejected_reconnect() {
    use crate::usage::{TransportFallbackReason, TransportResponseFormat};

    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    let mut prime = lookup("resp_load_edit");
    prime["output"][0]["arguments"] = json!("{\"names\":[\"edit\"]}");
    crate::poison::mutex(&siwc.state.generation_replies)
        .extend([(StatusCode::OK, prime), (StatusCode::OK, answer())]);

    let mut runtime = runtime(&siwc, &native).await;
    let usage = Arc::new(Mutex::new(Vec::<crate::UsageEvent>::new()));
    let captured = usage.clone();
    let settings = Arc::get_mut(&mut runtime).unwrap();
    settings.diagnostics_enabled = || true;
    settings.usage = Arc::new(move |event| crate::poison::mutex(&captured).push(event));
    let (base, task) = recovery::gateway(runtime).await;
    let client = retry_admission::bounded_client();
    let session = "synthetic-switch-after-lookup";
    let mut body = request(true);
    let first = client
        .post(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .header("x-codex-session-id", session)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    let first = terminal(&first.text().await.unwrap(), true);
    assert_eq!(first["output"], answer()["output"]);
    let input = body["input"].as_array_mut().unwrap();
    input.extend_from_slice(first["output"].as_array().unwrap());
    input.push(json!({"role":"user","content":"Use both synthetic tools"}));
    crate::poison::mutex(&usage).clear();

    let gate = Arc::new(Semaphore::new(0));
    crate::poison::mutex(&siwc.state.stream_gates).push_back(gate.clone());
    *crate::poison::mutex(&siwc.state.websocket_close_after) =
        Some("resp_lookup_before_reconnect".into());
    let mut search = lookup("resp_lookup_before_reconnect");
    search["output"][0]["arguments"] = json!("{\"names\":[\"files.read\"]}");
    search["output"]
        .as_array_mut()
        .unwrap()
        .insert(0, answer()["output"][0].clone());
    crate::poison::mutex(&siwc.state.generation_replies)
        .extend([(StatusCode::OK, search), (StatusCode::OK, calls())]);

    let mut response = client
        .post(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .header("x-codex-session-id", session)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);
    *crate::poison::mutex(&siwc.state.websocket_upgrade_reply) = Some(AccessReply {
        status: StatusCode::METHOD_NOT_ALLOWED,
        body: json!({"error":{"message":"Synthetic unsupported upgrade"}}),
    });
    gate.add_permits(1);

    let mut text = String::new();
    while let Some(chunk) = response.chunk().await.unwrap() {
        text.push_str(std::str::from_utf8(&chunk).unwrap());
    }
    let terminal = terminal(&text, true);
    assert_eq!(
        terminal["output"].as_array().unwrap()[1..],
        calls()["output"].as_array().unwrap()[..]
    );
    assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 2);
    assert_eq!(
        siwc.state.http_generation_requests.load(Ordering::SeqCst),
        1
    );
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 4);
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
    let bodies = crate::poison::mutex(&siwc.state.generation_bodies);
    let fallback = &bodies[3];
    assert!(fallback.get("previous_response_id").is_none());
    assert_eq!(fallback["stream"], true);
    assert_eq!(fallback["store"], false);
    let input = fallback["input"].as_array().unwrap();
    assert!(
        input
            .iter()
            .any(|item| item["type"] == "function_call_output"
                && item["call_id"] == "call_resp_lookup_before_reconnect")
    );
    assert!(
        input
            .iter()
            .all(|item| item["call_id"] != "call_resp_load_edit")
    );
    assert_eq!(input.last().unwrap()["tools"], json!([body["tools"][33]]));
    let events = crate::poison::mutex(&usage);
    let attempts: Vec<_> = events
        .iter()
        .filter(|event| !event.is_request_completion())
        .collect();
    let [lookup, final_answer] = attempts.as_slice() else {
        panic!("each real generation should be observed once");
    };
    let transport =
        |event: &crate::UsageEvent| event.routing.as_ref().unwrap().transport.clone().unwrap();
    assert_eq!(transport(lookup).upstream, crate::UsageTransport::Websocket);
    let http = transport(final_answer);
    assert!(final_answer.success);
    assert_eq!(http.upstream, crate::UsageTransport::Http);
    assert_eq!(
        http.fallback_reason,
        Some(TransportFallbackReason::WebsocketUnavailable)
    );
    assert_eq!(http.response_format, Some(TransportResponseFormat::Sse));
    assert_eq!(http.upstream_http_status, Some(200));
    assert!(http.http_version.is_some() && http.response_headers_ms.is_some());
    assert!(http.handshake_ms.is_some() && http.websocket_send_to_terminal_ms.is_none());
    assert_eq!(
        http.request_payload.unwrap().json_bytes,
        serde_json::to_vec(fallback).unwrap().len() as u64
    );
    task.abort();
}

#[tokio::test]
async fn siwc_web_search_rejection_on_a_fresh_socket_is_returned_once() {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    *crate::poison::mutex(&siwc.state.generation_body) = super::super::json::completed_response();
    let mut runtime = runtime(&siwc, &native).await;
    runtime.mark_socket_runtime_start(crate::usage::SocketRuntimeStart::RuntimeReplacement, 3);
    let events = Arc::new(Mutex::new(Vec::<crate::UsageEvent>::new()));
    let captured = events.clone();
    let settings = Arc::get_mut(&mut runtime).unwrap();
    settings.diagnostics_enabled = || true;
    settings.usage = Arc::new(move |event| crate::poison::mutex(&captured).push(event));
    let (base, task) = recovery::gateway(runtime).await;
    let client = retry_admission::bounded_client();
    let mut payload = request(false);
    for status in [StatusCode::OK, StatusCode::BAD_REQUEST] {
        if status == StatusCode::BAD_REQUEST {
            payload["tools"].as_array_mut().unwrap().push(json!({
                "type":"web_search","filters":{"allowed_domains":["synthetic.invalid"]}
            }));
            *crate::poison::mutex(&siwc.state.generation_status) = status;
            *crate::poison::mutex(&siwc.state.generation_body) = json!({
                "error":{"type":"invalid_request_error","code":"unsupported_parameter","message":"Synthetic search rejection"}
            });
        }
        let response = client
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .header("x-codex-session-id", "synthetic-search-session")
            .json(&payload)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        let body = response.json::<Value>().await.unwrap();
        if status == StatusCode::BAD_REQUEST {
            assert_eq!(body["error"]["code"], "unsupported_request");
            assert_eq!(body["error"]["zenith_relay"]["origin"], "account");
        }
    }
    let frames = crate::poison::mutex(&siwc.state.websocket_bodies);
    let events = crate::poison::mutex(&events);
    let attempts: Vec<_> = events
        .iter()
        .filter(|event| !event.is_request_completion())
        .collect();
    assert_eq!((frames.len(), attempts.len()), (2, 2));
    assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 2);
    for (i, (frame, event)) in frames.iter().zip(attempts).enumerate() {
        let declared = i == 1;
        let wire = event.routing.as_ref().unwrap().transport.as_ref().unwrap();
        assert_eq!(wire.connection_reused, Some(false));
        let observed = wire.request_payload.as_ref().unwrap().socket_runtime;
        if declared {
            assert!(observed.is_none());
        } else {
            let observation = observed.unwrap();
            assert_eq!(observation.generation, 3);
            assert_eq!(
                observation.start,
                crate::usage::SocketRuntimeStart::RuntimeReplacement
            );
        }
        assert_eq!(
            wire.connection_reset_reason,
            Some(if declared {
                crate::usage::ConnectionResetReason::WebSearchActivated
            } else {
                crate::usage::ConnectionResetReason::NewSession
            })
        );
        assert_eq!(event.success, !declared);
        if declared {
            assert_eq!(
                event.upstream_error.as_ref().unwrap().code.as_deref(),
                Some("unsupported_parameter")
            );
        }
        assert!(event.tool_use.basis_points_catalog.is_some());
        let tools = frame["tools"].as_array().unwrap();
        assert_eq!(tools.iter().any(|t| t["type"] == "web_search"), declared);
        assert_eq!(event.tool_use.client_web_search_declared, Some(declared));
        let payload = wire.request_payload.as_ref().unwrap();
        assert_eq!(payload.web_search_declared, Some(declared));
        let diagnostic = serde_json::to_string(&event.tool_use).unwrap();
        assert!(!diagnostic.contains("synthetic.invalid"));
    }
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
    task.abort();
}

#[tokio::test]
async fn siwc_historical_catalog_collision_keeps_native_forwarding() {
    for stream in [false, true] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        siwc.state.stream_generations.store(true, Ordering::SeqCst);
        *crate::poison::mutex(&siwc.state.generation_body) = answer();
        let (base, task) = recovery::gateway(runtime(&siwc, &native).await).await;
        let mut payload = request(stream);
        let historical = json!({"type":"additional_tools","role":"developer","tools":[{
            "type":"function","name":"relay_catalog","description":"Synthetic client-owned function",
            "parameters":{"type":"object","properties":{"path":{"type":"string"}}}
        }]});
        payload["input"]
            .as_array_mut()
            .unwrap()
            .insert(0, historical.clone());
        let reply = retry_admission::bounded_client()
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(&payload)
            .send()
            .await
            .unwrap();
        let status = reply.status();
        let text = reply.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{text}");
        assert_eq!(
            terminal(&text, stream)["output"][0]["content"][0]["text"],
            "Synthetic ready"
        );
        let bodies = crate::poison::mutex(&siwc.state.generation_bodies);
        assert_eq!(bodies.len(), 1);
        let sent = &bodies[0];
        assert_eq!(sent["input"][0], historical);
        assert!(!sent.to_string().contains("Relay local tool catalog."));
        assert_eq!(sent["reasoning"], payload["reasoning"]);
        assert_eq!(
            sent["prompt_cache_options"],
            payload["prompt_cache_options"]
        );
        assert_eq!(
            crate::tool_policy::catalog_stats_with_sizes(sent, false).count,
            35
        );
        assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 1);
        assert_eq!(siwc.state.attachment_requests.load(Ordering::SeqCst), 0);
        assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
        task.abort();
    }
}

#[tokio::test]
async fn siwc_native_catalog_cancellation_does_not_start_another_generation() {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    let gate = Arc::new(Semaphore::new(0));
    crate::poison::mutex(&siwc.state.stream_gates).push_back(gate.clone());
    let mut reply = lookup("resp_cancel_lookup");
    reply["output"]
        .as_array_mut()
        .unwrap()
        .insert(0, answer()["output"][0].clone());
    *crate::poison::mutex(&siwc.state.generation_body) = reply;
    let finished = Arc::new(Notify::new());
    let notified = finished.clone();
    let mut runtime = runtime(&siwc, &native).await;
    Arc::get_mut(&mut runtime).unwrap().usage = Arc::new(move |_| notified.notify_one());
    let (base, task) = recovery::gateway(runtime).await;
    let client = reqwest::Client::builder()
        .pool_max_idle_per_host(0)
        .build()
        .unwrap();
    let mut response = client
        .post(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .json(&request(true))
        .send()
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut text = String::new();
        while !text.contains("Synthetic ready") {
            let chunk = response
                .chunk()
                .await
                .unwrap()
                .expect("text before terminal");
            text.push_str(std::str::from_utf8(&chunk).unwrap());
        }
    })
    .await
    .unwrap();
    drop(response);
    drop(client);
    tokio::time::timeout(Duration::from_secs(3), finished.notified())
        .await
        .unwrap();
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 1);
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
    gate.add_permits(1);
    task.abort();
}

#[tokio::test]
async fn siwc_native_catalog_continuation_rejects_replaced_authorization() {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    let runtime = runtime(&siwc, &native).await;
    let prepared = runtime
        .prepare_authorization("synthetic-account-0", runtime_now_ms())
        .await
        .unwrap();
    let key = runtime.authenticate_secret("local-secret").unwrap();
    let route = runtime
        .configured_executor_routes(&key, "gpt-test", &[WireApi::Responses], false)
        .into_iter()
        .find(|route| route.candidate_id == "synthetic-account-0")
        .unwrap();
    runtime.account_state.executors["synthetic-account-0"]
        .token_authority
        .register(
            "synthetic-account-0",
            TokenSet::access_only("synthetic-replaced-access", None, 1).unwrap(),
            AccountAuthState::Active,
        )
        .await
        .unwrap();
    let budget = SharedRequestBudget::for_incoming_request(3);
    let result = runtime
        .send_account_request_with_owner(
            &route.candidate_id,
            reqwest::Client::new()
                .post(siwc.responses_url.clone())
                .json(&json!({"model":"gpt-test"})),
            AuthorizationDispatch {
                client_version: None,
                identity_policy: AuthorizationIdentityPolicy::PreserveUpstream,
                turn_scope: None,
                budget: Some(&budget),
                lease: None,
                usage_event: None,
            },
            &prepared.incarnation(),
        )
        .await;
    assert!(matches!(result, Err(AuthorizedRequestError::NotReplayable)));
    assert_eq!(budget.dispatches(), 0);
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 0);
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
}
