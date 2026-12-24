use super::*;

#[tokio::test]
async fn siwc_reports_parked_turn_at_replacement_without_moving_the_socket() {
    use crate::usage::{RequestPayloadMode, SocketRuntimeStart};

    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    let mut current = runtime(&siwc, &native).await;
    let mut next = runtime(&siwc, &native).await;
    Arc::get_mut(&mut next).unwrap().continuation_state = current.continuation_state.clone();
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    for graph in [&mut current, &mut next] {
        let settings = Arc::get_mut(graph).unwrap();
        settings.diagnostics_enabled = || true;
        let events = events.clone();
        settings.usage = Arc::new(move |event| events.send(event).unwrap());
        super::compaction_recovery::siwc_only(graph);
    }
    current.mark_socket_runtime_start(SocketRuntimeStart::FirstListener, 1);
    let (mut base, mut task) = recovery::gateway(current.clone()).await;
    let client = retry_admission::bounded_client();
    let mut input = Vec::new();
    for turn in 0..3 {
        if turn == 2 {
            current.retire_into_replacement(&next);
            task.abort();
            next.mark_socket_runtime_start(SocketRuntimeStart::RuntimeReplacement, 2);
            (base, task) = recovery::gateway(next.clone()).await;
        }
        let mut reply = super::json::completed_response();
        reply["id"] = json!(format!("resp_synthetic_{turn}"));
        *crate::poison::mutex(&siwc.state.generation_body) = reply;
        input.push(json!({"role":"user","content":format!("Synthetic turn {turn}")}));
        let answer: Value = client
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .header("x-codex-session-id", "synthetic-stable-session")
            .json(&json!({"model":"gpt-test","input":input,"tools":[{"type":"web_search"}]}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        input.push(answer["output"][0].clone());
        let event = tokio::time::timeout(Duration::from_secs(3), received.recv())
            .await
            .unwrap()
            .unwrap();
        let transport = event.routing.unwrap().transport.unwrap();
        let payload = transport.request_payload.unwrap();
        let frame = &crate::poison::mutex(&siwc.state.websocket_bodies)[turn];
        if turn == 1 {
            assert_eq!(payload.mode, RequestPayloadMode::Continuation);
            assert_eq!(
                payload.socket_repeated_tools_bytes,
                Some(crate::json_size::serialized_bytes(&frame["tools"]))
            );
            assert!(payload.socket_runtime.is_none());
        } else {
            assert!(frame.get("previous_response_id").is_none());
            assert_eq!(payload.mode, RequestPayloadMode::Full);
            assert_eq!(payload.socket_repeated_tools_bytes, None);
            let observed = payload.socket_runtime.unwrap();
            assert_eq!(observed.prior_session_generation, (turn == 2).then_some(1));
            assert_eq!(observed.prior_turn_parked, (turn == 2).then_some(true));
        }
    }
    assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 2);
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 3);
    task.abort();
}

#[tokio::test]
async fn siwc_cold_upgrade_is_inside_attempt_without_waiting_for_bps_peers() {
    const UPGRADE: Duration = Duration::from_millis(80);
    let siwc = AccessServer::start(json!([]), false).await;
    let bps = AccessServer::start(json!([{"id":"gpt-other"}]), true).await;
    *crate::poison::mutex(&siwc.state.websocket_upgrade_delay) = UPGRADE;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    let mut completed = super::json::completed_response();
    *crate::poison::mutex(&siwc.state.generation_body) = completed.clone();
    let events = Arc::new(Mutex::new(Vec::<crate::UsageEvent>::new()));
    let captured = events.clone();
    let mut runtime = runtime(&siwc, &bps).await;
    let settings = Arc::get_mut(&mut runtime).unwrap();
    let bps_account = settings
        .account_state
        .executors
        .get_mut("synthetic-account-1")
        .unwrap();
    bps_account.transport = OAuthClientKind::ExcelBps.transport();
    bps_account.basis_points_url = bps.responses_url.clone();
    settings.diagnostics_enabled = || true;
    settings.usage = Arc::new(move |event| crate::poison::mutex(&captured).push(event));
    let (base, task) = recovery::gateway(runtime.clone()).await;
    let client = retry_admission::bounded_client();
    let request = |input: Value| {
        client
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .header("x-codex-session-id", "synthetic-timing-session")
            .json(&json!({"model":"gpt-test","input":input,"stream":false}))
            .send()
    };
    let initial = json!({"role":"user","content":"Synthetic initial input"});
    // BPS remains blocked until SIWC has completed its first generation.
    let first: Value = request(json!([initial]))
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first["id"], completed["id"]);
    assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);
    assert_eq!(bps.state.access_requests.load(Ordering::SeqCst), 1);
    bps.state.first_release.add_permits(1);
    let discovery = tokio::time::timeout(
        Duration::from_secs(2),
        runtime.account_state.access_prefetch.lock(),
    )
    .await
    .unwrap();
    drop(discovery);
    completed["id"] = json!("resp_synthetic_warm");
    *crate::poison::mutex(&siwc.state.generation_body) = completed.clone();
    let warm: Value = request(json!([initial, first["output"][0],
        {"role":"user","content":"Synthetic next input"}]))
    .await
    .unwrap()
    .error_for_status()
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(warm["id"], completed["id"]);
    assert_eq!(bps.state.access_requests.load(Ordering::SeqCst), 1);
    assert_eq!(bps.state.generation_requests.load(Ordering::SeqCst), 0);
    assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);
    let events = crate::poison::mutex(&events);
    assert_eq!(events.len(), 2);
    for (index, event) in events.iter().enumerate() {
        let routing = event.routing.as_ref().unwrap();
        let transport = routing.transport.as_ref().unwrap();
        let timing = routing.request_timing.as_ref().unwrap();
        let phases = timing.phases.as_ref().unwrap();
        let access = phases.bps_access_refresh_ms.unwrap();
        let attempt_ttft = event.ttft_ms.unwrap();
        assert_eq!(
            phases.pre_attempt_ms + event.latency_ms + phases.post_attempt_ms.unwrap(),
            timing.duration_ms,
        );
        assert_eq!(timing.ttft_ms, Some(phases.pre_attempt_ms + attempt_ttft));
        let measured = phases.body_read_and_parse_ms.unwrap()
            + access
            + phases.cache_context_ms.unwrap()
            + phases.candidate_selection_ms.unwrap()
            + transport.request_preparation_ms.unwrap();
        assert!(measured <= phases.pre_attempt_ms);
        assert!(
            phases.route_compatibility_ms.unwrap() + phases.route_reservation_ms.unwrap()
                <= phases.candidate_selection_ms.unwrap()
        );
        let reservation = phases.route_reservation.as_ref().unwrap();
        let admission = reservation.admission_ms.unwrap();
        assert!(admission <= phases.route_reservation_ms.unwrap());
        assert!(reservation.queue_lock_wait_ms.unwrap() <= admission);
        assert!(reservation.reserve_ms.unwrap() <= admission);
        assert!(reservation.publish_activity_ms.unwrap() <= admission);
        assert!(transport.websocket_send_to_terminal_ms.unwrap() <= event.latency_ms);
        assert!(transport.pending_socket_timer.is_none());
        let payload = transport.request_payload.as_ref().unwrap();
        assert!(payload.socket_parse_ms.is_some() && payload.socket_plan_ms.is_some());
        assert_eq!(payload.socket_age_ms.is_some(), index != 0);
        assert_eq!(payload.socket_prior_idle_ms.is_some(), index != 0);
        let setup = payload.socket_dispatch_preparation_ms.unwrap();
        assert!(payload.authorization_ms.unwrap() + setup <= event.latency_ms);
        assert!(setup >= transport.handshake_ms.unwrap_or_default());
        assert!(payload.http_dispatch_preparation_ms.is_none());
        assert!(payload.socket_settings_changes.is_empty());
        assert_eq!(
            transport.request_preparation.as_ref().unwrap().siwc_summary,
            Some(false)
        );
        assert_eq!(transport.connection_reused, Some(index == 1));
        if index == 0 {
            let upgrade = transport.handshake_ms.unwrap();
            assert!(upgrade >= UPGRADE.as_millis() as u64);
            assert!(upgrade <= attempt_ttft);
        } else {
            assert_eq!(transport.handshake_ms, None);
        }
    }
    task.abort();
}

#[tokio::test]
async fn known_siwc_model_does_not_wait_for_unrelated_bps_access() {
    let siwc = AccessServer::start(json!([]), false).await;
    let bps = AccessServer::start(json!([{"id":"gpt-other"}]), true).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    *crate::poison::mutex(&siwc.state.generation_body) = super::json::completed_response();
    let mut runtime = runtime(&siwc, &bps).await;
    let account = Arc::get_mut(&mut runtime)
        .unwrap()
        .account_state
        .executors
        .get_mut("synthetic-account-1")
        .unwrap();
    account.transport = OAuthClientKind::ExcelBps.transport();
    account.basis_points_url = bps.responses_url.clone();
    assert!(runtime.update_account_models("synthetic-account-1", &["gpt-other".to_owned()]));
    let (base, task) = recovery::gateway(runtime).await;
    let client = retry_admission::bounded_client();
    let response = tokio::time::timeout(
        Duration::from_secs(3),
        client
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(&json!({"model":"gpt-test","input":"Synthetic prompt","stream":false}))
            .send(),
    )
    .await
    .expect("Unrelated access endpoint is blocked")
    .unwrap()
    .error_for_status()
    .unwrap();
    let result: Value = response.json().await.unwrap();
    assert_eq!(result["status"], "completed");
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 1);
    assert_eq!(bps.state.access_requests.load(Ordering::SeqCst), 0);
    task.abort();
}

#[tokio::test]
async fn siwc_generation_uses_websocket_even_when_client_websockets_are_disabled() {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    *crate::poison::mutex(&siwc.state.generation_body) = json!({
        "id":"resp_socket_only","status":"completed","output":[{
            "type":"message","role":"assistant","content":[{
                "type":"output_text","text":"Synthetic socket answer"
            }]
        }]
    });
    let runtime = runtime(&siwc, &native).await;
    runtime.set_codex_websockets_enabled(false);
    let (base, task) = recovery::gateway(runtime).await;
    let input = json!([{"role":"user","content":[
        {"type":"input_text","text":"Synthetic image question"},
        {"type":"input_image","image_url":"https://example.invalid/synthetic.png"}
    ]}]);
    let response = retry_admission::bounded_client()
        .post(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .json(&json!({"model":"gpt-test","input":input,"stream":false}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Synthetic socket answer"), "{body}");
    assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 1);
    assert_eq!(
        crate::poison::mutex(&siwc.state.websocket_bodies)[0]["input"],
        input
    );
    assert_eq!(
        siwc.state.http_generation_requests.load(Ordering::SeqCst),
        0
    );
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
    assert!(
        crate::poison::mutex(&siwc.state.websocket_bodies)
            .iter()
            .all(|body| body.get("previous_response_id").is_none())
    );
    task.abort();
}

#[tokio::test]
async fn siwc_rejected_upgrades_never_start_http_generations() {
    for (code, prewarm) in [
        (200, false),
        (400, false),
        (401, false),
        (403, false),
        (404, false),
        (429, false),
        (500, false),
        (502, false),
        (503, false),
        (504, false),
        (426, true),
    ] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        *crate::poison::mutex(&siwc.state.websocket_upgrade_reply) = Some(AccessReply {
            status: StatusCode::from_u16(code).unwrap(),
            body: json!({"error":{"code":"synthetic_handshake_rejection","message":"Synthetic handshake rejection"}}),
        });
        let runtime = runtime(&siwc, &native).await;
        let (base, task) = recovery::gateway(runtime).await;
        let response = retry_admission::bounded_client()
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(
                &json!({"model":"gpt-test","input":"Synthetic input","stream":false,
                "generate":!prewarm}),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status().as_u16(),
            if code == 200 { 502 } else { code },
            "{code}"
        );
        let body: Value = response.json().await.unwrap();
        if code == 200 {
            assert_eq!(
                body["error"]["code"],
                crate::error_codes::SIWC_WEBSOCKET_REQUIRED
            );
        } else {
            assert_eq!(body["error"]["code"], "synthetic_handshake_rejection");
        }
        assert_eq!(
            siwc.state.websocket_requests.load(Ordering::SeqCst),
            1,
            "{code}"
        );
        assert_eq!(
            siwc.state.generation_requests.load(Ordering::SeqCst),
            0,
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
        task.abort();
    }
}

#[tokio::test]
async fn siwc_upgrade_rejection_uses_one_stateless_sse_post_on_the_selected_account() {
    use crate::usage::{TransportFallbackReason, TransportResponseFormat};
    for (code, stream) in [(405, false), (426, true), (501, false)] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        siwc.state.stream_generations.store(true, Ordering::SeqCst);
        *crate::poison::mutex(&siwc.state.websocket_upgrade_reply) = Some(AccessReply {
            status: StatusCode::from_u16(code).unwrap(),
            body: json!({"error":{"message":"Synthetic unsupported upgrade"}}),
        });
        *crate::poison::mutex(&siwc.state.generation_body) = super::json::completed_response();
        let mut runtime = runtime(&siwc, &native).await;
        let usage = Arc::new(Mutex::new(Vec::<crate::UsageEvent>::new()));
        let capture = usage.clone();
        let settings = Arc::get_mut(&mut runtime).unwrap();
        settings.diagnostics_enabled = || true;
        settings.usage = Arc::new(move |event| crate::poison::mutex(&capture).push(event));
        let (base, task) = recovery::gateway(runtime).await;
        let input = json!([{"role":"user","content":"Synthetic input"}]);
        let response = retry_admission::bounded_client()
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(&json!({"model":"gpt-test","input":input,"stream":stream}))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{code}: {text}");
        assert!(text.contains(if stream {
            "response.completed"
        } else {
            "\"status\":\"completed\""
        }));
        assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);
        assert!(crate::poison::mutex(&siwc.state.websocket_bodies).is_empty());
        assert_eq!(
            siwc.state.http_generation_requests.load(Ordering::SeqCst),
            1
        );
        assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
        let bodies = crate::poison::mutex(&siwc.state.generation_bodies);
        let [sent] = bodies.as_slice() else {
            panic!("expected exactly one dispatched generation")
        };
        assert_eq!(sent["model"], "gpt-test");
        assert_eq!(sent["input"], input);
        assert_eq!(sent["stream"], true);
        assert_eq!(sent["store"], false);
        assert!(sent.get("previous_response_id").is_none());
        let events = crate::poison::mutex(&usage);
        let attempts = events
            .iter()
            .filter(|event| !event.is_request_completion())
            .collect::<Vec<_>>();
        let [event] = attempts.as_slice() else {
            panic!("one attempt must be charged")
        };
        assert!(event.success);
        assert_eq!(event.attempt, 1);
        assert_eq!(event.candidate_id.as_deref(), Some("synthetic-account-0"));
        let transport = event.routing.as_ref().unwrap().transport.as_ref().unwrap();
        assert_eq!(transport.upstream, crate::UsageTransport::Http);
        assert_eq!(
            transport.fallback_reason,
            Some(TransportFallbackReason::WebsocketUnavailable)
        );
        assert_eq!(transport.upstream_http_status, Some(200));
        assert_eq!(
            transport.response_format,
            Some(TransportResponseFormat::Sse)
        );
        assert!(transport.handshake_ms.is_some());
        task.abort();
    }
}

#[tokio::test]
async fn siwc_http_fallback_does_not_expand_the_request_budget() {
    use crate::scheduler::rotation::RequestBudget;

    for wire_limit in [1, 2] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        *crate::poison::mutex(&siwc.state.websocket_upgrade_reply) = Some(AccessReply {
            status: StatusCode::METHOD_NOT_ALLOWED,
            body: json!({"error":{"code":"synthetic_upgrade_rejected","message":"Upgrade rejected"}}),
        });
        let runtime = runtime(&siwc, &native).await;
        let key = runtime.authenticate_secret("local-secret").unwrap();
        let budget = SharedRequestBudget::for_incoming_request(1);
        budget.with_budget(|budget| {
            *budget = RequestBudget::with_limits(budget.request_id(), 1, wire_limit).unwrap();
        });
        let (route, lease) = runtime
            .select_and_reserve_route(
                AdmissionRoute::text(
                    &key,
                    "gpt-test",
                    &[WireApi::Responses],
                    &Default::default(),
                    None,
                ),
                None,
                crate::unix_time_ms(),
                &budget,
            )
            .await
            .unwrap();
        let upstream = runtime
            .send_authorized_request(
                &route.candidate_id,
                runtime
                    .request_client(&route.candidate_id)
                    .post(siwc.responses_url.clone())
                    .json(&json!({"model":"gpt-test","store":false,"stream":true,
                    "input":[{"role":"user","content":"Synthetic input"}]})),
                AuthorizationDispatch {
                    client_version: None,
                    identity_policy: AuthorizationIdentityPolicy::PreserveUpstream,
                    turn_scope: None,
                    budget: Some(&budget),
                    lease: Some(&lease),
                    usage_event: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(route.candidate_id, "synthetic-account-0");
        assert_eq!(
            budget.with_budget(|budget| budget.wire_attempts()),
            wire_limit
        );
        assert_eq!(budget.dispatches(), u8::from(wire_limit == 2));
        assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);
        assert_eq!(
            siwc.state.http_generation_requests.load(Ordering::SeqCst),
            usize::from(wire_limit == 2)
        );
        assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
        if wire_limit == 1 {
            assert_eq!(upstream.response.status(), StatusCode::METHOD_NOT_ALLOWED);
            let body: Value = upstream.response.json().await.unwrap();
            assert_eq!(body["error"]["code"], "synthetic_upgrade_rejected");
        } else {
            assert_eq!(upstream.response.status(), StatusCode::OK);
        }
    }
}

#[tokio::test]
async fn siwc_unsupported_endpoint_is_rejected_before_any_wire_attempt() {
    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    let mut runtime = runtime(&siwc, &native).await;
    Arc::get_mut(&mut runtime)
        .unwrap()
        .account_state
        .executors
        .get_mut("synthetic-account-0")
        .unwrap()
        .responses_url
        .set_query(Some("unsupported=1"));
    let (base, task) = recovery::gateway(runtime).await;
    let response = retry_admission::bounded_client()
        .post(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .json(&json!({"model":"gpt-test","input":"Synthetic input","stream":false}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body: Value = response.json().await.unwrap();
    assert_eq!(
        body["error"]["code"],
        crate::error_codes::SIWC_WEBSOCKET_REQUIRED
    );
    assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 0);
    assert_eq!(
        siwc.state.http_generation_requests.load(Ordering::SeqCst),
        0
    );
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
    task.abort();
}
