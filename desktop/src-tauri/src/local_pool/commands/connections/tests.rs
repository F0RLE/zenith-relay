use super::*;

fn source_record() -> ProviderSourceRecord {
    crate::local_pool::models::synthetic_responses_source()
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
    let source = ProviderSource {
        id: "source".into(),
        name: "Provider".into(),
        base_url: "https://provider.test/v1".into(),
        api_key: "secret".into(),
        wire_api: WireApi::Responses,
        models: Vec::new(),
        proxy_url: None,
    };
    let configured = vec![SourceProtocolBinding {
        wire_api: WireApi::Responses,
        adapter: SourceAdapter::Native,
        reasoning_mode: MessagesReasoningMode::Disabled,
        cache_write_ttl: Default::default(),
        model_ids: vec!["stale-model".into()],
    }];

    let discovery = empty_source_discovery(&source, &configured).unwrap();

    assert!(discovery.models.is_empty());
    assert_eq!(discovery.protocol_bindings.len(), 1);
    assert!(discovery.protocol_bindings[0].model_ids.is_empty());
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
