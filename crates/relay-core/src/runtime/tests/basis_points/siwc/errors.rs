use super::*;

#[tokio::test]
async fn siwc_peer_close_paces_only_the_failed_model_without_replay() {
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
    runtime.set_account_scheduling_resources(crate::AccountSchedulingResources {
        siwc_without_plan: BTreeSet::from([ACCOUNT.into()]),
        ..Default::default()
    });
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

    for (index, (stream, frames)) in [(true, &[][..]), (false, PARTIAL), (true, PARTIAL)]
        .into_iter()
        .enumerate()
    {
        if index == 1 {
            // Exercise recovery without competing for probe credits.
            assert!(runtime.update_key_scope(
                "key-1",
                crate::CandidateScope {
                    account_ids: Some(BTreeSet::from([ACCOUNT.into()])),
                    ..Default::default()
                }
            ));
        }
        if let (_, Some(deadline)) = circuit() {
            tokio::time::sleep(Duration::from_millis(
                deadline.saturating_sub(crate::unix_time_ms()) + 1,
            ))
            .await;
        }
        crate::poison::mutex(&siwc.state.stream_bodies).push_back(frames.to_vec());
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
        assert_eq!(circuit().0, index as u32 + 1, "{last:?}: {body}");
        assert_eq!(
            siwc.state.generation_requests.load(Ordering::SeqCst),
            index + 2
        );
        assert_eq!(backup.state.generation_requests.load(Ordering::SeqCst), 0);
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
        let runtime = runtime(&siwc, &next).await;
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
        .account_state
        .executors
        .get_mut("synthetic-account-1")
        .unwrap()
        .oauth_client_kind = OAuthClientKind::Siwc;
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
