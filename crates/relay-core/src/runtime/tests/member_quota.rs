use super::*;
use crate::scheduler::rotation::RotationOperation;

#[tokio::test]
async fn active_image_only_account_reports_capacity_wait_for_the_system_pool_key() {
    use crate::scheduler::rotation::SharedRequestBudget;

    let runtime = GatewayRuntime::from_mixed_pool(
        Vec::new(),
        vec![quota_account(QuotaSnapshot::default())],
        vec![RuntimeMixedLocalKey {
            key: key("key-1", "local-secret"),
            enabled: true,
            source_ids: Some(Vec::new()),
            account_ids: Some(vec!["account-1".into()]),
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
            model_prefix: None,
            wire_apis: Some(crate::protocol::local_gateway_client_wire_apis()),
        }],
        RuntimeChatGptAuth {
            token_authority: Arc::new(TokenAuthority::new(1).unwrap()),
            refresh_adapter: Arc::new(NeverRefresh),
            persistence_adapter: Arc::new(NoopPersistence),
            refresh_skew_ms: 60_000,
            agent_identities: Default::default(),
        },
        GatewayRuntimeOptions {
            native_codex_images_only: true,
            hidden_models: vec![
                "gpt-image-2".into(),
                "gpt-image-2-chain".into(),
                "gpt-image-2.5".into(),
                "gpt-5.4".into(),
            ],
            ..Default::default()
        },
        Arc::new(|_| {}),
    )
    .unwrap();
    let key = runtime.authenticated_key(&runtime.keys[0]);
    let (_, image) = runtime
        .select_and_reserve_route(
            AdmissionRoute {
                key: &key,
                model: IMAGE_API_MODEL,
                protocols: &[WireApi::Responses],
                tried: &HashSet::new(),
                response_affinity: None,
                operation: RotationOperation::Image,
            },
            None,
            current_time_ms(),
            &SharedRequestBudget::for_incoming_request(1),
        )
        .await
        .unwrap();
    assert!(image.begin_rotation_http_dispatch().is_ok());
    let active = runtime.candidate_runtime_order_for_key("key-1");
    assert_eq!(active.len(), 1);
    assert!(!active[0].available);
    assert!(active[0].capacity_wait);
    assert!(!active[0].quota_wait);
    assert_eq!(active[0].active_request_count, 1);
    assert_eq!(active[0].in_flight, 0);
    assert_eq!(active[0].active_models[0].model, IMAGE_API_MODEL);
    assert!(!active[0].next_for_new_request);

    assert!(runtime.set_candidate_health("account-1", CandidateHealth::Unhealthy));
    let blocked = runtime.candidate_runtime_order_for_key("key-1");
    assert!(!blocked[0].available);
    assert!(!blocked[0].capacity_wait);
    assert_eq!(blocked[0].active_request_count, 1);
    assert!(runtime.set_candidate_health("account-1", CandidateHealth::Healthy));
    drop(image);
    assert!(runtime.candidate_runtime_order_for_key("key-1")[0].available);
}

#[test]
fn image_only_account_availability_respects_key_permissions_without_text_ranking() {
    let runtime = account_runtime_with_keys(
        quota_account(QuotaSnapshot::default()),
        None,
        vec![
            RuntimeLocalKey::unrestricted(key("key-1", "local-secret")).into(),
            RuntimeLocalKey {
                allowed_models: vec!["gpt-test".into()],
                ..RuntimeLocalKey::unrestricted(key("text-only", "synthetic-text-key"))
            }
            .into(),
        ],
    );
    assert!(runtime.update_account_models("account-1", &[]));
    let order = runtime.candidate_runtime_order_for_key("key-1");
    assert_eq!(order.len(), 1);
    assert!(order[0].available);
    assert!(!order[0].quota_wait);
    assert!(!order[0].capacity_wait);
    assert!(!order[0].next_for_new_request);
    assert_eq!(order[0].selection_rank, None);

    runtime.set_hidden_models(
        CODEX_IMAGE_MODELS
            .iter()
            .map(|model| (*model).into())
            .collect(),
    );
    assert!(!runtime.candidate_runtime_order_for_key("key-1")[0].available);
    assert!(!runtime.candidate_runtime_order()[0].available);
    runtime.set_hidden_models(Vec::new());
    assert!(runtime.candidate_runtime_order_for_key("key-1")[0].available);
    assert!(!runtime.candidate_runtime_order_for_key("text-only")[0].available);
    runtime.update_key_scope(
        "key-1",
        CandidateScope {
            account_ids: Some(BTreeSet::new()),
            ..Default::default()
        },
    );
    assert!(!runtime.candidate_runtime_order_for_key("key-1")[0].available);
}

#[tokio::test]
async fn mixed_text_and_image_activity_keeps_counts_until_each_lease_is_released() {
    use crate::scheduler::rotation::SharedRequestBudget;

    let runtime = quota_runtime(QuotaSnapshot::default());
    let events = Arc::new(Mutex::new(Vec::new()));
    let captured_events = events.clone();
    runtime.set_activity_callback(move |event| captured_events.lock().unwrap().push(event));
    let key = runtime.authenticated_key(&runtime.keys[0]);
    let now = current_time_ms();
    let (_, text) = runtime
        .select_and_reserve(
            &key,
            "gpt-test",
            &[WireApi::Responses],
            &HashSet::new(),
            (None, None),
            now,
        )
        .await
        .unwrap();
    let (_, image) = runtime
        .select_and_reserve_route(
            AdmissionRoute {
                key: &key,
                model: IMAGE_API_MODEL,
                protocols: &[WireApi::Responses],
                tried: &HashSet::new(),
                response_affinity: None,
                operation: RotationOperation::Image,
            },
            None,
            now,
            &SharedRequestBudget::for_incoming_request(1),
        )
        .await
        .unwrap();
    let active = runtime.candidate_runtime_order_for_key("key-1");
    let account = BTreeSet::from(["account:account-1".to_owned()]);
    assert_eq!(runtime.active_member_keys(now, 0), account);
    assert_eq!(
        runtime.account_last_used_at_ms("account-1"),
        active[0].last_used_at_ms
    );
    assert_eq!(active[0].in_flight, 1);
    assert_eq!(active[0].active_request_count, 2);
    assert_eq!(active[0].active_models.len(), 2);
    drop(text);
    let image_only = runtime.candidate_runtime_order_for_key("key-1");
    assert_eq!(runtime.active_member_keys(now, 0), account);
    assert_eq!(image_only[0].in_flight, 0);
    assert_eq!(image_only[0].active_request_count, 1);
    assert_eq!(image_only[0].active_models[0].model, IMAGE_API_MODEL);

    assert!(runtime.set_candidate_health("account-1", CandidateHealth::Unhealthy));
    let blocked = runtime.candidate_runtime_order_for_key("key-1");
    assert!(!blocked[0].available);
    assert_eq!(blocked[0].active_request_count, 1);
    drop(image);
    assert!(runtime.active_member_keys(now, 0).is_empty());
    let released = runtime.candidate_runtime_order_for_key("key-1");
    assert!(!released[0].available);
    assert_eq!(released[0].active_request_count, 0);
    assert!(released[0].active_models.is_empty());
    assert_eq!(
        events
            .lock()
            .unwrap()
            .iter()
            .map(|event| event.active_request_count)
            .collect::<Vec<_>>(),
        [1, 2, 1, 0]
    );
}

#[test]
fn cooldowns_share_one_upstream_across_client_bindings() {
    use crate::scheduler::CooldownReason;
    let mut configured = RuntimeSource::unrestricted(source("multi", "synthetic", &["test"]));
    configured.protocol_config.capabilities = vec![
        ModelEndpointCapability {
            model_id: "test".into(),
            upstream_wire_api: WireApi::Responses,
            status: CapabilityStatus::Declared,
            origin: CapabilityOrigin::Catalog,
            checked_at_ms: 1,
            features: BTreeMap::new(),
            reasoning_efforts: Vec::new(),
            token_limits: Default::default(),
            service_tiers: None,
        },
        ModelEndpointCapability {
            model_id: "test".into(),
            upstream_wire_api: WireApi::Messages,
            status: CapabilityStatus::Declared,
            origin: CapabilityOrigin::Catalog,
            checked_at_ms: 1,
            features: BTreeMap::new(),
            reasoning_efforts: Vec::new(),
            token_limits: Default::default(),
            service_tiers: None,
        },
    ];
    let runtime = GatewayRuntime::from_pool(
        vec![configured],
        vec![RuntimeLocalKey::unrestricted(key("key", "synthetic-pool"))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    assert_eq!(
        runtime.api_source_candidate_ids(),
        HashSet::from(["multi".into()])
    );
    let routes = runtime.source_state.sources["multi"]
        .connector
        .protocol_bindings();
    assert_eq!(routes.len(), WireApi::ALL_NATIVE.len() * 2);
    let protocols = routes
        .iter()
        .map(|route| route.upstream_protocol().wire_api())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        protocols,
        BTreeSet::from([WireApi::Responses, WireApi::Messages])
    );
    for (reason, scope) in [
        (CooldownReason::Mandatory, "test"),
        (CooldownReason::RateLimit, "test"),
        (CooldownReason::Mandatory, "*"),
    ] {
        assert!(runtime.set_cooldown_with_reason_for_model_at(
            "multi",
            CooldownRequest {
                scope,

                retry_at_ms: 1000,
                reason,
                provider_clock: None,
            }
        ));
        let mut scheduler = runtime.lock_scheduler();
        assert!(
            scheduler
                .candidate("multi")
                .unwrap()
                .cooldowns
                .contains_key(scope)
        );
        scheduler.clear_cooldown("multi", scope);
    }
}
#[tokio::test]
async fn pool_rotation_capacity_waits_wake_without_rebuilding_the_runtime() {
    let mut policy = crate::resolve_pool_routing(
        Some(&crate::PoolRoutingPolicy::default()),
        vec![
            (crate::PoolMemberKind::Source, "source-a".into(), 0, 1),
            (crate::PoolMemberKind::Source, "source-b".into(), 0, 1),
        ],
    );
    policy.mode = crate::PoolRoutingMode::RoundRobin;
    for member in &mut policy.members {
        member.max_concurrency = 1;
    }
    let runtime = GatewayRuntime::from_pool(
        ["source-a", "source-b"]
            .into_iter()
            .map(|id| RuntimeSource::unrestricted(source(id, "synthetic-upstream", &["gpt-test"])))
            .collect(),
        vec![RuntimeLocalKey::unrestricted(key("key-1", "local-secret"))],
        GatewayRuntimeOptions {
            pool_routing: Some(policy.clone()),
            max_retry_candidates: 2,
            ..Default::default()
        },
        Arc::new(|_| {}),
    )
    .unwrap();
    assert_eq!(runtime.request_dispatch_budget(), 2);
    let authenticated = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let tried = HashSet::new();
    let select = || {
        runtime.select_and_reserve(
            &authenticated,
            "gpt-test",
            &[WireApi::Responses],
            &tried,
            (None, None),
            100,
        )
    };
    let (first, first_lease) = select().await.unwrap();
    let (second, second_lease) = select().await.unwrap();
    assert_eq!(first.candidate_id, "source-a");
    assert_eq!(second.candidate_id, "source-b");

    let mut waiting = Box::pin(select());
    assert!(futures_util::poll!(&mut waiting).is_pending());
    drop(first_lease);
    let (released, released_lease) = tokio::time::timeout(Duration::from_millis(500), waiting)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(released.candidate_id, "source-a");

    let mut waiting = Box::pin(select());
    assert!(futures_util::poll!(&mut waiting).is_pending());
    policy.members[1].max_concurrency = 2;
    assert!(runtime.set_pool_routing_policy(policy.clone(), 0).is_err());
    assert_eq!(runtime.request_dispatch_budget(), 2);
    assert!(futures_util::poll!(&mut waiting).is_pending());
    runtime.set_pool_routing_policy(policy, 6).unwrap();
    assert_eq!(runtime.request_dispatch_budget(), 6);
    let (expanded, expanded_lease) = tokio::time::timeout(Duration::from_millis(500), waiting)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(expanded.candidate_id, "source-b");

    let mut waiting = Box::pin(select());
    assert!(futures_util::poll!(&mut waiting).is_pending());
    assert!(runtime.update_key_scope(
        "key-1",
        CandidateScope {
            source_ids: Some(Default::default()),
            account_ids: Some(Default::default()),
            ..Default::default()
        }
    ));
    assert!(
        tokio::time::timeout(Duration::from_millis(500), waiting)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        runtime
            .candidate_runtime_order()
            .iter()
            .map(|candidate| candidate.active_request_count)
            .sum::<u32>(),
        3
    );
    drop((second_lease, released_lease, expanded_lease));
    assert!(
        runtime
            .candidate_runtime_order()
            .iter()
            .all(|candidate| candidate.active_request_count == 0)
    );
}
#[tokio::test]
async fn recovery_probe_waits_for_its_owner_and_snapshots_match_activity_versions() {
    let runtime = quota_runtime(QuotaSnapshot::default());
    let key = runtime.authenticated_key(&runtime.keys[0]);
    let tried = HashSet::new();
    let now = current_time_ms();
    let budget = crate::scheduler::rotation::SharedRequestBudget::for_incoming_request(3);
    let (_, failed) = runtime
        .select_and_reserve_route(
            AdmissionRoute::text(&key, "gpt-test", &[WireApi::Responses], &tried, None),
            None,
            now - 1_000,
            &budget,
        )
        .await
        .unwrap();
    failed.begin_rotation_dispatch().unwrap();
    failed.settle_rotation_transient(None, now - 1_000);
    drop(failed);
    let events = Arc::new(Mutex::new(Vec::new()));
    let captured = events.clone();
    runtime.set_activity_callback(move |event| captured.lock().unwrap().push(event));
    let select = || {
        runtime.select_and_reserve(
            &key,
            "gpt-test",
            &[WireApi::Responses],
            &tried,
            (None, None),
            now,
        )
    };
    let (_, probe) = select().await.unwrap();
    let mut waiting = Box::pin(select());
    assert!(futures_util::poll!(&mut waiting).is_pending());
    let snapshot = runtime.candidate_runtime_order();
    let event = events.lock().unwrap()[0].clone();
    assert_eq!(snapshot[0].activity_revision, event.revision);
    assert_eq!(snapshot[0].runtime_id, event.runtime_id);
    assert_eq!(event.member_key, "account:account-1");
    assert!(event.runtime_id > 0);
    drop(probe);
    let (_, next_probe) = tokio::time::timeout(Duration::from_millis(500), waiting)
        .await
        .unwrap()
        .unwrap();
    drop(next_probe);
    let rebuilt = quota_runtime(QuotaSnapshot::default());
    assert!(rebuilt.candidate_runtime_order()[0].runtime_id > event.runtime_id);
    assert_eq!(rebuilt.candidate_runtime_order()[0].activity_revision, 0);
}
#[tokio::test]
async fn source_activity_reports_its_physical_member_on_admission_and_release() {
    let mut configured =
        RuntimeSource::unrestricted(source("source-1", "synthetic-upstream", &["gpt-test"]));
    configured.protocol_config.capabilities = vec![ModelEndpointCapability {
        model_id: "gpt-test".into(),
        upstream_wire_api: WireApi::Messages,
        status: CapabilityStatus::Declared,
        origin: CapabilityOrigin::Catalog,
        checked_at_ms: 1,
        features: BTreeMap::new(),
        reasoning_efforts: Vec::new(),
        token_limits: Default::default(),
        service_tiers: None,
    }];
    let runtime = GatewayRuntime::from_pool(
        vec![configured],
        vec![RuntimeLocalKey::unrestricted(key("key-1", "local-secret"))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let events = captured.clone();
    runtime.set_activity_callback(move |event| events.lock().unwrap().push(event));
    let authenticated = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    let (selection, lease) = runtime
        .select_and_reserve(
            &authenticated,
            "gpt-test",
            &[WireApi::Messages],
            &HashSet::new(),
            (None, None),
            current_time_ms(),
        )
        .await
        .unwrap();
    assert_eq!(selection.candidate_id, "source-1");
    assert_eq!(
        runtime.active_member_keys(current_time_ms(), 0),
        BTreeSet::from(["source:source-1".into()])
    );
    lease.begin_rotation_dispatch().unwrap();
    drop(lease);
    assert!(runtime.active_member_keys(current_time_ms(), 0).is_empty());
    assert_eq!(
        runtime.active_member_keys(current_time_ms(), 600_000),
        BTreeSet::from(["source:source-1".into()])
    );
    assert!(
        runtime
            .active_member_keys(current_time_ms() + 600_000, 600_000)
            .is_empty()
    );
    let events = captured.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert!(
        events
            .iter()
            .all(|event| event.candidate_id == selection.candidate_id
                && event.member_key == "source:source-1")
    );
    assert!(events[0].in_flight > 0);
    assert_eq!(events[1].in_flight, 0);
}
#[test]
fn chatgpt_team_breaker_blocks_siblings_and_deduplicates() {
    let first = quota_account(QuotaSnapshot::default());
    let mut sibling = first.clone();
    sibling.id = "account-2".to_string();
    sibling.chatgpt_account_id = "team-1".to_string();
    let mut first = first;
    first.chatgpt_account_id = "team-1".to_string();
    let runtime = GatewayRuntime::from_mixed_pool(
        Vec::new(),
        vec![first, sibling],
        vec![RuntimeMixedLocalKey {
            key: key("key-1", "local-secret"),
            enabled: true,
            source_ids: None,
            account_ids: None,
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
            model_prefix: None,
            wire_apis: None,
        }],
        RuntimeChatGptAuth {
            token_authority: Arc::new(TokenAuthority::new(1).unwrap()),
            refresh_adapter: Arc::new(NeverRefresh),
            persistence_adapter: Arc::new(NoopPersistence),
            refresh_skew_ms: 60_000,
            agent_identities: HashMap::new(),
        },
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();

    let persisted = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let capture = persisted.clone();
    runtime.set_chatgpt_team_breaker_callback(move |ids| {
        capture.lock().unwrap().push(ids);
    });

    assert!(runtime.trip_chatgpt_team_breaker("account-1", 1_000));
    let snapshots = runtime
        .candidate_runtime_order()
        .into_iter()
        .map(|snapshot| (snapshot.candidate_id, snapshot.available))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(snapshots.get("account-1"), Some(&true));
    assert_eq!(snapshots.get("account-2"), Some(&false));
    assert_eq!(
        persisted.lock().unwrap().as_slice(),
        &[vec!["account-2".to_string()]]
    );
    assert!(!runtime.trip_chatgpt_team_breaker("account-1", 2_000));
}
#[test]
fn passive_quota_debounces_regular_changes_but_persists_exhaustion_and_recovery_immediately() {
    let runtime = quota_runtime(QuotaSnapshot::default());
    let observe = |headers: &reqwest::header::HeaderMap, at_ms| {
        runtime.observe_codex_quota_headers(
            "account-1",
            Some(1),
            Some(&usage_revision(&runtime)),
            reqwest::StatusCode::OK,
            headers,
            at_ms,
        )
    };
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        "x-codex-primary-reset-after-seconds",
        HeaderValue::from_static("1"),
    );
    headers.insert(
        "x-codex-primary-used-percent",
        HeaderValue::from_static("60"),
    );
    assert!(observe(&headers, 500));
    assert!(!observe(&headers, 500));
    assert!(
        runtime
            .take_passive_quota_snapshot("account-1", 500)
            .is_none()
    );

    headers.insert(
        "x-codex-primary-used-percent",
        HeaderValue::from_static("100"),
    );
    assert!(observe(&headers, 1_000));
    let exhausted = runtime
        .take_passive_quota_snapshot("account-1", 1_000)
        .unwrap();
    assert!(exhausted.limit_reached);
    assert_eq!(
        CandidateQuota::from_snapshot(&exhausted, 1_000, QUOTA_STALE_AFTER_MS),
        CandidateQuota::Exhausted
    );

    headers.insert(
        "x-codex-primary-used-percent",
        HeaderValue::from_static("5"),
    );
    headers.insert(
        "x-codex-primary-reset-after-seconds",
        HeaderValue::from_static("600"),
    );

    assert!(observe(&headers, 3_000));
    let persisted = runtime
        .take_passive_quota_snapshot("account-1", 3_000)
        .unwrap();

    assert!(!persisted.limit_reached);
    assert_ne!(
        CandidateQuota::from_snapshot(&persisted, 3_000, QUOTA_STALE_AFTER_MS),
        CandidateQuota::Exhausted
    );
    assert!(
        runtime
            .take_passive_quota_snapshot("account-1", 3_001)
            .is_none()
    );
}

#[tokio::test]
async fn image_http_responses_cannot_overwrite_the_text_quota_ledger() {
    let runtime = quota_runtime(QuotaSnapshot::default());
    let _revision = usage_revision(&runtime);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = axum::Router::new().fallback(|| async {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            "x-codex-primary-used-percent",
            HeaderValue::from_static("100"),
        );
        headers.insert(
            "x-codex-primary-reset-after-seconds",
            HeaderValue::from_static("600"),
        );
        (headers, "{}")
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();
    let before = crate::poison::mutex(&runtime.account_state.passive_quotas)["account-1"]
        .snapshot
        .clone();
    for path in ["/v1/images/generations", "/v1/images/edits"] {
        let response = runtime
            .send_authorized_request(
                "account-1",
                client.get(format!("http://{address}{path}")),
                authorization::AuthorizationDispatch {
                    client_version: None,
                    identity_policy: AuthorizationIdentityPolicy::RelayCodex,
                    turn_scope: None,
                    budget: None,
                    lease: None,
                    usage_event: None,
                },
            )
            .await
            .unwrap();
        assert!(response.response.status().is_success());
        assert_eq!(
            crate::poison::mutex(&runtime.account_state.passive_quotas)["account-1"].snapshot,
            before
        );
    }
    runtime
        .send_authorized_request(
            "account-1",
            client.get(format!("http://{address}/v1/responses")),
            authorization::AuthorizationDispatch {
                client_version: None,
                identity_policy: AuthorizationIdentityPolicy::RelayCodex,
                turn_scope: None,
                budget: None,
                lease: None,
                usage_event: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        crate::poison::mutex(&runtime.account_state.passive_quotas)["account-1"]
            .snapshot
            .primary
            .as_ref()
            .unwrap()
            .available_basis_points,
        Some(0),
    );
    server.abort();
}

#[test]
fn runtime_build_and_refresh_only_time_the_fresh_blocking_windows() {
    use crate::quota::{QuotaWindow, QuotaWindowKind};

    let now = current_time_ms();
    let reset = now + 60_000;
    let window = |kind, observed_at_ms, reset_at_ms| QuotaWindow {
        kind,
        provider_cycle_id: None,
        window_start_ms: None,
        available_basis_points: Some(0),
        explicitly_full: None,
        reset_at_ms,
        window_minutes: None,
        observed_at_ms,
        full_transition_fingerprint: None,
        exhaustion_transition_fingerprint: None,
    };
    for other_at in [now - QUOTA_STALE_AFTER_MS - 1, now + 60_000] {
        for other_reset in [None, Some(now + 86_400_000)] {
            let snapshot = QuotaSnapshot {
                primary: Some(window(QuotaWindowKind::Primary, now, Some(reset))),
                secondary: Some(window(QuotaWindowKind::Secondary, other_at, other_reset)),
                updated_at_ms: Some(now),
                ..Default::default()
            };
            let mut account = quota_account(snapshot.clone());
            account.quota = CandidateQuota::from_snapshot(&snapshot, now, QUOTA_STALE_AFTER_MS);
            let runtime = account_runtime(account, None);
            for refresh in [false, true] {
                if refresh {
                    assert!(runtime.sync_account_quota_snapshot("account-1", &snapshot, now));
                }
                let scheduler = runtime.lock_scheduler();
                let status = &scheduler.runtime_order(now)[0];
                assert!(!status.available && status.quota_wait);
                assert_eq!(status.next_retry_at_ms, Some(reset));
                let account = scheduler.candidate("account-1").unwrap();
                assert_eq!(account.quota_updated_at_ms, Some(now));
            }
        }
    }
}

#[test]
fn runtime_build_and_refresh_publish_the_same_confirmed_credits() {
    let now_ms = 1_000;
    for (available, unlimited) in [(false, false), (false, true), (true, false), (true, true)] {
        let snapshot = QuotaSnapshot {
            available_credits_micro_units: Some(200),
            provider_credits_available: available,
            provider_credits_unlimited: unlimited,
            provider_credits_observed_at_ms: Some(now_ms),
            updated_at_ms: Some(now_ms),
            ..Default::default()
        };
        let runtime = quota_runtime(snapshot.clone());
        for refresh in [false, true] {
            if refresh {
                assert!(runtime.sync_account_quota_snapshot("account-1", &snapshot, now_ms));
            }
            let scheduler = runtime.lock_scheduler();
            let candidate = scheduler.candidate("account-1").unwrap();
            assert_eq!(
                candidate.provider_credits_micro_units,
                available.then_some(200)
            );
            assert_eq!(candidate.provider_credits_unlimited, available && unlimited);
            let member = &scheduler.runtime_order(now_ms)[0];
            let headroom = member.resource_headroom.as_ref().unwrap();
            assert_eq!(
                headroom.provider_credits_micro_units,
                (available && !unlimited).then_some(200)
            );
            assert_eq!(headroom.provider_credits_unlimited, available && unlimited);
        }
    }
}

#[test]
fn refreshed_quota_snapshot_replaces_passive_state_before_header_merges() {
    let initial = QuotaSnapshot {
        available_credits_micro_units: Some(100),
        provider_credits_observed_at_ms: Some(1_000),
        provider_credits_available: true,
        updated_at_ms: Some(1_000),
        ..QuotaSnapshot::default()
    };
    let runtime = quota_runtime(initial);
    let refreshed = QuotaSnapshot {
        available_credits_micro_units: Some(200),
        provider_credits_observed_at_ms: Some(2_000),
        provider_credits_available: true,
        updated_at_ms: Some(2_000),
        ..QuotaSnapshot::default()
    };

    assert!(runtime.sync_account_quota_snapshot("account-1", &refreshed, 2_000));

    // Response headers do not carry the provider credit ledger. They must be
    // merged into the refreshed snapshot rather than the pre-refresh one.
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        "x-codex-primary-used-percent",
        reqwest::header::HeaderValue::from_static("10"),
    );
    assert!(runtime.observe_codex_quota_headers(
        "account-1",
        Some(1),
        Some(&usage_revision(&runtime)),
        reqwest::StatusCode::OK,
        &headers,
        3_000,
    ));

    let merged = runtime
        .take_passive_quota_snapshot("account-1", 8_000)
        .expect("header merge should become persistable");
    assert_eq!(merged.available_credits_micro_units, Some(200));
    assert!(merged.provider_credits_available);
    assert_eq!(merged.provider_credits_observed_at_ms, Some(2_000));
    let scheduler = runtime.lock_scheduler();
    let candidate = scheduler.candidate("account-1").unwrap();
    assert_eq!(candidate.quota_updated_at_ms, Some(3_000));
    assert_eq!(candidate.provider_credits_observed_at_ms, Some(2_000));
}

#[test]
fn passive_windows_keep_admission_and_visible_headroom_in_sync() {
    let runtime = quota_runtime(QuotaSnapshot::default());
    let scope = CandidateScope::default();
    let tried = HashSet::new();
    let now = current_time_ms().saturating_sub(100);
    for (offset, (primary, secondary, reset_seconds, remaining)) in [
        (20, 40, 600, Some(6_000)),
        (20, 95, 600, Some(500)),
        (100, 40, 600, None),
        // A larger remainder cannot reopen the same exhausted provider cycle.
        (35, 40, 600, None),
        (35, 40, 7_200, Some(6_000)),
    ]
    .into_iter()
    .enumerate()
    {
        let observed = now + u64::try_from(offset).unwrap();
        let mut headers = reqwest::header::HeaderMap::new();
        for (name, value) in [
            ("x-codex-primary-used-percent", primary),
            ("x-codex-secondary-used-percent", secondary),
            ("x-codex-primary-reset-after-seconds", reset_seconds),
            ("x-codex-secondary-reset-after-seconds", reset_seconds),
        ] {
            headers.insert(name, value.to_string().parse().unwrap());
        }
        assert!(runtime.observe_codex_quota_headers(
            "account-1",
            Some(1),
            Some(&usage_revision(&runtime)),
            reqwest::StatusCode::OK,
            &headers,
            observed,
        ));
        let snapshots = runtime.candidate_runtime_order();
        let snapshot = snapshots
            .iter()
            .find(|member| member.candidate_id == "account-1")
            .unwrap();
        let displayed = snapshot
            .resource_headroom
            .as_ref()
            .and_then(|headroom| headroom.quota_remaining_basis_points);
        assert_eq!(displayed, remaining);
        assert_eq!(snapshot.available, remaining.is_some());
        let selected = runtime.lock_scheduler().select(crate::SelectionRequest {
            model: "gpt-test",
            allowed_protocols: &[WireApi::Responses],
            scope: &scope,
            tried: &tried,
            response_affinity_key: None,
            prompt_affinity_key: None,
            now_ms: observed,
        });
        assert_eq!(selected.is_some(), remaining.is_some());
    }
}

#[test]
fn fresh_window_headers_do_not_revive_an_expired_credit_ledger() {
    let runtime = quota_runtime(QuotaSnapshot {
        limit_reached: true,
        provider_credits_available: true,
        available_credits_micro_units: Some(200_000_000),
        provider_credits_observed_at_ms: Some(1_000),
        updated_at_ms: Some(1_000),
        ..Default::default()
    });
    let now_ms = QUOTA_STALE_AFTER_MS + 2_000;
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        "x-codex-primary-used-percent",
        reqwest::header::HeaderValue::from_static("100"),
    );
    assert!(runtime.observe_codex_quota_headers(
        "account-1",
        Some(1),
        Some(&usage_revision(&runtime)),
        reqwest::StatusCode::OK,
        &headers,
        now_ms,
    ));
    let scheduler = runtime.lock_scheduler();
    let candidate = scheduler.candidate("account-1").unwrap();
    assert_eq!(candidate.quota, CandidateQuota::Exhausted);
    assert_eq!(candidate.provider_credits_observed_at_ms, Some(1_000));
    assert_eq!(candidate.provider_credits_micro_units, Some(200_000_000));
}

#[test]
fn complete_ledger_refresh_can_follow_newer_passive_windows_without_replacing_them() {
    let runtime = quota_runtime(QuotaSnapshot::default());
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        "x-codex-primary-used-percent",
        reqwest::header::HeaderValue::from_static("75"),
    );
    assert!(runtime.observe_codex_quota_headers(
        "account-1",
        Some(1),
        Some(&usage_revision(&runtime)),
        reqwest::StatusCode::OK,
        &headers,
        3_000
    ));
    assert!(runtime.sync_account_quota_snapshot(
        "account-1",
        &QuotaSnapshot {
            available_credits_micro_units: Some(200),
            provider_credits_available: true,
            provider_credits_observed_at_ms: Some(2_000),
            updated_at_ms: Some(2_000),
            ..Default::default()
        },
        4_000
    ));
    let merged = runtime
        .take_passive_quota_snapshot("account-1", 8_000)
        .unwrap();
    assert_eq!(merged.updated_at_ms, Some(3_000));
    assert_eq!(
        merged.primary.as_ref().unwrap().available_basis_points,
        Some(2_500)
    );
    assert_eq!(merged.available_credits_micro_units, Some(200));
    assert_eq!(merged.provider_credits_observed_at_ms, Some(2_000));
    assert_eq!(
        runtime
            .lock_scheduler()
            .candidate("account-1")
            .unwrap()
            .provider_credits_observed_at_ms,
        Some(2_000)
    );
}
#[test]
fn newer_secondary_refresh_preserves_and_persists_live_primary_exhaustion() {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert("x-codex-primary-used-percent", "10".parse().unwrap());
    let initial = crate::providers::chatgpt::merge_codex_quota_headers(
        &QuotaSnapshot::default(),
        &headers,
        1_000,
    )
    .unwrap();
    let runtime = quota_runtime(initial.clone());
    headers.insert("x-codex-primary-used-percent", "100".parse().unwrap());
    assert!(runtime.observe_codex_quota_headers(
        "account-1",
        Some(1),
        Some(&usage_revision(&runtime)),
        reqwest::StatusCode::OK,
        &headers,
        3_000,
    ));
    headers.clear();
    headers.insert("x-codex-secondary-used-percent", "40".parse().unwrap());
    let persisted_refresh =
        crate::providers::chatgpt::merge_codex_quota_headers(&initial, &headers, 4_000).unwrap();
    runtime.sync_account_quota_snapshot("account-1", &persisted_refresh, 4_000);
    assert_eq!(
        runtime
            .lock_scheduler()
            .candidate("account-1")
            .unwrap()
            .quota,
        CandidateQuota::Exhausted
    );
    let merged = runtime
        .take_passive_quota_snapshot("account-1", 4_000)
        .expect("unsaved exhaustion must keep its immediate persistence hint");
    assert_eq!(
        merged.primary.as_ref().unwrap().available_basis_points,
        Some(0)
    );
    assert_eq!(merged.primary.as_ref().unwrap().observed_at_ms, 3_000);
    assert_eq!(
        merged.secondary.as_ref().unwrap().available_basis_points,
        Some(6_000)
    );
    assert_eq!(merged.updated_at_ms, Some(4_000));
    assert!(
        runtime
            .take_passive_quota_snapshot("account-1", 4_001)
            .is_none()
    );
}

#[test]
fn same_clock_refresh_cannot_replace_dirty_passive_quota() {
    let runtime = quota_runtime(QuotaSnapshot::default());
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert("x-codex-primary-used-percent", "100".parse().unwrap());
    assert!(runtime.observe_codex_quota_headers(
        "account-1",
        Some(1),
        Some(&usage_revision(&runtime)),
        reqwest::StatusCode::OK,
        &headers,
        3_000,
    ));
    headers.insert("x-codex-primary-used-percent", "10".parse().unwrap());
    let conflicting = crate::providers::chatgpt::merge_codex_quota_headers(
        &QuotaSnapshot::default(),
        &headers,
        3_000,
    )
    .unwrap();
    runtime.sync_account_quota_snapshot("account-1", &conflicting, 3_001);
    let merged = runtime
        .take_passive_quota_snapshot("account-1", 3_001)
        .unwrap();
    assert!(merged.limit_reached);
    assert_eq!(
        merged.primary.as_ref().unwrap().available_basis_points,
        Some(0)
    );
    assert_eq!(merged.updated_at_ms, Some(3_000));
}

#[test]
fn quota_429_does_not_turn_a_slot_into_permanent_exhaustion() {
    let runtime = quota_runtime(QuotaSnapshot::default());
    let _ = runtime.apply_usage_event(
        &UsageEvent {
            request_id: "request".into(),
            attempt: 1,
            local_key_id: "key-1".into(),
            source_id: "openai-codex".into(),
            candidate_id: Some("account-1".into()),
            account_id: Some("account-1".into()),
            account_token_generation: Some(1),
            account_token_revision: Some(usage_revision(&runtime)),
            client_context_id: None,
            routing: None,
            requested_model: Some("gpt-test".into()),
            resolved_model: Some("gpt-test".into()),
            requested_reasoning_effort: None,
            effective_reasoning_effort: None,
            wire_api: WireApi::Responses,
            transport: crate::UsageTransport::Http,
            service_tier: DefaultServiceTier::Standard,
            applied_service_tier: None,
            success: false,
            http_status: reqwest::StatusCode::TOO_MANY_REQUESTS.as_u16(),
            error_category: Some("upstream_quota_exhausted".into()),
            tool_use: ToolUseDiagnostics::default(),
            cooldown_scope: Some("*".into()),
            retry_at_ms: Some(2_000),
            consecutive_failures: Some(1),
            latency_ms: 1,
            ttft_ms: None,
            generation_ms: None,
            input_tokens: None,
            cached_input_tokens: None,
            cache_write_input_tokens: None,
            cache_write_ttl: None,
            reasoning_tokens: None,
            output_tokens: None,
            total_tokens: None,
            upstream_error: None,
            quota_snapshot: None,
            image_usage: None,
        },
        1_000,
    );

    let snapshot = runtime
        .candidate_runtime_order()
        .into_iter()
        .find(|candidate| candidate.candidate_id == "account-1")
        .unwrap();
    assert!(snapshot.available);
}

#[test]
fn reported_quota_exhaustion_zeroes_an_open_primary_window_without_inventing_a_limit() {
    use crate::quota::{QuotaWindow, QuotaWindowKind};

    let observed_at_ms = crate::unix_time_ms();
    let window = |kind, available| QuotaWindow {
        kind,
        provider_cycle_id: None,
        window_start_ms: None,
        available_basis_points: Some(available),
        explicitly_full: None,
        reset_at_ms: Some(observed_at_ms.saturating_add(60_000)),
        window_minutes: Some(300),
        observed_at_ms,
        full_transition_fingerprint: None,
        exhaustion_transition_fingerprint: None,
    };
    let runtime = quota_runtime(QuotaSnapshot {
        primary: Some(window(QuotaWindowKind::Primary, 900)),
        secondary: Some(window(QuotaWindowKind::Secondary, 2_900)),
        updated_at_ms: Some(observed_at_ms),
        ..QuotaSnapshot::default()
    });
    let persisted = runtime.apply_usage_event(
        &UsageEvent {
            request_id: "request".into(),
            attempt: 1,
            local_key_id: "key-1".into(),
            source_id: "openai-codex".into(),
            candidate_id: Some("account-1".into()),
            account_id: Some("account-1".into()),
            account_token_generation: Some(1),
            account_token_revision: Some(usage_revision(&runtime)),
            client_context_id: None,
            routing: None,
            requested_model: Some("gpt-test".into()),
            resolved_model: Some("gpt-test".into()),
            requested_reasoning_effort: None,
            effective_reasoning_effort: None,
            wire_api: WireApi::Responses,
            transport: crate::UsageTransport::Http,
            service_tier: DefaultServiceTier::Standard,
            applied_service_tier: None,
            success: false,
            http_status: reqwest::StatusCode::FORBIDDEN.as_u16(),
            error_category: Some("upstream_quota_exhausted".into()),
            tool_use: ToolUseDiagnostics::default(),
            cooldown_scope: Some("*".into()),
            retry_at_ms: Some(observed_at_ms.saturating_add(1_000)),
            consecutive_failures: Some(1),
            latency_ms: 1,
            ttft_ms: None,
            generation_ms: None,
            input_tokens: None,
            cached_input_tokens: None,
            cache_write_input_tokens: None,
            cache_write_ttl: None,
            reasoning_tokens: None,
            output_tokens: None,
            total_tokens: None,
            upstream_error: None,
            quota_snapshot: None,
            image_usage: None,
        },
        observed_at_ms,
    );

    let persisted = persisted.expect("reported primary exhaustion should persist immediately");
    assert_eq!(
        persisted.primary.as_ref().unwrap().available_basis_points,
        Some(0)
    );
    assert_eq!(
        persisted.secondary.as_ref().unwrap().available_basis_points,
        Some(2_900)
    );
    assert!(!persisted.limit_reached);
    assert_eq!(
        CandidateQuota::from_snapshot(&persisted, observed_at_ms, QUOTA_STALE_AFTER_MS),
        CandidateQuota::Exhausted
    );
    let snapshot = runtime
        .candidate_runtime_order()
        .into_iter()
        .find(|candidate| candidate.candidate_id == "account-1")
        .unwrap();
    assert!(!snapshot.available);
}
