use super::*;
use crate::memory_affinity_store::MemoryAffinityStore;
use zenith_relay_core::ResponseAffinityStore;

fn secondary_local_key() -> RuntimeMixedLocalKey {
    RuntimeMixedLocalKey {
        key: LocalGatewayKey {
            id: "second-key".into(),
            secret: "second-local-secret".into(),
        },
        enabled: true,
        source_ids: None,
        account_ids: None,
        allowed_models: Vec::new(),
        excluded_models: Vec::new(),
        model_prefix: None,
        wire_apis: None,
    }
}

fn prefer_account_for_independent_requests(
    gateway: &TestServer,
    preferred_id: &str,
    other_id: &str,
) {
    let policy = zenith_relay_core::PoolRoutingPolicy {
        mode: zenith_relay_core::PoolRoutingMode::Automatic,
        members: vec![
            zenith_relay_core::PoolRoutingMember {
                kind: zenith_relay_core::PoolMemberKind::Account,
                id: preferred_id.into(),
                weight: 100,
                max_concurrency: 0,
                requests_per_minute: 0,
            },
            zenith_relay_core::PoolRoutingMember {
                kind: zenith_relay_core::PoolMemberKind::Account,
                id: other_id.into(),
                weight: 1,
                max_concurrency: 0,
                requests_per_minute: 0,
            },
        ],
        ..Default::default()
    };
    gateway
        .runtime
        .as_ref()
        .unwrap()
        .set_pool_routing_policy(policy, 3)
        .unwrap();
}

#[tokio::test]
async fn possibly_sent_account_failure_is_not_replayed_to_another_account() {
    for ownership in [false, true] {
        for stream in [false, true] {
            let (owner, owner_state) = spawn_upstream(vec![Reply::Stream(vec![
                StreamChunk::Data(
                    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n",
                ),
                StreamChunk::Error,
            ])])
            .await;
            let (other, other_state) = spawn_upstream(vec![success_reply("must-not-run")]).await;
            let authority = Arc::new(TokenAuthority::new(4).unwrap());
            register_ready(&authority, "owner-account", "owner-access").await;
            register_ready(&authority, "other-account", "other-access").await;
            let (gateway, events, _, _) = spawn_mixed_gateway_with_options(
                Vec::new(),
                vec![
                    account("owner-account", "provider-owner", &owner, 10_000),
                    account("other-account", "provider-other", &other, 10_000),
                ],
                vec![mixed_key(None, None)],
                authority,
                refresh_adapter(),
                Arc::new(PersistenceAdapter::default()),
                GatewayRuntimeOptions {
                    preserve_oauth_request_ownership: ownership,
                    ..Default::default()
                },
            )
            .await;
            prefer_account_for_independent_requests(&gateway, "owner-account", "other-account");
            // The owner alone is dispatched: after an upstream accepted the
            // request, a broken body/stream is not proof the turn can replay.
            let response = reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap()
                .post(format!("{}/v1/responses", gateway.base_url))
                .bearer_auth(LOCAL_KEY)
                .json(&json!({
                    "model": MODEL,
                    "stream": stream,
                    "input": "synthetic possibly sent turn"
                }))
                .send()
                .await
                .unwrap();
            let _ = response.bytes().await;

            assert_eq!(
                owner_state.requests.lock().unwrap().len(),
                1,
                "ownership={ownership} stream={stream}"
            );
            assert!(
                other_state.requests.lock().unwrap().is_empty(),
                "ownership={ownership} stream={stream}"
            );
            let events = events.lock().unwrap();
            assert_eq!(events.len(), 1, "ownership={ownership} stream={stream}");
            assert!(!events[0].success);
            assert_eq!(events[0].account_id.as_deref(), Some("owner-account"));
        }
    }
}

#[tokio::test]
async fn restarted_gateway_preserves_continuation_and_session_ownership() {
    let affinity = Arc::new(MemoryAffinityStore::default());
    let (owner, owner_state) = spawn_upstream(vec![
        success_reply("owner-initial"),
        success_reply("owner-continuation"),
        success_reply("owner-session-followup"),
    ])
    .await;
    let (other, other_state) = spawn_upstream(vec![
        success_reply("other-new-session"),
        success_reply("other-buyer-session"),
    ])
    .await;

    let first_authority = Arc::new(TokenAuthority::new(4).unwrap());
    register_ready(&first_authority, "owner-account", "owner-access").await;
    register_ready(&first_authority, "other-account", "other-access").await;
    let (first_gateway, _, _, _) = spawn_mixed_gateway_with_options(
        Vec::new(),
        vec![
            account("owner-account", "provider-owner", &owner, 10_000),
            account("other-account", "provider-other", &other, 10_000),
        ],
        vec![mixed_key(None, None), secondary_local_key()],
        first_authority,
        refresh_adapter(),
        Arc::new(PersistenceAdapter::default()),
        GatewayRuntimeOptions {
            response_affinity_store: Some(affinity.clone()),
            ..Default::default()
        },
    )
    .await;
    prefer_account_for_independent_requests(&first_gateway, "owner-account", "other-account");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let first: Value = client
        .post(format!("{}/v1/responses", first_gateway.base_url))
        .bearer_auth(LOCAL_KEY)
        .json(&json!({
            "model": MODEL,
            "input": "first turn",
            "prompt_cache_key": "thread-restart"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first["id"], "owner-initial");
    assert_eq!(owner_state.requests.lock().unwrap().len(), 1);
    assert!(other_state.requests.lock().unwrap().is_empty());
    assert!(
        affinity
            .load(current_time_ms())
            .unwrap()
            .iter()
            .any(|binding| binding.candidate_id == "owner-account"
                && binding.key.starts_with("cache:"))
    );
    drop(first_gateway);

    // A fresh runtime/auth/store memory with only the durable affinity rows.
    // Independent requests favor the other account, so only restored ownership
    // can keep the continuation and the same buyer/session on the original owner.
    let restarted_authority = Arc::new(TokenAuthority::new(4).unwrap());
    register_ready(&restarted_authority, "owner-account", "owner-access").await;
    register_ready(&restarted_authority, "other-account", "other-access").await;
    let (restarted, events, _, _) = spawn_mixed_gateway_with_options(
        Vec::new(),
        vec![
            account("owner-account", "provider-owner", &owner, 10_000),
            account("other-account", "provider-other", &other, 10_000),
        ],
        vec![mixed_key(None, None), secondary_local_key()],
        restarted_authority,
        refresh_adapter(),
        Arc::new(PersistenceAdapter::default()),
        GatewayRuntimeOptions {
            response_affinity_store: Some(affinity.clone()),
            ..Default::default()
        },
    )
    .await;
    prefer_account_for_independent_requests(&restarted, "other-account", "owner-account");

    let continued: Value = client
        .post(format!("{}/v1/responses", restarted.base_url))
        .bearer_auth(LOCAL_KEY)
        .json(&json!({
            "model": MODEL,
            "input": "continue the turn",
            "previous_response_id": first["id"],
            "prompt_cache_key": "thread-restart"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(continued["id"], "owner-continuation");
    assert_eq!(owner_state.requests.lock().unwrap().len(), 2);
    assert!(other_state.requests.lock().unwrap().is_empty());
    {
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].candidate_id.as_deref(), Some("owner-account"));
        assert_eq!(
            events[0].routing.as_ref().map(|routing| routing.reason),
            Some(SelectionReason::ResponseAffinity)
        );
    }

    let followup: Value = client
        .post(format!("{}/v1/responses", restarted.base_url))
        .bearer_auth(LOCAL_KEY)
        .json(&json!({
            "model": MODEL,
            "input": "continue the session",
            "prompt_cache_key": "thread-restart"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(followup["id"], "owner-session-followup");
    assert_eq!(owner_state.requests.lock().unwrap().len(), 3);
    assert!(other_state.requests.lock().unwrap().is_empty());
    {
        let events = events.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].candidate_id.as_deref(), Some("owner-account"));
        assert_eq!(
            events[1].routing.as_ref().map(|routing| routing.reason),
            Some(SelectionReason::PromptCacheAffinity)
        );
    }

    let other_session: Value = client
        .post(format!("{}/v1/responses", restarted.base_url))
        .bearer_auth(LOCAL_KEY)
        .json(&json!({
            "model": MODEL,
            "input": "a new session",
            "prompt_cache_key": "thread-other"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(other_session["id"], "other-new-session");
    assert_eq!(owner_state.requests.lock().unwrap().len(), 3);
    assert_eq!(other_state.requests.lock().unwrap().len(), 1);

    // A different buyer key does not inherit the first buyer's session owner.
    let other_buyer: Value = client
        .post(format!("{}/v1/responses", restarted.base_url))
        .bearer_auth("second-local-secret")
        .json(&json!({
            "model": MODEL,
            "input": "same session label from another buyer",
            "prompt_cache_key": "thread-restart"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(other_buyer["id"], "other-buyer-session");
    assert_eq!(owner_state.requests.lock().unwrap().len(), 3);
    assert_eq!(other_state.requests.lock().unwrap().len(), 2);
}
