use super::*;

mod direct_lifecycle;

/// The child test process uses the same disposable vault and in-memory
/// keyring value across restarts, never the installed Desktop profile.
pub(super) fn reopen_vault() -> DesktopState {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let cwd = std::env::current_dir().unwrap();
    assert!(
        cwd.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("relay-test-grants-")
    );
    let root = cwd.join("profile");
    let paths = crate::storage_paths::StoragePaths::from_root(&root);
    crate::key_storage::save_named_secret(
        "local-vault-master-key-v1",
        &URL_SAFE_NO_PAD.encode([42; 32]),
    )
    .unwrap();
    crate::local_pool::store::secret_store::initialize(
        &paths.vault_root(),
        &paths.migration_root(),
    )
    .unwrap();
    DesktopState::open(root).unwrap()
}

fn source_record() -> ProviderSourceRecord {
    crate::local_pool::models::synthetic_responses_source()
}

#[test]
fn subscription_cost_requires_an_explicit_action_and_never_changes_dispatch() {
    use edit::SubscriptionCost;
    let parse = serde_json::from_str::<SubscriptionCost>;
    assert!(matches!(
        parse(r#"{"action":"set","microUsd":0}"#),
        Ok(SubscriptionCost::Set { micro_usd: 0 })
    ));
    assert!(matches!(
        parse(r#"{"action":"clear"}"#),
        Ok(SubscriptionCost::Clear {})
    ));
    for invalid in [
        "{}",
        r#"{"action":"delete"}"#,
        r#"{"action":"set"}"#,
        r#"{"action":"clear","microUsd":10}"#,
        r#"{"action":"set","microUsd":-1}"#,
        r#"{"action":"set","microUsd":null}"#,
    ] {
        assert!(parse(invalid).is_err());
    }
    let before = source_record();
    let mut after = before.clone();
    after.purchase_cost_micro_usd = Some(0);
    assert!(after.validate_price_overrides().is_err());
    let effects = SourceEditEffects::between(&before, &after);
    assert!(!effects.transport_changed);
    assert!(!effects.fence_dispatch);
    assert!(!effects.catalog_visibility_changed);
}

#[test]
fn named_plan_is_not_a_membership_or_a_secret_and_rejects_rebinding() {
    use zenith_relay_core::providers::keys::KeyConnector;
    let input: CreateSourceInput = serde_json::from_value(serde_json::json!({
        "name":"test", "baseUrl":"https://api.kimi.ai/coding/v1", "apiKey":"sk-kimi-test",
        "keyAccess":{"connector":"kimi_code", "extraUsageDisabled":true, "reserveBasisPoints":125},
    }))
    .unwrap();
    let mut source =
        ProviderSourceRecord::new("one".into(), input.name, input.base_url, input.wire_api);
    source.key_access = input.key_access;
    assert!(!source.in_pool);
    source_connection::validate_key_access(&source, &input.api_key).unwrap();
    let stored = serde_json::to_string(&source).unwrap();
    assert!(!stored.contains(&input.api_key));
    let mut restored: ProviderSourceRecord = serde_json::from_str(&stored).unwrap();
    assert_eq!(
        restored.key_access.unwrap().connector,
        KeyConnector::KimiCode
    );
    assert!(!restored.in_pool);
    source_connection::validate_subscription_slot(std::slice::from_ref(&restored), &source)
        .unwrap();
    source.id = "two".into();
    source_connection::validate_subscription_slot(std::slice::from_ref(&restored), &source)
        .unwrap();
    restored.in_pool = true;
    source.in_pool = true;
    assert!(source_connection::validate_subscription_slot(&[restored], &source).is_err());
    assert!(source_connection::validate_key_access(&source, "metered").is_err());
    source.base_url = "https://api.moonshot.ai/v1".into();
    assert!(source_connection::validate_key_access(&source, &input.api_key).is_err());
}

#[test]
fn messages_wire_api_is_accepted_at_the_desktop_boundary() {
    let mut source = source_record();
    source.wire_api = WireApi::Messages;
    source.protocol_bindings = vec![SourceProtocolBinding {
        wire_api: WireApi::Messages,
        adapter: SourceAdapter::Native,
        reasoning_mode: MessagesReasoningMode::Disabled,
        cache_write_ttl: Default::default(),
        model_ids: source.models.clone(),
    }];

    source.normalize();
    source.validate_protocol_bindings().unwrap();
    assert!(source.validate_protocol_bindings().is_ok());
}

#[test]
fn source_wide_catalog_binding_is_preserved_when_validated() {
    let mut source = source_record();
    source.protocol_bindings = vec![SourceProtocolBinding {
        wire_api: WireApi::Responses,
        adapter: SourceAdapter::Native,
        reasoning_mode: MessagesReasoningMode::Disabled,
        cache_write_ttl: Default::default(),
        model_ids: Vec::new(),
    }];

    source.validate_protocol_bindings().unwrap();

    assert!(source.protocol_bindings[0].model_ids.is_empty());
    assert_eq!(
        source.effective_protocol_bindings().unwrap()[0].model_ids,
        ["model-a"]
    );
}

#[test]
fn failed_automatic_discovery_keeps_the_source_without_advertising_models() {
    let mut source = source_record();
    source.protocol_bindings = vec![SourceProtocolBinding {
        wire_api: WireApi::Responses,
        adapter: SourceAdapter::Native,
        reasoning_mode: MessagesReasoningMode::Disabled,
        cache_write_ttl: Default::default(),
        model_ids: vec!["stale-model".into()],
    }];

    initialize_failed_source_catalog(&mut source, &zenith_relay_core::Error::UpstreamStatus(403))
        .unwrap();

    assert!(source.models.is_empty());
    assert_eq!(source.protocol_bindings.len(), 1);
    assert!(source.protocol_bindings[0].model_ids.is_empty());
    assert_eq!(source.last_test_status.as_deref(), Some("error"));
    assert_eq!(source.last_error.as_deref(), Some("models_forbidden"));
    assert_eq!(source.effective_catalog_issue().unwrap().status, Some(403));
    assert!(source.last_test_at.is_some());
}

#[test]
fn manually_configured_models_are_saved_without_discovery_evidence() {
    let mut source = source_record();
    source.models.push(" model-a ".into());

    source.use_manual_catalog().unwrap();

    assert!(source.has_manual_catalog());
    assert_eq!(source.models, ["model-a"]);
    assert!(!source.protocol_bindings.is_empty());
    assert!(source.protocol_config.capabilities.is_empty());
    assert!(source.detected_model_prices.is_empty());
    assert!(source.last_test_at.is_some());
    assert!(source.last_error.is_none());
    assert!(source.effective_catalog_issue().is_none());
}

#[test]
fn source_details_invalidate_only_changed_upstream_evidence() {
    let mut source = source_record();
    source.detected_model_prices.insert(
        "model-a".into(),
        ApiModelPriceOverride {
            input_micro_usd_per_million: 1_000_000,
            cached_input_micro_usd_per_million: None,
            cache_write_5m_micro_usd_per_million: None,
            cache_write_1h_micro_usd_per_million: None,
            output_micro_usd_per_million: 2_000_000,
            ..Default::default()
        },
    );
    source.protocol_config.revision = 3;
    source.proxy_id = Some("saved-proxy".into());
    let details = |base_url, wire_api| {
        serde_json::from_value(serde_json::json!({
            "sourceId": "source",
            "name": " Provider ",
            "baseUrl": base_url,
            "wireApi": wire_api,
            "models": ["model-a"],
            "priority": 0,
            "weight": 1
        }))
        .unwrap()
    };
    let prices = source.detected_model_prices.clone();
    edit::apply_source_details(
        &mut source,
        details(" https://provider.test/v1 ", WireApi::Responses),
    )
    .unwrap();
    assert_eq!(source.detected_model_prices, prices);
    assert_eq!(source.protocol_config.revision, 3);
    assert_eq!(source.name, "Provider");
    assert_eq!(source.proxy_id.as_deref(), Some("saved-proxy"));

    let mut changed_wire = source.clone();
    edit::apply_source_details(
        &mut changed_wire,
        details("https://provider.test/v1", WireApi::ChatCompletions),
    )
    .unwrap();
    assert!(changed_wire.detected_model_prices.is_empty());
    assert_eq!(changed_wire.protocol_config.revision, 3);

    edit::apply_source_details(
        &mut source,
        details("https://other-provider.test/v1", WireApi::Responses),
    )
    .unwrap();
    assert!(source.detected_model_prices.is_empty());
    assert_eq!(source.protocol_config.revision, 4);
}

#[test]
fn group_protocol_edit_is_persistent_fences_dispatch_and_omission_is_not_reset() {
    let mut source = source_record();
    let update = |source: &mut ProviderSourceRecord, patch: serde_json::Value| {
        let mut input = serde_json::json!({
            "sourceId":source.id,"name":source.name,"baseUrl":source.base_url,"models":source.models,
            "wireApi":source.wire_api,"weight":1,"priority":0
        });
        input
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        edit::apply_source_details(source, serde_json::from_value(input).unwrap())
    };
    let before = source.clone();
    let select = serde_json::json!({"groupProtocolOverrides":{"anthropic":"messages"}});
    update(&mut source, select).unwrap();
    assert!(SourceEditEffects::between(&before, &source).fence_dispatch);
    let mut restored: ProviderSourceRecord =
        serde_json::from_value(serde_json::to_value(source).unwrap()).unwrap();
    update(&mut restored, serde_json::json!({})).unwrap();
    assert_eq!(
        restored.protocol_config.group_overrides["anthropic"],
        WireApi::Messages
    );
    let invalid = serde_json::json!({"groupProtocolOverrides":{" ":"messages"}});
    assert!(update(&mut restored, invalid).is_err());
    let reset = serde_json::json!({"groupProtocolOverrides":{}});
    update(&mut restored, reset).unwrap();
    assert!(restored.protocol_config.group_overrides.is_empty());
}

#[test]
fn mixed_binding_normalization_keeps_the_legacy_protocol_default_stable() {
    let mut source = source_record();
    source.protocol_bindings = vec![
        SourceProtocolBinding {
            wire_api: WireApi::Messages,
            adapter: SourceAdapter::Native,
            reasoning_mode: MessagesReasoningMode::Disabled,
            cache_write_ttl: Default::default(),
            model_ids: vec!["claude-native".into()],
        },
        SourceProtocolBinding {
            wire_api: WireApi::Responses,
            adapter: SourceAdapter::Native,
            reasoning_mode: MessagesReasoningMode::Disabled,
            cache_write_ttl: Default::default(),
            model_ids: vec!["gpt-native".into()],
        },
    ];
    source.models = vec!["claude-native".into(), "gpt-native".into()];

    source.validate_protocol_bindings().unwrap();

    assert_eq!(source.wire_api, WireApi::Responses);
    assert!(
        !source
            .models_for_wire_api(WireApi::Responses)
            .unwrap()
            .is_empty()
    );
    assert!(
        !source
            .models_for_wire_api(WireApi::Messages)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn source_dispatch_fence_rejects_model_changes_but_ignores_runtime_status() {
    let before = source_record();
    let mut current = before.clone();
    current.last_test_status = Some("ok".into());
    assert!(!SourceEditEffects::between(&before, &current).fence_dispatch);

    current.models.push("model-b".into());
    let effects = SourceEditEffects::between(&before, &current);
    assert!(effects.fence_dispatch);
    assert!(effects.transport_changed);
}

#[test]
fn source_dispatch_fence_only_tracks_permission_and_transport_edits() {
    let before = source_record();
    let mut current = before.clone();
    current.priority += 1;
    current.weight += 1;
    current.name.push_str(" renamed");
    let effects = SourceEditEffects::between(&before, &current);
    assert!(!effects.fence_dispatch);
    assert!(!effects.transport_changed);
    assert!(!effects.catalog_visibility_changed);

    let mut current = before.clone();
    current.proxy_id = Some("new-proxy".into());
    let effects = SourceEditEffects::between(&before, &current);
    assert!(effects.fence_dispatch);
    assert!(effects.transport_changed);
    let mut current = before.clone();
    current.allowed_models.push("model-b".into());
    let effects = SourceEditEffects::between(&before, &current);
    assert!(effects.fence_dispatch);
    assert!(!effects.transport_changed);
}

#[test]
fn source_catalog_refreshes_for_pool_membership_changes() {
    let inside = source_record();
    let mut outside = inside.clone();
    outside.in_pool = false;

    for (before, after) in [(&inside, &outside), (&outside, &inside)] {
        let effects = SourceEditEffects::between(before, after);
        assert!(effects.catalog_visibility_changed);
        assert!(effects.fence_dispatch);
        assert!(!effects.transport_changed);
    }
}

#[tokio::test]
async fn discovery_releases_setup_but_rechecks_the_listener_before_commit() {
    use std::{sync::Arc, time::Duration};
    use tokio::{sync::Notify, time::timeout};

    let root = crate::files::test_temp_root("source-create-fence");
    let state = DesktopState::open(root.clone()).unwrap();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let started = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let app = axum::Router::new().route(
        "/v1/models",
        axum::routing::get({
            let started = started.clone();
            let resume = resume.clone();
            move || async move {
                started.notify_one();
                resume.notified().await;
                axum::Json(serde_json::json!({"data":[{"id":"fixture"}]}))
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let input = serde_json::from_value(serde_json::json!({
        "name":"Fixture", "baseUrl":format!("http://{address}/v1"), "apiKey":"synthetic"
    }))
    .unwrap();
    let change = async {
        started.notified().await;
        let _guard = state.setup_guard().await;
        let mut store = state.store().unwrap();
        let mut gateway = store.gateway().clone();
        gateway.port = address.port();
        store.replace_gateway(gateway).unwrap();
        resume.notify_one();
    };
    let (created, ()) = timeout(Duration::from_secs(8), async {
        tokio::join!(edit::create_source(input, &state), change)
    })
    .await
    .unwrap();
    server.abort();
    assert_eq!(created.unwrap_err().code, ErrorCode::Conflict);
    assert!(state.store().unwrap().sources().is_empty());
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn failed_source_edit_publication_restores_settings_and_order() {
    use crate::local_pool::{runtime::runtime_from_store, store::secret_store};

    let root = crate::files::test_temp_root("source-edit-publication");
    let state = DesktopState::open(root.clone()).unwrap();
    let runtime = runtime_from_store(&state).await.unwrap();
    let address = state.gateway.start(runtime, 0).await.unwrap();
    let occupied = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let mut first = source_record();
    first.in_pool = false;
    first.secret_ref = format!("source:synthetic-{}", Uuid::new_v4().simple());
    let mut second = first.clone();
    second.id = "source-two".into();
    second.priority = 3;
    let priorities = BTreeMap::from([(second.id.clone(), 1)]);
    let sources = [first, second];
    {
        let mut store = state.store().unwrap();
        let mut gateway = store.gateway().clone();
        gateway.port = occupied.local_addr().unwrap().port();
        store.replace_gateway(gateway).unwrap();
        let keys = store.keys().to_vec();
        store.replace_records(sources.to_vec(), keys).unwrap();
    }

    let source_id = &sources[0].id;
    edit::edit_source(&state, source_id, &BTreeMap::new(), |_| Ok(()))
        .await
        .unwrap();
    let error = edit::edit_source(&state, source_id, &priorities, |source| {
        source.enabled = false;
        Ok(())
    })
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::GatewayUnavailable);
    assert_eq!(state.gateway.address().await, Some(address));
    assert_eq!(state.store().unwrap().sources(), &sources);

    state.gateway.stop().await;
    for key in state.store().unwrap().keys() {
        secret_store::delete(&key.secret_ref).unwrap();
    }
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}
