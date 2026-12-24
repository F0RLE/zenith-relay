use super::*;
use axum::{Router, routing::post};
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn ownership_mode_allocates_only_one_dispatch_to_the_logical_request() {
    let runtime = account_runtime(quota_account(QuotaSnapshot::default()), None);
    assert_eq!(runtime.request_dispatch_budget(), 3);
    let mut configured = quota_account(QuotaSnapshot::default());
    configured.id = "account-preserving".into();
    configured.source_id = configured.id.clone();
    configured.chatgpt_account_id = configured.id.clone();
    let mut keys = test_auth(None);
    keys.token_authority = Arc::new(TokenAuthority::new(1).unwrap());
    let runtime = GatewayRuntime::from_mixed_pool(
        Vec::new(),
        vec![configured],
        vec![RuntimeLocalKey::unrestricted(key("key-1", "local-secret")).into()],
        keys,
        GatewayRuntimeOptions {
            preserve_oauth_request_ownership: true,
            ..Default::default()
        },
        Arc::new(|_| {}),
    )
    .unwrap();
    assert_eq!(runtime.request_dispatch_budget(), 1);
    let budget = runtime.text_request_budget(crate::WireApi::Responses);
    assert!(budget.start_dispatch().is_some());
    assert!(!budget.can_dispatch());
    budget.with_budget(|b| {
        b.allow_quota_handoff(true);
        b.allow_quota_handoff(true);
        assert_eq!(b.remaining(), 1);
        assert!(b.account_only);
    });
    assert!(budget.start_dispatch().is_some());
    assert!(!budget.can_dispatch());
    budget.with_budget(|b| {
        b.observe_execution(crate::scheduler::rotation::ExecutionObservation::unknown());
        b.allow_quota_handoff(true);
        assert_eq!(b.remaining(), 0);
    });
    assert!(!budget.can_dispatch());
}

#[tokio::test]
async fn quota_refusal_does_not_resend_the_request_to_a_second_account() {
    let hits = Arc::new(AtomicUsize::new(0));
    let mut accounts = Vec::new();
    for index in 0..2 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let observed = hits.clone();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new().route(
                    "/v1/responses",
                    post(move || {
                        let observed = observed.clone();
                        async move {
                            observed.fetch_add(1, Ordering::SeqCst);
                            (
                                axum::http::StatusCode::TOO_MANY_REQUESTS,
                                axum::Json(serde_json::json!({
                                    "error": {
                                        "type": "usage_limit_reached",
                                        "code": "usage_limit_reached",
                                        "message": "synthetic quota refusal",
                                        "resets_in_seconds": 0
                                    }
                                })),
                            )
                        }
                    }),
                ),
            )
            .await
            .unwrap();
        });
        // The loopback server already owns the listener; dropping this JoinHandle
        // only detaches the fixture for the bounded request below.
        drop(server);

        let mut account = quota_account(QuotaSnapshot::default());
        account.id = format!("account-{index}");
        account.source_id = account.id.clone();
        account.chatgpt_account_id = account.id.clone();
        account.responses_url = format!("http://{address}/v1/responses");
        accounts.push(account);
    }
    let mut auth = test_auth(None);
    auth.token_authority = Arc::new(TokenAuthority::new(2).unwrap());
    auth.refresh_skew_ms = 0;
    for index in 0..2 {
        auth.token_authority
            .register_if_absent(
                &format!("account-{index}"),
                TokenSet::access_only("synthetic-access", None, 1).unwrap(),
                AccountAuthState::Active,
            )
            .unwrap();
    }
    let runtime = Arc::new(
        GatewayRuntime::from_mixed_pool(
            Vec::new(),
            accounts,
            vec![RuntimeLocalKey::unrestricted(key("key-1", "local-secret")).into()],
            auth,
            GatewayRuntimeOptions {
                preserve_oauth_request_ownership: true,
                ..Default::default()
            },
            Arc::new(|_| {}),
        )
        .unwrap(),
    );
    // Exercise the actual gateway on a loopback listener, not a direct adapter
    // call: selection, quota rejection and request ownership share this path.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let gateway = tokio::spawn(async move {
        axum::serve(listener, crate::gateway::router(runtime))
            .await
            .unwrap();
    });
    let response = reqwest::Client::new()
        .post(format!("http://{address}/v1/responses"))
        .bearer_auth("local-secret")
        .json(&serde_json::json!({"model":"gpt-test","input":"synthetic"}))
        .send()
        .await
        .unwrap();
    gateway.abort();
    assert_eq!(response.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}
