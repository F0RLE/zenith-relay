use super::*;
use crate::ModelContextPolicy;

#[path = "policy/source_updates.rs"]
mod source_updates;

#[test]
fn startup_and_live_updates_use_the_same_model_policy() {
    let options = GatewayRuntimeOptions {
        hidden_models: vec![" MODEL-C ".into(), "".into()],
        model_reasoning_allowed_levels: BTreeMap::from([(
            " MODEL-A ".into(),
            vec![" HIGH ".into(), "high".into()],
        )]),
        model_context_policies: BTreeMap::from([(
            " MODEL-A ".into(),
            ModelContextPolicy::Extended,
        )]),
        model_service_tier_overrides: BTreeMap::from([(
            " MODEL-A ".into(),
            DefaultServiceTier::Fast,
        )]),
        model_display_order: vec![" model-b ".into(), "MODEL-B".into(), "model-a".into()],
        ..Default::default()
    };
    let build = |options| {
        GatewayRuntime::from_pool(
            vec![RuntimeSource::unrestricted(source(
                "source-1",
                "synthetic-upstream",
                &["model-a", "model-b", "model-c"],
            ))],
            vec![RuntimeLocalKey::unrestricted(key(
                "key-1",
                "synthetic-local",
            ))],
            options,
            Arc::new(|_| {}),
        )
        .unwrap()
    };
    let startup = build(options.clone());
    let live = build(GatewayRuntimeOptions::default());
    live.set_hidden_models(options.hidden_models);
    live.set_model_reasoning_allowed_levels(options.model_reasoning_allowed_levels)
        .unwrap();
    live.set_model_context_policies(options.model_context_policies)
        .unwrap();
    live.set_model_service_tier_overrides(options.model_service_tier_overrides)
        .unwrap();
    live.set_model_display_order(options.model_display_order);

    for runtime in [&startup, &live] {
        assert_eq!(
            runtime.visible_models_for_secret("synthetic-local", &[WireApi::Responses], 1_000),
            ["model-b", "model-a"]
        );
        let policies = &runtime.model_state;
        assert_eq!(
            *crate::poison::mutex(&policies.reasoning_allowed_levels),
            BTreeMap::from([("model-a".into(), vec!["high".into()])])
        );
        assert_eq!(
            *crate::poison::mutex(&policies.context_policies),
            BTreeMap::from([("model-a".into(), ModelContextPolicy::Extended)])
        );
        assert_eq!(
            *crate::poison::mutex(&policies.service_tier_overrides),
            BTreeMap::from([("model-a".into(), DefaultServiceTier::Fast)])
        );
    }
}

#[test]
fn hidden_models_do_not_expand_a_keys_closed_model_allow_list() {
    let mut runtime = GatewayRuntime::from_pool(
        vec![
            RuntimeSource::unrestricted(source("hidden", "synthetic-a", &["model-a"])),
            RuntimeSource::unrestricted(source("allowed", "synthetic-b", &["model-b"])),
            RuntimeSource::unrestricted(source("denied", "synthetic-c", &["model-c"])),
        ],
        vec![RuntimeLocalKey::unrestricted(key(
            "key-1",
            "synthetic-local",
        ))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    runtime.keys[0].model_rules.allowed = BTreeSet::from(["model-b".into()]);
    runtime.set_hidden_models(vec!["model-a".into()]);
    let order = runtime.candidate_runtime_order_for_key("key-1");
    for candidate in &order {
        assert_eq!(candidate.available, candidate.candidate_id == "allowed");
        assert_eq!(
            candidate.next_for_new_request,
            candidate.candidate_id == "allowed"
        );
    }
    assert_eq!(
        runtime.visible_models_for_secret(
            "synthetic-local",
            &[WireApi::Responses],
            current_time_ms()
        ),
        vec!["model-b"]
    );
    runtime.set_hidden_models(vec!["model-b".into()]);
    assert!(
        runtime
            .candidate_runtime_order_for_key("key-1")
            .iter()
            .all(|candidate| !candidate.available)
    );
}

#[tokio::test]
async fn runtime_preview_excludes_hidden_routes_without_hiding_active_work() {
    let runtime = GatewayRuntime::from_pool(
        vec![
            RuntimeSource::unrestricted(source("visible", "synthetic-a", &["model-a"])),
            RuntimeSource::unrestricted(source("hidden", "synthetic-b", &["model-b"])),
        ],
        vec![RuntimeLocalKey::unrestricted(key(
            "key-1",
            "synthetic-local",
        ))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    let key = runtime.authenticated_key(&runtime.keys[0]);
    let (_, lease) = runtime
        .select_and_reserve(
            &key,
            "model-b",
            &[WireApi::Responses],
            &HashSet::new(),
            (None, None),
            current_time_ms(),
        )
        .await
        .unwrap();
    runtime.set_hidden_models(vec!["MODEL-B".into()]);
    for order in [
        runtime.candidate_runtime_order(),
        runtime.candidate_runtime_order_for_key("key-1"),
    ] {
        let hidden = order
            .iter()
            .find(|candidate| candidate.candidate_id == "hidden")
            .unwrap();
        let visible = order
            .iter()
            .find(|candidate| candidate.candidate_id == "visible")
            .unwrap();
        assert!(!hidden.available);
        assert_eq!(hidden.active_request_count, 1);
        assert!(!hidden.next_for_new_request);
        assert_eq!(hidden.selection_rank, None);
        assert!(visible.available);
        assert!(visible.next_for_new_request);
        assert_eq!(visible.selection_rank, Some(0));
    }
    drop(lease);
    runtime.set_hidden_models(Vec::new());
    assert!(
        runtime
            .candidate_runtime_order_for_key("key-1")
            .iter()
            .all(|candidate| candidate.available)
    );
}

#[test]
fn model_policy_updates_keep_scheduler_and_continuation_owners_in_place() {
    use crate::model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle};

    let reference = ModelMetadataCatalogHandle::new(ModelMetadataCatalog::empty());
    let reference_snapshot = reference.snapshot();
    let runtime = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(source(
            "source-1",
            "synthetic-upstream-key",
            &["model-a", "model-b"],
        ))],
        vec![RuntimeLocalKey::unrestricted(key(
            "key-1",
            "synthetic-local-key",
        ))],
        GatewayRuntimeOptions {
            model_metadata_catalog: Some(reference),
            ..GatewayRuntimeOptions::default()
        },
        Arc::new(|_| {}),
    )
    .unwrap();
    let scheduler = runtime.scheduler.clone();
    let visibility = runtime.model_state.hidden_models.clone();
    let continuations = runtime.continuation_state.clone();
    let catalog_callback =
        crate::poison::mutex(&runtime.provider_metadata.catalog_hint_callback).clone();
    let team_callback = runtime.account_state.team_breaker_callback.clone();
    let native_card = serde_json::json!({"slug":"model-a","context_window":8192});
    runtime
        .set_official_codex_ultra_models(BTreeMap::from([("model-a".into(), native_card.clone())]));

    runtime.set_model_display_order(vec!["model-b".into(), "model-a".into()]);
    runtime.set_hidden_models(vec!["MODEL-B".into()]);
    assert!(crate::poison::read(&visibility).contains("model-b"));
    assert_eq!(
        runtime.visible_models_for_secret(
            "synthetic-local-key",
            &[WireApi::Responses],
            current_time_ms(),
        ),
        vec!["model-a"]
    );
    runtime.set_hidden_models(Vec::new());
    assert_eq!(
        runtime.visible_models_for_secret(
            "synthetic-local-key",
            &[WireApi::Responses],
            current_time_ms(),
        ),
        vec!["model-b", "model-a"]
    );
    assert!(Arc::ptr_eq(&scheduler, &runtime.scheduler));
    assert!(Arc::ptr_eq(&visibility, &runtime.model_state.hidden_models));
    assert!(Arc::ptr_eq(
        &reference_snapshot,
        &runtime
            .provider_metadata
            .reference_catalog
            .as_ref()
            .unwrap()
            .snapshot()
    ));
    assert!(Arc::ptr_eq(
        &catalog_callback,
        &crate::poison::mutex(&runtime.provider_metadata.catalog_hint_callback)
    ));
    assert!(Arc::ptr_eq(
        &team_callback,
        &runtime.account_state.team_breaker_callback
    ));
    assert_eq!(
        runtime.official_codex_ultra_model("model-a"),
        Some(native_card)
    );
    assert!(Arc::ptr_eq(
        &continuations.adapters,
        &runtime.continuation_state.adapters
    ));
    assert!(Arc::ptr_eq(
        &continuations.native_responses,
        &runtime.continuation_state.native_responses
    ));
    assert!(Arc::ptr_eq(
        &continuations.routes,
        &runtime.continuation_state.routes
    ));
    assert!(Arc::ptr_eq(
        &continuations.agent_messages,
        &runtime.continuation_state.agent_messages
    ));
}

#[test]
fn runtime_updates_service_tier_and_removes_candidates_in_place() {
    let runtime = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(source(
            "source-1",
            "upstream-secret",
            &["gpt-test"],
        ))],
        vec![RuntimeLocalKey::unrestricted(key("key-1", "local-secret"))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();

    assert_eq!(runtime.default_service_tier(), DefaultServiceTier::Standard);
    runtime.set_default_service_tier(DefaultServiceTier::Fast);
    assert_eq!(runtime.default_service_tier(), DefaultServiceTier::Fast);
    assert!(runtime.remove_candidate("source-1"));
    assert!(runtime.candidate_runtime_order().is_empty());
}

#[tokio::test]
async fn late_settings_or_model_refresh_cannot_reenroll_a_removed_member() {
    let source_runtime = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(source(
            "source-1",
            "synthetic-upstream",
            &["gpt-test"],
        ))],
        vec![RuntimeLocalKey::unrestricted(key(
            "key-1",
            "synthetic-local",
        ))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    for (runtime, id) in [
        (source_runtime, "source-1"),
        (quota_runtime(QuotaSnapshot::default()), "account-1"),
    ] {
        let (_, lease) = runtime
            .select_and_reserve(
                &runtime.authenticated_key(&runtime.keys[0]),
                "gpt-test",
                &[WireApi::Responses],
                &HashSet::new(),
                (None, None),
                current_time_ms(),
            )
            .await
            .unwrap();
        lease.begin_rotation_http_dispatch().unwrap();
        assert!(runtime.remove_candidate(id));
        let policy = RuntimeCandidatePolicy {
            enabled: true,
            draining: false,
            priority: 0,
            weight: 1,
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
        };
        if id == "source-1" {
            assert!(!runtime.update_source_policy(id, policy, 0));
        } else {
            assert!(!runtime.update_account_models(id, &["late-model".into()]));
            assert!(!runtime.update_account_policy(id, policy));
        }
        let pending = runtime.lock_scheduler().candidate(id).cloned().unwrap();
        assert!(pending.draining && !pending.enabled);
        assert!(!pending.models.contains("late-model"));
        lease.settle_rotation_success(current_time_ms());
        assert!(runtime.lock_scheduler().candidate(id).is_none());
    }
}

#[test]
fn service_tier_storage_values_keep_fast_aliases_compatible() {
    assert_eq!(DefaultServiceTier::Standard.as_str(), "standard");
    assert_eq!(DefaultServiceTier::Fast.as_str(), "fast");
    assert_eq!(
        DefaultServiceTier::from_storage_value("priority"),
        DefaultServiceTier::Fast
    );
    assert_eq!(
        DefaultServiceTier::from_storage_value("unknown"),
        DefaultServiceTier::Standard
    );
}
#[test]
fn runtime_updates_source_policy_without_rebuilding_candidate_state() {
    let runtime = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(source(
            "source-1",
            "upstream-secret",
            &["model-a", "model-b"],
        ))],
        vec![RuntimeLocalKey::unrestricted(key("key-1", "local-secret"))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    let retry_at = current_time_ms() + 60_000;
    runtime.set_candidate_cooldown("source-1", "model-a", retry_at);

    assert!(runtime.update_source_policy(
        "source-1",
        RuntimeCandidatePolicy {
            enabled: true,
            draining: false,
            priority: 7,
            weight: 3,
            allowed_models: vec!["model-b".into()],
            excluded_models: Vec::new(),
        },
        30,
    ));
    assert_eq!(
        runtime.visible_models_for_secret("local-secret", &[WireApi::Responses], current_time_ms()),
        vec!["model-b"]
    );
    let candidate = runtime
        .lock_scheduler()
        .candidate("source-1")
        .cloned()
        .unwrap();
    assert_eq!(candidate.priority, 7);
    assert_eq!(candidate.weight, 3);
    assert_eq!(candidate.cooldowns.get("model-a"), Some(&retry_at));
    assert_eq!(runtime.source_recovery_delay_ms("source-1"), Some(30_000));
}
#[test]
fn runtime_rejects_policy_updates_for_missing_candidates() {
    let runtime = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(source(
            "source-1",
            "upstream-secret",
            &["model-a"],
        ))],
        vec![RuntimeLocalKey::unrestricted(key("key-1", "local-secret"))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    let policy = RuntimeCandidatePolicy {
        enabled: true,
        draining: false,
        priority: 7,
        weight: 3,
        allowed_models: Vec::new(),
        excluded_models: Vec::new(),
    };

    assert!(!runtime.update_source_policies(&[
        RuntimeSourcePolicyUpdate {
            source_id: "source-1".into(),
            policy: policy.clone(),
            recovery_delay_seconds: 30,
        },
        RuntimeSourcePolicyUpdate {
            source_id: "missing".into(),
            policy: policy.clone(),
            recovery_delay_seconds: 30,
        },
    ]));
    assert_eq!(
        runtime
            .lock_scheduler()
            .candidate("source-1")
            .expect("source candidate")
            .priority,
        0
    );
    assert!(!runtime.update_account_policy("missing", policy));
}
#[test]
fn runtime_updates_key_scope_without_rebuild() {
    let runtime = GatewayRuntime::from_pool(
        vec![
            RuntimeSource::unrestricted(source("source-a", "a", &["model-a"])),
            RuntimeSource::unrestricted(source("source-b", "b", &["model-b"])),
        ],
        vec![RuntimeLocalKey {
            key: key("key-1", "local-secret"),
            enabled: true,
            source_ids: Some(vec!["source-a".into()]),
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
            model_prefix: None,
        }],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();

    assert_eq!(
        runtime.visible_models_for_secret("local-secret", &[WireApi::Responses], current_time_ms()),
        vec!["model-a"]
    );
    assert!(runtime.update_key_scope(
        "key-1",
        CandidateScope {
            source_ids: Some(std::iter::once("source-b".to_string()).collect()),
            account_ids: Some(Default::default()),
            model_rules: ModelRules::default(),
        },
    ));
    assert_eq!(
        runtime.visible_models_for_secret("local-secret", &[WireApi::Responses], current_time_ms()),
        vec!["model-b"]
    );
}
#[test]
fn active_pool_scope_uses_live_candidate_policy() {
    let runtime = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(source(
            "source-a",
            "upstream-secret",
            &["model-a"],
        ))],
        vec![RuntimeLocalKey::unrestricted(key("key-1", "local-secret"))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    let mut account = runtime
        .lock_scheduler()
        .candidate("source-a")
        .cloned()
        .unwrap();
    account.id = "account-a".into();
    account.kind = CandidateKind::OAuthAccount;
    account.source_id = "codex".into();
    account.account_id = Some("account-a".into());
    runtime.lock_scheduler().upsert(account);

    let source_ids = BTreeSet::from(["source-a".to_string()]);
    let account_ids = BTreeSet::from(["account-a".to_string()]);
    assert_eq!(
        runtime.active_pool_scope(&source_ids, &account_ids),
        CandidateScope {
            source_ids: Some(source_ids.clone()),
            account_ids: Some(account_ids.clone()),
            model_rules: ModelRules::default(),
        }
    );

    assert!(runtime.update_source_policy(
        "source-a",
        RuntimeCandidatePolicy {
            enabled: false,
            draining: false,
            priority: 0,
            weight: 1,
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
        },
        0,
    ));
    assert!(runtime.update_account_policy(
        "account-a",
        RuntimeCandidatePolicy {
            enabled: false,
            draining: false,
            priority: 0,
            weight: 1,
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
        },
    ));
    let scope = runtime.active_pool_scope(&source_ids, &account_ids);
    assert_eq!(scope.source_ids, Some(BTreeSet::new()));
    assert_eq!(scope.account_ids, Some(BTreeSet::new()));
}
#[test]
fn service_tier_normalization_preserves_valid_ids_for_model_policy() {
    let normalized = normalize_model_service_tier_overrides(BTreeMap::from([
        ("provider/gpt-5".to_string(), DefaultServiceTier::Fast),
        ("provider/claude-5".to_string(), DefaultServiceTier::Fast),
    ]))
    .unwrap();

    assert_eq!(
        normalized,
        BTreeMap::from([
            ("provider/gpt-5".to_string(), DefaultServiceTier::Fast),
            ("provider/claude-5".to_string(), DefaultServiceTier::Fast),
        ])
    );
}
#[test]
fn local_auth_returns_only_the_matching_redacted_key_policy() {
    let runtime = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(source(
            "source-1",
            "upstream-secret",
            &["gpt-test"],
        ))],
        vec![
            RuntimeLocalKey::unrestricted(key("key-1", "local-secret")),
            RuntimeLocalKey::unrestricted(key("key-2", "other-secret")),
        ],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();

    let authenticated = runtime
        .authenticate(Some(&HeaderValue::from_static("Bearer local-secret")))
        .unwrap();
    assert_eq!(authenticated.id, "key-1");
    assert!(
        runtime
            .authenticate(Some(&HeaderValue::from_static("Bearer upstream-secret")))
            .is_none()
    );
    assert!(!format!("{runtime:?}").contains("local-secret"));
    assert!(!format!("{runtime:?}").contains("upstream-secret"));
}
#[test]
fn explicit_empty_scope_cannot_start_a_gateway() {
    let error = GatewayRuntime::from_pool(
        vec![RuntimeSource::unrestricted(source(
            "source-a",
            "a",
            &["gpt-a"],
        ))],
        vec![RuntimeLocalKey {
            key: key("key", "secret"),
            enabled: true,
            source_ids: Some(Vec::new()),
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
            model_prefix: None,
        }],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap_err();
    assert!(error.to_string().contains("no enabled gateway credential"));
}
#[test]
fn transition_runtime_allows_an_explicitly_empty_scope() {
    let runtime = GatewayRuntime::build(
        vec![RuntimeSource::unrestricted(source(
            "source-a",
            "a",
            &["gpt-a"],
        ))],
        Vec::new(),
        vec![RuntimeMixedLocalKey {
            key: key("key", "secret"),
            enabled: true,
            source_ids: Some(Vec::new()),
            account_ids: None,
            allowed_models: Vec::new(),
            excluded_models: Vec::new(),
            model_prefix: None,
            wire_apis: None,
        }],
        None,
        ReachabilityRequirement::AllowUnroutable,
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();

    assert!(
        runtime
            .visible_models_for_secret("secret", &[WireApi::Responses], current_time_ms())
            .is_empty()
    );
}
