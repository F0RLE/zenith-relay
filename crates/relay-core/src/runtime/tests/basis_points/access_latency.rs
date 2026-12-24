use super::*;

struct PausedRefresh {
    started: Notify,
    release: Semaphore,
    result: RecoveryRefresh,
}

impl TokenRefreshAdapter for PausedRefresh {
    fn refresh<'a>(
        &'a self,
        account_id: &'a str,
        refresh_token: &'a str,
        now_ms: u64,
    ) -> BoxFuture<'a, std::result::Result<TokenRefresh, TokenRefreshFailure>> {
        Box::pin(async move {
            self.started.notify_one();
            self.release.acquire().await.unwrap().forget();
            self.result.refresh(account_id, refresh_token, now_ms).await
        })
    }
}

#[tokio::test]
async fn cancelled_discovery_finishes_started_token_renewal_without_reading_catalog() {
    let server = AccessServer::start(json!([]), false).await;
    let mut runtime = runtime(&server).await;
    let refresh = Arc::new(PausedRefresh {
        started: Notify::new(),
        release: Semaphore::new(0),
        result: RecoveryRefresh {
            calls: AtomicUsize::new(0),
        },
    });
    let account = runtime
        .account_state
        .executors
        .get_mut("account-1")
        .unwrap();
    account.refresh_adapter = refresh.clone();
    let now = crate::unix_time_ms();
    account
        .token_authority
        .register(
            "account-1",
            TokenSet::new(
                "synthetic-access",
                Some("synthetic-refresh".into()),
                None,
                Some(now - 1),
                now - 1,
                2,
            )
            .unwrap(),
            AccountAuthState::Active,
        )
        .await
        .unwrap();
    let runtime = Arc::new(runtime);
    let key = runtime.authenticate_secret("local-secret").unwrap();
    {
        let discovery = runtime.refresh_basis_points_access(&key);
        tokio::pin!(discovery);
        tokio::select! {
            _ = discovery.as_mut() => panic!("discovery finished before renewal"),
            started = tokio::time::timeout(Duration::from_secs(2), refresh.started.notified()) => {
                started.expect("discovery should start token renewal");
                assert!(runtime.account_state.executors["account-1"]
                    .basis_points_access_refresh.try_lock().is_err());
            }
        }
    }
    let account = &runtime.account_state.executors["account-1"];
    refresh.release.add_permits(1);
    let guard = tokio::time::timeout(
        Duration::from_secs(2),
        account.basis_points_access_refresh.lock(),
    )
    .await
    .expect("the started renewal must finish after dropping discovery");
    drop(guard);
    let tokens = account.token_authority.tokens("account-1").await.unwrap();
    assert_eq!(tokens.access_token(), "synthetic-new-access");
    assert_eq!(tokens.generation(), 3);
    assert_eq!(refresh.result.calls.load(Ordering::SeqCst), 1);
    assert_eq!(server.state.access_requests.load(Ordering::SeqCst), 0);
    assert_eq!(server.state.generation_requests.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn generation_discovery_widens_only_within_key_scope_when_model_is_hidden() {
    let server = AccessServer::start(json!([{"id":"gpt-test"}]), false).await;
    let runtime = Arc::new(retry_admission::pool_runtime(&server, 3, false).await);
    let primary = "synthetic-account-0";
    let peer = "synthetic-account-1";
    let excluded = "synthetic-account-2";
    assert!(runtime.update_account_models(peer, &["gpt-peer-model".into()]));
    assert!(runtime.update_key_scope(
        "key-1",
        CandidateScope {
            account_ids: Some([primary.into(), peer.into()].into()),
            ..CandidateScope::default()
        },
    ));
    let key = runtime.authenticate_secret("local-secret").unwrap();
    let alias = crate::catalog::codex_model_alias("gpt-test");
    let refresh = || {
        runtime.refresh_basis_points_access_for_request(&key, &alias, &[WireApi::Responses], None)
    };

    refresh().await;
    assert_eq!(server.state.access_requests.load(Ordering::SeqCst), 1);
    assert!(runtime.fresh_basis_points_access(primary).is_some());
    assert!(runtime.fresh_basis_points_access(peer).is_none());
    assert!(runtime.fresh_basis_points_access(excluded).is_none());

    assert!(runtime.set_candidate_health(primary, CandidateHealth::Unhealthy));
    refresh().await;
    assert_eq!(server.state.access_requests.load(Ordering::SeqCst), 2);
    assert!(runtime.fresh_basis_points_access(peer).is_some());
    assert!(runtime.fresh_basis_points_access(excluded).is_none());
}

#[tokio::test]
async fn hidden_literal_codex_id_discovers_the_scope_instead_of_its_decoded_route() {
    let server = AccessServer::start(json!([{"id":"gpt-test"}]), false).await;
    let runtime = Arc::new(retry_admission::pool_runtime(&server, 3, false).await);
    let literal = crate::catalog::codex_model_alias("gpt-test");
    assert!(runtime.update_account_models("synthetic-account-0", std::slice::from_ref(&literal)));
    assert!(runtime.set_candidate_health("synthetic-account-0", CandidateHealth::Unhealthy));
    assert!(runtime.update_account_models("synthetic-account-2", &["gpt-peer-model".into()]));

    let key = runtime.authenticate_secret("local-secret").unwrap();
    runtime
        .refresh_basis_points_access_for_request(&key, &literal, &[WireApi::Responses], None)
        .await;

    assert_eq!(server.state.access_requests.load(Ordering::SeqCst), 2);
    assert!(
        runtime
            .fresh_basis_points_access("synthetic-account-0")
            .is_none()
    );
    for candidate in ["synthetic-account-1", "synthetic-account-2"] {
        assert!(runtime.fresh_basis_points_access(candidate).is_some());
    }
}

#[tokio::test]
async fn generation_access_prioritizes_the_required_owner_before_slow_peers() {
    let fast = AccessServer::start(json!([{"id":"gpt-test"}]), false).await;
    let mut runtime = retry_admission::pool_runtime(&fast, 5, false).await;
    let key = runtime.authenticate_secret("local-secret").unwrap();
    let ordered = runtime
        .account_state
        .executors
        .values()
        .map(|account| account.id.clone())
        .collect::<Vec<_>>();
    let owner = ordered.last().unwrap().clone();
    let mut peers = Vec::new();
    for id in &ordered[..4] {
        let slow = AccessServer::start(json!([{"id":"gpt-test"}]), true).await;
        runtime
            .account_state
            .executors
            .get_mut(id)
            .unwrap()
            .basis_points_url = slow.responses_url.clone();
        peers.push(slow);
    }
    let runtime = Arc::new(runtime);
    tokio::time::timeout(
        Duration::from_secs(2),
        runtime.refresh_basis_points_access_for_request(
            &key,
            "gpt-test",
            &[WireApi::Responses],
            Some(&owner),
        ),
    )
    .await
    .expect("the required owner must not queue behind unrelated access reads");
    assert!(runtime.fresh_basis_points_access(&owner).is_some());
    assert_eq!(fast.state.generation_requests.load(Ordering::SeqCst), 0);
    for peer in &peers {
        peer.state.first_release.add_permits(1);
    }
}

#[tokio::test]
async fn generation_access_portable_history_does_not_wait_for_a_cooling_owner() {
    let fast = AccessServer::start(json!([{"id":"gpt-test"}]), false).await;
    let slow = AccessServer::start(json!([{"id":"gpt-test"}]), true).await;
    let mut runtime = retry_admission::pool_runtime(&fast, 2, false).await;
    runtime
        .account_state
        .executors
        .get_mut("synthetic-account-0")
        .unwrap()
        .basis_points_url = slow.responses_url.clone();
    runtime
        .prepare_basis_points_authorization("synthetic-account-1")
        .await
        .unwrap();
    let now = crate::unix_time_ms();
    runtime.bind_tool_call_affinity("key-1", "call_portable", "synthetic-account-0", now);
    runtime.lock_scheduler().set_cooldown_with_reason(
        "synthetic-account-0",
        "*",
        now + 60_000,
        crate::scheduler::CooldownReason::RateLimit,
    );
    let runtime = Arc::new(runtime);
    let (base, task) = super::recovery::gateway(runtime).await;
    let response = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap()
        .post(format!("{base}/v1/responses"))
        .bearer_auth("local-secret")
        .json(&json!({"model":"gpt-test", "input":[
            {"type":"function_call","call_id":"call_portable","name":"lookup","arguments":"{}"},
            {"type":"function_call_output","call_id":"call_portable","output":"synthetic result"}
        ]}))
        .send()
        .await
        .expect("portable history must reach the ready peer without refreshing its old owner");
    assert_eq!(response.status(), StatusCode::OK);
    response.bytes().await.unwrap();
    assert_eq!(fast.state.generation_requests.load(Ordering::SeqCst), 1);
    assert_eq!(slow.state.generation_requests.load(Ordering::SeqCst), 0);
    slow.state.first_release.add_permits(1);
    task.abort();
}

#[tokio::test]
async fn generation_access_does_not_wait_for_a_slow_peer() {
    for warm in [false, true] {
        let fast = AccessServer::start(json!([{"id":"gpt-test"}]), false).await;
        let slow = AccessServer::start(json!([{"id":"gpt-test"}]), true).await;
        let mut runtime = retry_admission::pool_runtime(&fast, 2, false).await;
        runtime
            .account_state
            .executors
            .get_mut("synthetic-account-0")
            .unwrap()
            .basis_points_url = slow.responses_url.clone();
        if warm {
            runtime
                .prepare_basis_points_authorization("synthetic-account-1")
                .await
                .unwrap();
        }
        let runtime = Arc::new(runtime);
        let key = runtime.authenticate_secret("local-secret").unwrap();
        tokio::time::timeout(
            Duration::from_secs(2),
            runtime.refresh_basis_points_access_for_request(
                &key,
                "gpt-test",
                &[WireApi::Responses],
                None,
            ),
        )
        .await
        .expect("a ready peer must not wait for the blocked access read");
        assert!(
            runtime
                .fresh_basis_points_access("synthetic-account-1")
                .is_some()
        );
        assert!(
            runtime
                .fresh_basis_points_access("synthetic-account-0")
                .is_none()
        );
        tokio::time::timeout(Duration::from_secs(2), slow.state.first_started.notified())
            .await
            .unwrap();
        // Repeated warm requests coalesce background work and never grant the stale peer access.
        for _ in 0..3 {
            tokio::time::timeout(
                Duration::from_secs(2),
                runtime.refresh_basis_points_access_for_request(
                    &key,
                    "gpt-test",
                    &[WireApi::Responses],
                    None,
                ),
            )
            .await
            .unwrap();
        }
        assert_eq!(slow.state.access_requests.load(Ordering::SeqCst), 1);
        slow.state.first_release.add_permits(1);
        let _finished = tokio::time::timeout(
            Duration::from_secs(2),
            runtime.account_state.access_prefetch.lock(),
        )
        .await
        .unwrap();
        assert!(
            runtime
                .fresh_basis_points_access("synthetic-account-0")
                .is_some()
        );
        assert_eq!(fast.state.generation_requests.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn hosted_preflight_allows_cold_discovery_but_not_an_unlisted_model_or_a_peer() {
    for allowed in [true, false] {
        let listed = if allowed { "gpt-test" } else { "gpt-other" };
        let server = AccessServer::start(json!([{"id":listed}]), false).await;
        let runtime = Arc::new(retry_admission::pool_runtime(&server, 2, false).await);
        let owner = "synthetic-account-0";
        let peer = "synthetic-account-1";
        let ready = |id| {
            runtime.account_text_ready_for_secret(
                "local-secret",
                id,
                "gpt-test",
                crate::unix_time_ms(),
            )
        };
        assert!(!ready(owner)); // A general pool key cannot authorize a bound dispatch.
        assert!(runtime.update_key_scope(
            "key-1",
            CandidateScope {
                account_ids: Some([owner.into()].into()),
                ..CandidateScope::default()
            },
        ));
        assert!(ready(owner));
        assert!(!ready(peer));
        assert_eq!(server.state.access_requests.load(Ordering::SeqCst), 0);

        let (base, task) = recovery::gateway(runtime.clone()).await;
        let response = retry_admission::bounded_client()
            .post(format!("{base}/v1/responses"))
            .bearer_auth("local-secret")
            .json(&json!({"model":"gpt-test","input":"Synthetic input"}))
            .send()
            .await
            .unwrap();
        task.abort();
        assert_eq!(response.status().is_success(), allowed);
        assert_eq!(server.state.access_requests.load(Ordering::SeqCst), 1);
        assert_eq!(
            server.state.generation_requests.load(Ordering::SeqCst),
            usize::from(allowed)
        );
        assert!(runtime.fresh_basis_points_access(peer).is_none());
        assert_eq!(ready(owner), allowed);
    }
}

#[tokio::test]
async fn generation_access_does_not_reuse_expired_permissions_after_denial() {
    let server = AccessServer::start(json!([{"id":"gpt-test"}]), false).await;
    let runtime = Arc::new(runtime(&server).await);
    runtime
        .prepare_basis_points_authorization("account-1")
        .await
        .unwrap();
    expire_access(&runtime);
    server.reply_with(StatusCode::FORBIDDEN, json!({"error":"synthetic denied"}));
    let key = runtime.authenticate_secret("local-secret").unwrap();
    runtime
        .refresh_basis_points_access_for_request(&key, "gpt-test", &[WireApi::Responses], None)
        .await;
    assert!(runtime.fresh_basis_points_access("account-1").is_none());
    assert!(runtime.basis_points_access_failed_for_model(&key, "gpt-test", &[WireApi::Responses]));
    runtime
        .refresh_basis_points_access_for_request(&key, "gpt-test", &[WireApi::Responses], None)
        .await;
    assert_eq!(server.state.access_requests.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn oversized_generation_access_is_retryable_without_publishing_permissions() {
    let limit = crate::providers::chatgpt::MAX_BASIS_POINTS_ACCESS_BYTES;
    let server =
        AccessServer::start(json!([{"id":"gpt-test","extra":"x".repeat(limit)}]), false).await;
    let runtime = runtime(&server).await;

    assert!(matches!(
        runtime.prepare_basis_points_authorization("account-1").await,
        Err(AuthorizedRequestError::ModelAccess(failure))
            if failure.code == ModelDiscoveryFailureCode::ResponseTooLarge && failure.retryable
    ));
    assert!(runtime.fresh_basis_points_access("account-1").is_none());
    assert_eq!(server.state.access_requests.load(Ordering::SeqCst), 1);
    assert_eq!(server.state.generation_requests.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn generation_access_waits_for_the_bound_response_owner() {
    let fast = AccessServer::start(json!([{"id":"gpt-test"}]), false).await;
    let slow = AccessServer::start(json!([{"id":"gpt-test"}]), true).await;
    let mut runtime = retry_admission::pool_runtime(&fast, 2, false).await;
    runtime
        .account_state
        .executors
        .get_mut("synthetic-account-0")
        .unwrap()
        .basis_points_url = slow.responses_url.clone();
    runtime
        .prepare_basis_points_authorization("synthetic-account-1")
        .await
        .unwrap();
    let runtime = Arc::new(runtime);
    let key = runtime.authenticate_secret("local-secret").unwrap();
    let future = runtime.refresh_basis_points_access_for_request(
        &key,
        "gpt-test",
        &[WireApi::Responses],
        Some("synthetic-account-0"),
    );
    tokio::pin!(future);
    tokio::select! {
        result = tokio::time::timeout(Duration::from_secs(2), slow.state.first_started.notified()) => {
            result.expect("the bound owner's access request should start");
        }
        () = &mut future => panic!("refresh completed before the bound owner was released"),
    }
    assert!(futures_util::poll!(&mut future).is_pending());
    assert_eq!(slow.state.access_requests.load(Ordering::SeqCst), 1);
    assert!(
        runtime
            .fresh_basis_points_access("synthetic-account-0")
            .is_none()
    );
    slow.state.first_release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(2), future)
        .await
        .unwrap();
    assert!(
        runtime
            .fresh_basis_points_access("synthetic-account-0")
            .is_some()
    );
}
