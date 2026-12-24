use super::model_policy::configured_pool_model_ids;
use super::*;
use crate::local_pool::models::ProviderSourceRecord;
use zenith_relay_core::protocol::complete_model_display_order;
use zenith_relay_core::{SourceProtocolBinding, WireApi};

fn source(id: &str, in_pool: bool, wire_api: WireApi) -> ProviderSourceRecord {
    ProviderSourceRecord {
        key_access: None,
        purchase_cost_micro_usd: None,
        id: id.into(),
        name: id.into(),
        enabled: true,
        in_pool,
        draining: false,
        base_url: "https://example.test/v1".into(),
        secret_ref: format!("source:{id}"),
        pricing_provider: None,
        proxy_id: None,
        official_provider_family: None,
        wire_api,
        protocol_config: Default::default(),
        protocol_bindings: Vec::new(),
        models: vec!["test-model".into()],
        allowed_models: Vec::new(),
        excluded_models: Vec::new(),
        priority: 0,
        weight: 1,
        recovery_delay_seconds: 0,
        model_price_overrides: Default::default(),
        detected_model_prices: Default::default(),
        last_used_at: None,
        last_test_at: None,
        last_test_status: None,
        last_error: None,
        catalog_issue: None,
    }
}

async fn check_routing_modes_with_inventory(stored_policy: bool) {
    use zenith_relay_core::PoolRoutingMode;

    let root = crate::files::test_temp_root("routing-edit");
    let state = DesktopState::open(root.join("relay")).unwrap();
    let codex_home = root.join("codex");
    {
        let mut store = state.store().unwrap();
        let first = source("first", true, WireApi::Responses);
        let mut second = source("second", true, WireApi::Messages);
        second.enabled = false;
        if stored_policy {
            let mut gateway = store.gateway().clone();
            let mut persisted_policy = gateway.pool_routing_for(
                &[source("removed", true, WireApi::Responses), first.clone()],
                &[],
            );
            persisted_policy.members[0].weight = 7;
            persisted_policy.members[0].max_concurrency = 2;
            gateway.pool_routing = Some(persisted_policy);
            store.replace_gateway(gateway).unwrap();
        }
        for record in [first, second, source("outside", false, WireApi::Responses)] {
            store.upsert_source(record).unwrap();
        }
    }

    for mode in [PoolRoutingMode::RoundRobin, PoolRoutingMode::Automatic] {
        let displayed = super::super::state::build_local_runtime_state(&state)
            .await
            .unwrap()
            .gateway
            .pool_routing
            .unwrap();
        assert_eq!(
            displayed
                .members
                .iter()
                .map(|member| member.id.as_str())
                .collect::<Vec<_>>(),
            ["first", "second"]
        );
        let mut updated_policy = displayed.clone();
        updated_policy.mode = mode;
        let input = || {
            serde_json::from_value(serde_json::json!({
                "poolRouting": updated_policy,
                "expectedPoolRouting": displayed,
                "maxRetryCandidates": 3,
                "defaultServiceTier": "standard",
                "cooldownAfterFailures": 0,
                "keepLastCandidateAvailable": true,
                "routingStrategy": "quota_highest",
                "subscriptionPlanOrder": ["not a valid\nplan"]
            }))
            .unwrap()
        };
        update_local_routing_at(input(), &state, &codex_home)
            .await
            .unwrap();
        let saved_gateway = state.store().unwrap().gateway().clone();
        assert_eq!(saved_gateway.pool_routing.as_ref(), Some(&updated_policy));
        assert_eq!(saved_gateway.max_retry_candidates, 3);
        let refreshed = super::super::state::build_local_runtime_state(&state)
            .await
            .unwrap();
        assert_eq!(
            refreshed.gateway.pool_routing.as_ref(),
            Some(&updated_policy)
        );
        // A real edit since the read must still conflict, without overwriting it.
        let error = update_local_routing_at(input(), &state, &codex_home)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
    }
    let saved = state
        .store()
        .unwrap()
        .gateway()
        .pool_routing
        .clone()
        .unwrap();
    assert_eq!(saved.members[0].weight, if stored_policy { 7 } else { 1 });
    assert_eq!(
        saved.members[0].max_concurrency,
        if stored_policy { 2 } else { 0 }
    );
    drop(state);
    let reopened = DesktopState::open(root.join("relay")).unwrap();
    assert_eq!(
        reopened.store().unwrap().gateway().pool_routing.as_ref(),
        Some(&saved)
    );
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn routing_intents_validate_conflicts_and_preserve_unrelated_settings() {
    let root = crate::files::test_temp_root("routing-intents");
    let state = DesktopState::open(root.join("relay")).unwrap();
    let codex_home = root.join("codex");
    let original = {
        let mut store = state.store().unwrap();
        store
            .upsert_source(source("first", true, WireApi::Responses))
            .unwrap();
        let mut gateway = store.gateway().clone();
        gateway.max_retry_candidates = 5;
        gateway.default_service_tier = DefaultServiceTier::Fast;
        store.replace_gateway(gateway).unwrap();
        store
            .gateway()
            .pool_routing_for(store.sources(), store.accounts())
    };
    let input = |expected: &zenith_relay_core::PoolRoutingPolicy, edits: serde_json::Value| {
        serde_json::from_value(
            serde_json::json!({ "expectedPoolRouting": expected, "poolRoutingEdits": edits }),
        )
        .unwrap()
    };
    let edits = serde_json::json!([
        { "type": "preset", "preset": "even" },
        { "type": "member", "member": "source:first", "field": "maxConcurrency", "value": 3 },
        { "type": "member", "member": "source:first", "field": "requestsPerMinute", "value": 27 }
    ]);
    update_local_routing_at(input(&original, edits.clone()), &state, &codex_home)
        .await
        .unwrap();
    let saved = state.store().unwrap().gateway().clone();
    let saved_policy = saved.pool_routing.unwrap();
    assert_eq!(
        saved_policy.mode,
        zenith_relay_core::PoolRoutingMode::RoundRobin
    );
    assert_eq!(saved_policy.members[0].max_concurrency, 3);
    assert_eq!(saved_policy.members[0].requests_per_minute, 27);
    assert_eq!(saved.max_retry_candidates, 5);
    assert_eq!(saved.default_service_tier, DefaultServiceTier::Fast);
    let error = update_local_routing_at(input(&original, edits), &state, &codex_home)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    let invalid = serde_json::json!([{ "type": "member", "member": "source:first", "field": "weight", "value": 101 }]);
    assert!(
        update_local_routing_at(input(&saved_policy, invalid), &state, &codex_home)
            .await
            .is_err()
    );
    assert_eq!(
        state.store().unwrap().gateway().pool_routing.as_ref(),
        Some(&saved_policy)
    );
    drop(state);
    let reopened = DesktopState::open(root.join("relay")).unwrap();
    assert_eq!(
        reopened.store().unwrap().gateway().pool_routing.as_ref(),
        Some(&saved_policy)
    );
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn routing_save_does_not_read_unrelated_source_secrets() {
    let root = crate::files::test_temp_root("routing-save");
    let state = DesktopState::open(root.join("relay")).unwrap();
    let mut outside = source("outside", false, WireApi::Responses);
    outside.secret_ref = "invalid secret reference".into();
    state.store().unwrap().upsert_source(outside).unwrap();
    assert!(matches!(
        state.snapshot_inputs().await,
        Err(error) if error.code == ErrorCode::InvalidState
    ));

    let input = serde_json::from_value(serde_json::json!({"maxRetryCandidates": 5})).unwrap();
    update_local_routing_at(input, &state, &root.join("codex"))
        .await
        .unwrap();
    assert_eq!(state.store().unwrap().gateway().max_retry_candidates, 5);

    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn routing_modes_save_from_an_unsaved_default_policy() {
    check_routing_modes_with_inventory(false).await;
}

#[tokio::test]
async fn routing_modes_save_after_members_join_or_leave() {
    check_routing_modes_with_inventory(true).await;
}

#[tokio::test]
async fn live_source_membership_uses_installed_routes_instead_of_reclassifying_models() {
    use crate::local_pool::{
        runtime::apply_local_gateway_key_scope,
        store::{gateway_keys::ManagedGatewayKey, secret_store},
    };
    use std::sync::Arc;
    use zenith_relay_core::{
        GatewayRuntime, GatewayRuntimeOptions, LocalGatewayKey, RuntimeLocalKey, RuntimeSource,
        SourceProtocolResolution,
        model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle},
    };

    let root = crate::files::test_temp_root("live-source-membership");
    let state = DesktopState::open(root.clone()).unwrap();
    let model = "claude-membership-test";
    let mut messages = source("messages", true, WireApi::Messages);
    messages.models = vec![model.into()];
    messages.protocol_config.endpoint_hint = Some(WireApi::Messages);
    messages
        .protocol_config
        .group_overrides
        .insert("other".into(), WireApi::Responses);
    let responses = source("responses", true, WireApi::Responses);
    let catalog = ModelMetadataCatalog::from_models_dev_json(
        r#"{"anthropic/claude-membership-test":{"name":"Membership Test","family":"claude"}}"#,
    )
    .unwrap();
    // With the current catalog the model falls into "other", whose override
    // conflicts with the Messages pin used by the installed runtime.
    let current_catalog = state.model_metadata_catalog();
    let has_saved_route = |record: &ProviderSourceRecord| {
        record
            .resolved_supports_any(Some(&current_catalog))
            .unwrap()
    };
    assert!(!has_saved_route(&messages));
    let saved_only = source("saved-only", false, WireApi::Responses);
    assert!(has_saved_route(&saved_only));

    let configured = [&messages, &responses]
        .into_iter()
        .map(|record| {
            let mut input = RuntimeSource::unrestricted(
                record.to_provider_source("synthetic-upstream".into(), None),
            );
            input.protocol_config = record.protocol_config.clone();
            input
        })
        .collect();
    let bind_scope = {
        let mut store = state.store().unwrap();
        store
            .replace_records(vec![messages, responses, saved_only], Vec::new())
            .unwrap();
        store.gateway().bind_scope
    };
    let loaded_keys = ManagedGatewayKey::for_bind_scope(bind_scope)
        .map(|kind| kind.ensure(&state).unwrap())
        .collect::<Vec<_>>();
    let runtime = Arc::new(
        GatewayRuntime::from_pool(
            configured,
            loaded_keys
                .iter()
                .map(|key| {
                    RuntimeLocalKey::unrestricted(LocalGatewayKey {
                        id: key.record.id.clone(),
                        secret: key.secret.clone(),
                    })
                })
                .collect(),
            GatewayRuntimeOptions {
                model_metadata_catalog: Some(ModelMetadataCatalogHandle::new(catalog)),
                ..Default::default()
            },
            Arc::new(|_| {}),
        )
        .unwrap(),
    );
    let secret = &loaded_keys[0].secret;
    let models = || runtime.visible_models_for_secret(secret, &[WireApi::Responses], 1);
    let visible = models();
    assert_eq!(visible.len(), 2);
    assert!(visible.iter().any(|id| id == model));
    state.gateway.start(runtime.clone(), 0).await.unwrap();

    {
        let _mutation = state.setup_guard().await;
        assert!(apply_local_gateway_key_scope(&state, &runtime).unwrap());
        assert_eq!(models(), visible);

        let input = |id: &str, in_pool| PoolMembershipInput {
            account_ids: Vec::new(),
            source_ids: vec![id.into()],
            in_pool,
        };
        for in_pool in [false, true] {
            let update = apply_local_pool_membership(input("messages", in_pool), &state)
                .await
                .unwrap();
            assert!(update.updated_in_place);
            if in_pool {
                assert_eq!(models(), visible);
            } else {
                assert_eq!(models(), ["test-model"]);
            }
        }
        assert!(matches!(
            apply_local_pool_membership(input("saved-only", true), &state).await,
            Err(error) if error.code == ErrorCode::Conflict
        ));
        assert!(!state.store().unwrap().source("saved-only").unwrap().in_pool);
        assert_eq!(models(), visible);
        assert!(Arc::ptr_eq(
            &runtime,
            &state.gateway.runtime().await.unwrap()
        ));
    }

    state.gateway.stop().await;
    for key in loaded_keys {
        secret_store::delete(&key.record.secret_ref).unwrap();
    }
    drop(runtime);
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn stopped_gateway_checks_saved_routes_before_changing_membership() {
    let root = crate::files::test_temp_root("offline-source-membership");
    let state = DesktopState::open(root.clone()).unwrap();
    let ready = source("ready", false, WireApi::Messages);
    let mut empty = source("empty", false, WireApi::Responses);
    empty.models.clear();
    state
        .store()
        .unwrap()
        .replace_records(vec![ready, empty], Vec::new())
        .unwrap();

    {
        let _mutation = state.setup_guard().await;
        let input = |ids: &[&str]| PoolMembershipInput {
            account_ids: Vec::new(),
            source_ids: ids.iter().map(|id| (*id).into()).collect(),
            in_pool: true,
        };
        assert!(matches!(
            apply_local_pool_membership(input(&["ready", "empty"]), &state).await,
            Err(error) if error.code == ErrorCode::Conflict
        ));
        assert!(!state.store().unwrap().source("ready").unwrap().in_pool);
        let update = apply_local_pool_membership(input(&["ready"]), &state)
            .await
            .unwrap();
        assert!(!update.updated_in_place);
        assert!(state.store().unwrap().source("ready").unwrap().in_pool);
        assert!(state.gateway.runtime().await.is_none());
    }
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn model_display_order_accepts_models_before_automatic_route_confirmation() {
    let mut source = source("automatic", true, WireApi::Responses);
    source.models = vec!["gpt-pending".into()];
    source.protocol_config = zenith_relay_core::SourceProtocolConfig::automatic(&source.base_url);

    let order = complete_model_display_order(
        configured_pool_model_ids(&[source], &[], false),
        &["gpt-pending".into()],
        &[],
    )
    .unwrap();

    assert_eq!(order, ["gpt-pending"]);
}

#[test]
fn pool_model_inventory_includes_ids_only_present_on_source_bindings() {
    let mut binding_only = source("binding-only", true, WireApi::Responses);
    binding_only.models.clear();
    binding_only.protocol_bindings = vec![SourceProtocolBinding::legacy(
        WireApi::Responses,
        &["binding-model".to_string()],
    )];

    let sources = [binding_only];
    let current = configured_pool_model_ids(&sources, &[], false).collect::<Vec<_>>();
    assert_eq!(current, ["binding-model"]);
}

#[test]
fn model_edits_keep_unavailable_members_and_prefer_discovered_account_inventory() {
    use crate::local_pool::accounts::{credentials::StoredCodexCredentials, records};
    use zenith_relay_core::{accounts::AccountAuthMode, protocol::canonical_pool_model_id};

    let credentials = StoredCodexCredentials::new(
        "account_model_inventory",
        "synthetic-access".into(),
        Some("synthetic-refresh".into()),
        None,
        None,
        1,
        0,
        None,
        Some("synthetic-account".into()),
        None,
        None,
        None,
        false,
    )
    .unwrap();
    let mut account = records::new_account_record(
        &credentials,
        AccountAuthMode::OAuth,
        vec!["old-account-model".into()],
        0,
        1,
    )
    .unwrap();
    account.oauth_client_kind = Some(zenith_relay_core::providers::chatgpt::OAuthClientKind::Siwc);
    account.account.in_pool = true;
    account.account.enabled = false;
    account.discovered_models = Some(vec!["SHARED".into(), "account-model".into()]);
    account.excluded_models = vec!["account-model".into()];
    let mut outside_account = account.clone();
    outside_account.account.in_pool = false;
    outside_account.discovered_models = Some(vec!["outside-account-model".into()]);
    let accounts = [account, outside_account];

    let mut included = source("included", true, WireApi::Messages);
    included.enabled = false;
    included.draining = true;
    included.models = vec!["Shared".into()];
    included.excluded_models = vec!["Shared".into()];
    let sources = [included, source("outside", false, WireApi::Responses)];
    let inventory = || configured_pool_model_ids(&sources, &accounts, false);

    assert_eq!(canonical_pool_model_id(inventory(), "shared"), Ok("Shared"));
    assert_eq!(
        complete_model_display_order(inventory(), &["account-model".into()], &[]).unwrap(),
        ["account-model", "Shared"]
    );
    for absent in ["old-account-model", "outside-account-model", "test-model"] {
        assert!(canonical_pool_model_id(inventory(), absent).is_err());
    }
}
