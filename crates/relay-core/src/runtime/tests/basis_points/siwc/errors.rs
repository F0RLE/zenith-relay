use super::*;

#[tokio::test]
async fn owned_siwc_quota_handoff_requires_automatic_siwc_capacity_and_budget() {
    for (siwc_backup, automatic, limit) in [(false, true, 3), (true, false, 3), (true, true, 1)] {
        let owner = AccessServer::start(json!([]), false).await;
        let backup = AccessServer::start(json!([]), false).await;
        *crate::poison::mutex(&owner.state.generation_status) = StatusCode::TOO_MANY_REQUESTS;
        *crate::poison::mutex(&owner.state.generation_body) = json!({"error":{
            "type":"invalid_request_error","code":"subscription_sharing_usage_limit_exceeded"
        }});
        let mut runtime = runtime(&owner, &backup).await;
        let settings = Arc::get_mut(&mut runtime).unwrap();
        settings.preserve_oauth_request_ownership = true;
        if siwc_backup {
            settings
                .account_state
                .executors
                .get_mut("synthetic-account-1")
                .unwrap()
                .transport = OAuthClientKind::Siwc.transport();
        }
        let mode = if automatic {
            crate::PoolRoutingMode::Automatic
        } else {
            crate::PoolRoutingMode::Failover
        };
        let policy = crate::PoolRoutingPolicy {
            mode,
            members: (0..2)
                .map(|index| crate::PoolRoutingMember {
                    kind: crate::PoolMemberKind::Account,
                    id: format!("synthetic-account-{index}"),
                    weight: 1,
                    max_concurrency: 0,
                    requests_per_minute: 0,
                })
                .collect(),
            ..Default::default()
        };
        runtime.set_pool_routing_policy(policy, limit).unwrap();
        let (base, task) = recovery::gateway(runtime).await;
        let response = retry_admission::bounded_client()
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(&json!({"model":"gpt-test","input":"Synthetic input"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(owner.state.generation_requests.load(Ordering::SeqCst), 1);
        assert_eq!(backup.state.generation_requests.load(Ordering::SeqCst), 0);
        task.abort();
    }
}

#[tokio::test]
async fn siwc_quota_beyond_the_window_respects_the_live_wait_setting() {
    use futures_util::{SinkExt, StreamExt};
    use reqwest_websocket::{Message, Upgrade};

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Backup {
        Disabled,
        Quota,
        Paused,
    }
    for (stream, persistent, mode) in [
        (Some(false), false, Backup::Disabled),
        (Some(false), true, Backup::Disabled),
        (Some(true), true, Backup::Disabled),
        (None, true, Backup::Disabled),
        (Some(true), false, Backup::Quota),
        (None, false, Backup::Quota),
        (None, true, Backup::Quota),
        (Some(true), false, Backup::Paused),
        (None, false, Backup::Paused),
        (None, true, Backup::Paused),
    ] {
        let siwc = AccessServer::start(json!([]), false).await;
        let backup = AccessServer::start(json!([]), false).await;
        let error = json!({
            "code":"subscription_sharing_usage_limit_exceeded",
            "type":"invalid_request_error","resets_in_seconds":600
        });
        if mode == Backup::Disabled {
            *crate::poison::mutex(&siwc.state.generation_status) = StatusCode::TOO_MANY_REQUESTS;
            *crate::poison::mutex(&siwc.state.generation_body) = json!({"error":error});
        } else {
            // A successful upgrade can still deliver a pre-execution refusal.
            for server in [&siwc, &backup] {
                server
                    .state
                    .stream_generations
                    .store(true, Ordering::SeqCst);
                let failed = json!({"type":"response.failed","response":{
                    "id":"synthetic-quota","status":"failed","error":error
                }});
                crate::poison::mutex(&server.state.stream_prefixes)
                    .push_back(format!("data: {failed}\n\n").into_bytes());
            }
        }
        let mut runtime = runtime(&siwc, &backup).await;
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured = events.clone();
        let rejected = Arc::new(Notify::new());
        let observed = rejected.clone();
        let settings = Arc::get_mut(&mut runtime).unwrap();
        settings.preserve_oauth_request_ownership = true;
        settings.diagnostics_enabled = || true;
        settings.usage = Arc::new(move |event| {
            crate::poison::mutex(&captured).push(event);
            observed.notify_one();
        });
        settings
            .account_state
            .executors
            .get_mut("synthetic-account-1")
            .unwrap()
            .transport = OAuthClientKind::Siwc.transport();
        runtime.set_route_recovery_enabled(persistent);
        runtime.set_codex_websockets_enabled(true);
        match mode {
            Backup::Disabled => assert!(runtime.sync_account_availability_with_quota(
                "synthetic-account-1",
                false,
                CandidateHealth::Healthy,
                &QuotaSnapshot::default(),
                crate::unix_time_ms(),
            )),
            Backup::Paused => assert!(runtime.set_cooldown_with_reason_for_model_at(
                "synthetic-account-1",
                crate::scheduler::CooldownRequest {
                    scope: "*",
                    retry_at_ms: crate::unix_time_ms() + 280_000,
                    reason: crate::scheduler::CooldownReason::Mandatory,
                    provider_clock: None,
                },
            )),
            Backup::Quota => {}
        }
        let (base, task) = recovery::gateway(runtime.clone()).await;
        let url = format!("{base}/v1/responses");
        let client = retry_admission::bounded_client();
        // HTTP may keep waiting until opt-out. A WebSocket turn should
        // return its 429 without toggling the setting or closing the client.
        let waits_for_toggle = persistent && stream.is_some();
        let toggle = waits_for_toggle.then(|| {
            let runtime = runtime.clone();
            tokio::spawn(async move {
                rejected.notified().await;
                tokio::time::sleep(Duration::from_millis(75)).await;
                runtime.set_route_recovery_enabled(false);
            })
        });
        let body: Value = if let Some(stream) = stream {
            let response = client
                .post(&url)
                .bearer_auth("local-secret")
                .json(&json!({"model":"gpt-test","input":"Synthetic input","stream":stream}))
                .send()
                .await
                .unwrap();
            let status = response.status();
            let body = response.json().await.unwrap();
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{mode:?}: {body}");
            body
        } else {
            let mut socket = client
                .get(&url)
                .bearer_auth("local-secret")
                .upgrade()
                .send()
                .await
                .unwrap()
                .into_websocket()
                .await
                .unwrap();
            let payload = json!({"type":"response.create","model":"gpt-test",
                "input":[{"role":"user","content":"Synthetic input"}]});
            socket
                .send(Message::Text(payload.to_string()))
                .await
                .unwrap();
            let event: Value = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    match socket.next().await.unwrap().unwrap() {
                        Message::Ping(_) | Message::Pong(_) => continue,
                        Message::Text(text) => break serde_json::from_str(&text).unwrap(),
                        other => panic!("expected a quota error, got {other:?}"),
                    }
                }
            })
            .await
            .unwrap();
            assert_eq!(event["type"], "error", "{event}");
            assert_eq!(event["status"], 429, "{event}");
            event
        };
        if let Some(toggle) = toggle {
            assert!(
                !runtime.route_recovery_enabled(),
                "returned 429 before opt-out"
            );
            toggle.await.unwrap();
        } else {
            assert_eq!(runtime.route_recovery_enabled(), persistent);
        }
        assert_eq!(body["error"]["code"], "insufficient_quota", "{body}");
        assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 1);
        let extra = usize::from(mode == Backup::Quota);
        assert_eq!(
            backup.state.generation_requests.load(Ordering::SeqCst),
            extra
        );
        let events = crate::poison::mutex(&events);
        assert_eq!(
            events.iter().filter(|e| !e.is_request_completion()).count(),
            1 + extra
        );
        let last = events.last().unwrap();
        assert_eq!(last.http_status, 429);
        let timing = last
            .routing
            .as_ref()
            .unwrap()
            .request_timing
            .as_ref()
            .unwrap();
        let waiting = timing.waiting.as_ref().unwrap();
        assert!(waiting.skipped_quota_delay_ms.unwrap() > 30_000);
        assert_eq!(waiting.recovery.is_some(), waits_for_toggle);
        assert_eq!(waiting.total_ms > 0, waits_for_toggle);
        assert!(waiting.stop_reason.is_none());
        task.abort();
    }
}

#[tokio::test]
async fn siwc_peer_close_paces_only_the_failed_model_without_replay() {
    peer_close_pacing(None).await;
}

#[tokio::test]
async fn siwc_internal_close_quarantines_only_the_failed_model_without_replay() {
    peer_close_pacing(Some(1011)).await;
}

#[tokio::test]
async fn account_wake_reports_only_the_observed_peer_close_without_replaying() {
    let siwc = AccessServer::start(json!([]), false).await;
    let backup = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    *crate::poison::mutex(&siwc.state.websocket_incomplete_close_code) = Some(1011);
    crate::poison::mutex(&siwc.state.stream_bodies).push_back(Vec::new());
    let mut runtime = runtime(&siwc, &backup).await;
    let events = Arc::new(Mutex::new(Vec::new()));
    let captured = events.clone();
    Arc::get_mut(&mut runtime).unwrap().usage =
        Arc::new(move |event| crate::poison::mutex(&captured).push(event));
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
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 1);
    assert_eq!(backup.state.generation_requests.load(Ordering::SeqCst), 0);
    let events = crate::poison::mutex(&events);
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].routing.as_ref().unwrap().attempt_outcome,
        Some(crate::AttemptOutcome::ExecutionUncertain)
    );
    let details = events[0].upstream_error.as_ref().unwrap().sanitized();
    assert_eq!(
        details.websocket_stream_detail,
        Some(crate::usage::WebsocketStreamDetail::CloseInternal)
    );
    assert!(!serde_json::to_string(&details).unwrap().contains("private"));
}

#[tokio::test]
async fn account_wake_recovers_a_due_internal_close_in_a_mixed_pool() {
    use crate::scheduler::rotation::{
        AttemptObservation, DispatchCharge, ExecutionObservation, HealthObservation,
        RotationOperation,
    };
    const ID: &str = "synthetic-account-0";
    const MODEL: &str = "gpt-test";
    let siwc = AccessServer::start(json!([]), false).await;
    let backup = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    *crate::poison::mutex(&siwc.state.generation_body) = json::completed_response();
    let mut api = source("api", "synthetic-secret", &[MODEL]);
    api.base_url = backup.responses_url.to_string();
    let mut runtime =
        runtime_with_sources(&siwc, &backup, vec![RuntimeSource::unrestricted(api)]).await;
    let events = Arc::new(Mutex::new(Vec::new()));
    let captured = events.clone();
    Arc::get_mut(&mut runtime).unwrap().usage =
        Arc::new(move |event| crate::poison::mutex(&captured).push(event));
    assert!(!runtime.api_source_candidate_ids().is_empty());
    // Use historical observations instead of sleeping through quarantine.
    let now = crate::unix_time_ms();
    {
        let mut scheduler = runtime.lock_scheduler();
        for time in [now - 310_000, now - 305_000] {
            let budget = SharedRequestBudget::for_incoming_request(3);
            let slot = scheduler
                .reserve_request_with_operation(
                    ID,
                    MODEL,
                    time,
                    RotationOperation::Text,
                    Some(budget.request_id()),
                    None,
                )
                .unwrap();
            budget.with_budget(|b| {
                scheduler
                    .begin_rotation_dispatch(slot, b, time, DispatchCharge::GenerationOnly)
                    .unwrap();
                scheduler
                    .settle_rotation(
                        slot,
                        AttemptObservation {
                            execution: ExecutionObservation::unknown(),
                            health: HealthObservation::SiwcInternalClose,
                        },
                        b,
                        time,
                    )
                    .unwrap();
            });
            assert!(scheduler.release_reservation(slot));
        }
        assert_eq!(scheduler.circuit_state_for(ID, MODEL).1, Some(now - 5_000));
    }
    let response = crate::gateway::execute_account_wake(
        runtime.clone(),
        crate::gateway::AccountWakeRequest {
            local_key_id: "system-gateway-key".into(),
            account_id: ID.into(),
            model_id: MODEL.into(),
            output_token_cap: 8,
        },
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 1);
    assert_eq!(backup.state.generation_requests.load(Ordering::SeqCst), 0);
    assert_eq!(
        runtime.lock_scheduler().circuit_state_for(ID, MODEL),
        (0, None)
    );
    let events = crate::poison::mutex(&events);
    assert_eq!(events.len(), 1);
    let routing = events[0].routing.as_ref().unwrap();
    assert_eq!(routing.reason, crate::SelectionReason::RecoveryProbe);
    assert_eq!(
        routing.recovery_probe,
        Some(crate::RecoveryProbe::SiwcInternalClose)
    );
    assert_eq!(routing.attempt_transition, None);
}

#[tokio::test]
async fn siwc_internal_close_survives_router_swap_only_for_the_same_grant() {
    const ID: &str = "synthetic-account-0";
    const MODEL: &str = "gpt-test";
    let siwc = AccessServer::start(json!([]), false).await;
    let backup = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    *crate::poison::mutex(&siwc.state.websocket_incomplete_close_code) = Some(1011);
    let mut current = runtime(&siwc, &backup).await;
    let authority = current.account_state.executors[ID].token_authority.clone();
    let replacement = || async {
        let mut next = runtime(&siwc, &backup).await;
        Arc::get_mut(&mut next)
            .unwrap()
            .account_state
            .executors
            .get_mut(ID)
            .unwrap()
            .token_authority = authority.clone();
        next
    };
    for index in 0..2 {
        assert!(current.update_key_scope(
            "key-1",
            crate::CandidateScope {
                account_ids: Some(BTreeSet::from([ID.into()])),
                ..Default::default()
            }
        ));
        current.set_route_recovery_enabled(true);
        let (base, task) = recovery::gateway(current.clone()).await;
        crate::poison::mutex(&siwc.state.stream_bodies).push_back(Vec::new());
        let sent = crate::unix_time_ms();
        let response = retry_admission::bounded_client()
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(&json!({"model":MODEL,"input":"Synthetic input"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let deadline = current
            .lock_scheduler()
            .circuit_state_for(ID, MODEL)
            .1
            .unwrap();
        let next = replacement().await;
        current.retire_into_replacement(&next);
        task.abort();
        assert!(current.is_retired());
        assert_eq!(
            next.lock_scheduler().circuit_state_for(ID, MODEL).1,
            Some(deadline)
        );
        current = next;
        if index == 0 {
            assert!(deadline < sent + 5_000);
            tokio::time::sleep(Duration::from_millis(
                deadline.saturating_sub(crate::unix_time_ms()) + 1,
            ))
            .await;
        } else {
            assert!(deadline >= sent + 300_000);
        }
    }
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 2);
    assert_eq!(backup.state.generation_requests.load(Ordering::SeqCst), 0);
    let next = replacement().await;
    assert!(authority.remove(ID));
    current.retire_into_replacement(&next);
    assert_eq!(
        next.lock_scheduler().circuit_state_for(ID, MODEL),
        (0, None)
    );
}

async fn peer_close_pacing(close_code: Option<u16>) {
    const ACCOUNT: &str = "synthetic-account-0";
    const MODEL: &str = "gpt-test";
    const OTHER_MODEL: &str = "gpt-other";
    const PARTIAL: &[u8] =
        b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"Synthetic partial\"}\n\n";

    let siwc = AccessServer::start(json!([]), false).await;
    let backup = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    backup
        .state
        .stream_generations
        .store(true, Ordering::SeqCst);
    *crate::poison::mutex(&backup.state.generation_body) = json::completed_response();
    let mut other_answer = json::completed_response();
    other_answer["model"] = json!(OTHER_MODEL);
    *crate::poison::mutex(&siwc.state.generation_body) = other_answer;
    let mut runtime = runtime(&siwc, &backup).await;
    let attempts = Arc::new(Mutex::new(Vec::new()));
    let captured = attempts.clone();
    Arc::get_mut(&mut runtime).unwrap().usage = Arc::new(move |event| {
        if !event.is_request_completion() {
            crate::poison::mutex(&captured).push(event);
        }
    });
    assert!(runtime.update_account_models(ACCOUNT, &[MODEL.into(), OTHER_MODEL.into()]));
    assert!(runtime.update_key_scope(
        "key-1",
        crate::CandidateScope {
            account_ids: Some(BTreeSet::from([ACCOUNT.into()])),
            ..Default::default()
        }
    ));
    runtime.set_route_recovery_enabled(true);
    let (base, task) = recovery::gateway(runtime.clone()).await;
    let client = retry_admission::bounded_client();
    let send = |model: &str, stream: bool| {
        client
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(&json!({"model":model,"input":"Synthetic input","stream":stream}))
            .send()
    };
    let circuit = || runtime.lock_scheduler().circuit_state_for(ACCOUNT, MODEL);

    // A parser failure is not evidence that the peer closed the connection.
    crate::poison::mutex(&siwc.state.stream_bodies).push_back(b"data: invalid\n\n".to_vec());
    assert_eq!(
        send(MODEL, true).await.unwrap().status(),
        StatusCode::BAD_GATEWAY
    );
    assert_eq!(circuit(), (0, None));

    // A normal close must not count toward the two internal closes.
    let buffered = if close_code.is_some() {
        &[][..]
    } else {
        PARTIAL
    };
    for (index, (stream, frames)) in [(true, &[][..]), (false, buffered), (true, PARTIAL)]
        .into_iter()
        .enumerate()
    {
        if let (_, Some(deadline)) = circuit() {
            tokio::time::sleep(Duration::from_millis(
                deadline.saturating_sub(crate::unix_time_ms()) + 1,
            ))
            .await;
        }
        if index == 1 {
            *crate::poison::mutex(&siwc.state.websocket_incomplete_close_code) = close_code;
        }
        crate::poison::mutex(&siwc.state.stream_bodies).push_back(frames.to_vec());
        let sent_at = crate::unix_time_ms();
        let response = send(MODEL, stream).await.unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        if stream && !frames.is_empty() {
            assert_eq!(status, StatusCode::OK);
            assert!(body.contains("Synthetic partial"), "{body}");
            assert!(body.contains("response.failed"), "{body}");
            assert!(!body.contains("response.completed"), "{body}");
        } else {
            assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
        }
        let attempts = crate::poison::mutex(&attempts);
        let last = attempts.last().unwrap();
        assert_eq!(
            last.candidate_id.as_deref(),
            Some(ACCOUNT),
            "{:?}: {body}",
            last.error_category,
        );
        if index == 0 {
            assert!(
                last.upstream_error
                    .as_ref()
                    .and_then(|error| error.message.as_deref())
                    .is_some_and(|message| message.ends_with("siwc=close_before_terminal")),
                "{:?}: {body}",
                last.upstream_error,
            );
        }
        let (streak, until) = circuit();
        assert_eq!(streak, index as u32 + 1, "{last:?}: {body}");
        if close_code.is_some() && index == 2 {
            assert!(until.unwrap() >= sent_at + 300_000);
        } else {
            assert!(until.unwrap() <= crate::unix_time_ms() + 2_000);
        }
        if close_code.is_some() && index == 1 {
            assert_eq!(
                last.upstream_error
                    .as_ref()
                    .unwrap()
                    .websocket_stream_detail,
                Some(crate::usage::WebsocketStreamDetail::CloseInternal)
            );
            assert_eq!(
                last.routing.as_ref().unwrap().attempt_outcome,
                Some(crate::AttemptOutcome::ExecutionUncertain)
            );
            assert!(!body.contains("synthetic private reason"));
        }
        assert_eq!(
            siwc.state.generation_requests.load(Ordering::SeqCst),
            index + 2
        );
        assert_eq!(backup.state.generation_requests.load(Ordering::SeqCst), 0);
        assert_eq!(
            siwc.state.http_generation_requests.load(Ordering::SeqCst),
            0
        );
    }

    assert!(runtime.update_key_scope("key-1", crate::CandidateScope::default()));
    let next = send(MODEL, false).await.unwrap();
    assert_eq!(next.status(), StatusCode::OK, "{:?}", next.text().await);
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 4);
    assert_eq!(backup.state.generation_requests.load(Ordering::SeqCst), 1);

    let other = send(OTHER_MODEL, false).await.unwrap();
    assert_eq!(other.status(), StatusCode::OK, "{:?}", other.text().await);
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 5);
    assert_eq!(circuit().0, 3);
    task.abort();
}

#[tokio::test]
async fn siwc_transient_rate_limit_retries_its_grant_without_switching_accounts() {
    for client_stream in [false, true] {
        let siwc = AccessServer::start(json!([]), false).await;
        let next = AccessServer::start(json!([]), false).await;
        siwc.state.stream_generations.store(true, Ordering::SeqCst);
        crate::poison::mutex(&siwc.state.generation_replies).push_back((
            StatusCode::TOO_MANY_REQUESTS,
            json!({"error":{"code":"rate_limit_exceeded","type":"tokens",
                "message":"Synthetic temporary rate limit"}}),
        ));
        let mut runtime = runtime(&siwc, &next).await;
        let transitions = Arc::new(Mutex::new(Vec::new()));
        let captured = transitions.clone();
        Arc::get_mut(&mut runtime).unwrap().usage = Arc::new(move |event| {
            if !event.is_request_completion() {
                crate::poison::mutex(&captured).push(event.routing.unwrap().attempt_transition);
            }
        });
        runtime.set_route_recovery_enabled(true);
        let (base, task) = recovery::gateway(runtime.clone()).await;
        let response = retry_admission::bounded_client()
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(&json!({"model":"gpt-test","input":"Synthetic input",
                "stream":client_stream,"prompt_cache_key":"synthetic-stable-cache"}))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 2);
        assert_eq!(next.state.generation_requests.load(Ordering::SeqCst), 0);
        assert_eq!(
            *crate::poison::mutex(&transitions),
            [None, Some(crate::AttemptTransition::SameRouteRetry)]
        );
        let bodies = crate::poison::mutex(&siwc.state.generation_bodies);
        assert_eq!(bodies[0]["input"], bodies[1]["input"]);
        assert!(bodies[0]["prompt_cache_key"].is_string());
        assert_eq!(bodies[0]["prompt_cache_key"], bodies[1]["prompt_cache_key"]);
        drop(bodies);
        task.abort();
    }
}

#[tokio::test]
async fn siwc_transient_retry_expiry_preserves_429_without_cross_account_fallback() {
    let siwc = AccessServer::start(json!([]), false).await;
    let next = AccessServer::start(json!([]), false).await;
    *crate::poison::mutex(&siwc.state.generation_status) = StatusCode::TOO_MANY_REQUESTS;
    *crate::poison::mutex(&siwc.state.generation_body) = json!({"error":{
        "code":"rate_limit_exceeded","type":"tokens","message":"Synthetic temporary limit"
    }});
    let runtime = runtime(&siwc, &next).await;
    runtime.set_route_recovery_enabled(true);
    runtime.set_route_recovery_window_ms(50);
    let (base, task) = recovery::gateway(runtime).await;
    let response = retry_admission::bounded_client()
        .post(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .json(&json!({"model":"gpt-test","input":"Synthetic input","stream":false}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["error"]["code"], "rate_limit_exceeded");
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 1);
    assert_eq!(next.state.generation_requests.load(Ordering::SeqCst), 0);
    task.abort();
}

#[tokio::test]
async fn siwc_quota_without_structured_proof_never_replays() {
    for client_stream in [false, true] {
        for upstream_stream in [false, true] {
            for error in [
                json!({"type":"invalid_request_error","message":
                    "The ChatGPT user has reached their Subscription Sharing usage limit."}),
                json!({"message":"subscription_sharing_usage_limit_exceeded"}),
                json!({"code":"insufficient_quota","message":"Synthetic quota refusal"}),
                json!({"type":"usage_limit_reached","message":"Synthetic native quota refusal"}),
                json!({"code":null,"type":"subscription_sharing_usage_limit_exceeded"}),
                json!({"code":"provider_unknown","type":"subscription_sharing_usage_limit_exceeded"}),
            ] {
                assert_no_replay(&error.to_string(), client_stream, upstream_stream).await;
            }
        }
    }
}

#[tokio::test]
async fn siwc_returns_overload_without_a_wait_or_fallback_when_no_retry_fits() {
    for stream in [false, true] {
        let siwc = AccessServer::start(json!([]), false).await;
        let backup = AccessServer::start(json!([]), false).await;
        *crate::poison::mutex(&siwc.state.generation_body) = json!({
            "id":"synthetic-overload", "status":"failed",
            "error":{"code":"server_is_overloaded","message":"Synthetic overload"}
        });
        let mut runtime = runtime(&siwc, &backup).await;
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured = events.clone();
        let settings = Arc::get_mut(&mut runtime).unwrap();
        settings.diagnostics_enabled = || true;
        settings.usage = Arc::new(move |event| crate::poison::mutex(&captured).push(event));
        runtime.set_route_recovery_enabled(true);
        runtime.set_route_recovery_window_ms(1_000);
        let (base, task) = recovery::gateway(runtime).await;
        let response = retry_admission::bounded_client()
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(&json!({"model":"gpt-test","input":"Synthetic input","stream":stream}))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body: Value = response.json().await.unwrap();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(body["error"]["code"], "server_is_overloaded");
        assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 1);
        assert_eq!(backup.state.generation_requests.load(Ordering::SeqCst), 0);
        let events = crate::poison::mutex(&events);
        assert_eq!(events.len(), 1);
        let event = &events[0];
        assert!(!event.is_request_completion());
        assert_eq!(event.error_category.as_deref(), Some("upstream_overloaded"));
        let routing = event.routing.as_ref().unwrap();
        assert_eq!(
            routing.attempt_outcome,
            Some(crate::AttemptOutcome::ReturnedFailure)
        );
        assert!(routing.request_timing.as_ref().unwrap().waiting.is_none());
        task.abort();
    }
}

#[tokio::test]
async fn siwc_duplicate_sse_discriminators_never_replay() {
    for client_stream in [false, true] {
        for error in [
            r#"{"code":"provider_unknown","code":"subscription_sharing_usage_limit_exceeded"}"#,
            r#"{"code":"provider_unknown","co\u0064e":"subscription_sharing_usage_limit_exceeded"}"#,
        ] {
            assert_no_replay(error, client_stream, true).await;
        }
    }
}

async fn assert_no_replay(error: &str, client_stream: bool, upstream_stream: bool) {
    let siwc = AccessServer::start(json!([]), false).await;
    let next = AccessServer::start(json!([]), false).await;
    if upstream_stream {
        siwc.state.stream_generations.store(true, Ordering::SeqCst);
        // Preserve raw duplicate fields through the upstream wire, not a Value.
        crate::poison::mutex(&siwc.state.stream_prefixes).push_back(
            format!(
                "data: {{\"type\":\"response.failed\",\"response\":{{\"id\":\"synthetic-quota-refusal\",\"status\":\"failed\",\"error\":{error}}}}}\n\n"
            )
            .into_bytes(),
        );
    } else {
        *crate::poison::mutex(&siwc.state.generation_status) = StatusCode::TOO_MANY_REQUESTS;
        *crate::poison::mutex(&siwc.state.generation_body) =
            json!({"error":serde_json::from_str::<Value>(error).unwrap()});
    }
    let mut runtime = runtime(&siwc, &next).await;
    Arc::get_mut(&mut runtime)
        .unwrap()
        .preserve_oauth_request_ownership = true;
    runtime.set_siwc_quota_callback(|_, _| panic!("unproven refusal must not trigger a read"));
    Arc::get_mut(&mut runtime)
        .unwrap()
        .account_state
        .executors
        .get_mut("synthetic-account-1")
        .unwrap()
        .transport = OAuthClientKind::Siwc.transport();
    runtime.set_route_recovery_enabled(true);
    let (base, task) = recovery::gateway(runtime.clone()).await;
    let response = retry_admission::bounded_client()
        .post(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .json(&json!({"model":"gpt-test","input":"Synthetic input","stream":client_stream}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert!(!status.is_success(), "{error}: {body}");
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 1);
    assert_eq!(next.state.generation_requests.load(Ordering::SeqCst), 0);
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
