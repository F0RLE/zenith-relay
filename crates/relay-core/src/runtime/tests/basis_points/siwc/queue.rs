use super::*;
use crate::runtime::siwc_socket::PreparedSocket;
use futures_util::FutureExt;

#[tokio::test]
async fn websocket_turn_timing_includes_wait_before_executor_handoff() {
    use super::compaction_recovery::{connect, send_frame, siwc_only};

    let siwc = AccessServer::start(json!([]), false).await;
    let native = AccessServer::start(json!([]), false).await;
    siwc.state.stream_generations.store(true, Ordering::SeqCst);
    *crate::poison::mutex(&siwc.state.generation_body) = super::json::completed_response();
    let mut runtime = runtime(&siwc, &native).await;
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let settings = Arc::get_mut(&mut runtime).unwrap();
    settings.diagnostics_enabled = || true;
    settings.usage = Arc::new(move |event| events.send(event).unwrap());
    runtime.set_route_recovery_enabled(true);
    runtime.set_codex_websockets_enabled(true);
    siwc_only(&runtime);
    let (base, task) = recovery::gateway(runtime.clone()).await;
    let mut socket = connect(&base).await;
    let fence = runtime.fence_execution("synthetic-account-0").unwrap();
    let release = async {
        tokio::time::timeout(Duration::from_secs(3), async {
            while runtime.queued_requests() != Some(1) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        drop(fence);
    };
    let frame = json!({"input":[{"role":"user","content":"Synthetic input"}]});
    let (terminal, ()) = tokio::join!(send_frame(&mut socket, frame), release);
    assert_eq!(terminal["type"], "response.completed", "{terminal}");
    let event = tokio::time::timeout(Duration::from_secs(3), received.recv())
        .await
        .unwrap()
        .unwrap();
    let timing = event.routing.unwrap().request_timing.unwrap();
    let wait = timing.waiting.unwrap().total_ms;
    let phases = timing.phases.unwrap();
    assert!(wait >= 50);
    assert!(phases.pre_attempt_ms >= wait);
    assert_eq!(
        timing.duration_ms,
        phases.pre_attempt_ms + event.latency_ms + phases.post_attempt_ms.unwrap()
    );
    assert_eq!(
        timing.ttft_ms,
        Some(phases.pre_attempt_ms + event.ttft_ms.unwrap())
    );
    assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 1);
    assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
    task.abort();
}

#[tokio::test]
async fn queued_preparation_rechecks_credentials_and_budget_before_another_handshake() {
    for replace_credentials in [false, true] {
        let siwc = AccessServer::start(json!([]), false).await;
        let native = AccessServer::start(json!([]), false).await;
        let runtime = runtime(&siwc, &native).await;
        let key = runtime.authenticate_secret("local-secret").unwrap();
        let budget = SharedRequestBudget::for_incoming_request(3);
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
        let candidate = "synthetic-account-0";
        assert_eq!(route.candidate_id, candidate);
        let prepared = runtime
            .prepare_authorization(candidate, crate::unix_time_ms())
            .await
            .unwrap();
        let request = reqwest::Client::new()
            .post(siwc.responses_url.clone())
            .json(&json!({"model":"gpt-test","store":false,"stream":true,
                "input":[{"role":"user","content":"synthetic"}]}))
            .build()
            .unwrap();
        let mut event = crate::gateway::test_support::test_usage_event();
        event.client_context_id = Some("synthetic-thread".into());
        let dispatch = AuthorizationDispatch {
            client_version: None,
            identity_policy: AuthorizationIdentityPolicy::PreserveUpstream,
            turn_scope: None,
            budget: Some(&budget),
            lease: Some(&lease),
            usage_event: Some(crate::runtime::DispatchUsage::tracked(
                &event,
                std::time::Instant::now(),
            )),
        };
        let PreparedSocket::Ready(owner) = runtime
            .prepare_siwc_socket(candidate, &request, &prepared, dispatch, None)
            .await
            .unwrap()
        else {
            panic!("a synthetic SIWC session must be prepared");
        };
        let mut waiting =
            Box::pin(runtime.prepare_siwc_socket(candidate, &request, &prepared, dispatch, None));
        assert!(waiting.as_mut().now_or_never().is_none());
        if replace_credentials {
            let authority = &runtime.account_state.executors[candidate].token_authority;
            let tokens = authority.tokens(candidate).await.unwrap();
            authority
                .register(candidate, tokens, AccountAuthState::Active)
                .await
                .unwrap();
        } else {
            budget.with_budget(|budget| {
                budget
                    .observe_execution(crate::scheduler::rotation::ExecutionObservation::unknown())
            });
        }
        drop(owner);
        let result = waiting.await;
        if replace_credentials {
            assert!(matches!(result, Err(AuthorizedRequestError::NotReplayable)));
        } else {
            assert!(matches!(
                result,
                Err(AuthorizedRequestError::DispatchBudgetExhausted)
            ));
        }
        assert_eq!(budget.dispatches(), 0);
        assert_eq!(budget.with_budget(|budget| budget.wire_attempts()), 1);
        assert_eq!(siwc.state.websocket_requests.load(Ordering::SeqCst), 1);
        assert_eq!(siwc.state.generation_requests.load(Ordering::SeqCst), 0);
        assert_eq!(native.state.generation_requests.load(Ordering::SeqCst), 0);
    }
}
