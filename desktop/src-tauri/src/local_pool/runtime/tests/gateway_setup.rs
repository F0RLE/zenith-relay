use super::*;

#[test]
fn persisted_last_used_timestamp_maps_to_epoch_milliseconds() {
    assert_eq!(timestamp_ms("1970-01-01T00:00:00.001Z"), Some(1));
    assert_eq!(timestamp_ms("not-a-date"), None);
}

#[test]
fn exhausted_account_stays_configured_while_the_scheduler_blocks_requests() {
    assert!(account_candidate_enabled(
        true,
        Some(AccountRoutingBlockReason::QuotaExhausted)
    ));
    assert!(account_candidate_enabled(true, None));
    assert!(!account_candidate_enabled(
        true,
        Some(AccountRoutingBlockReason::ReauthRequired)
    ));
    for reason in [
        AccountRoutingBlockReason::AuthError,
        AccountRoutingBlockReason::Checkpoint,
        AccountRoutingBlockReason::Captcha,
        AccountRoutingBlockReason::SubscriptionForbidden,
        AccountRoutingBlockReason::SubscriptionExpired,
        AccountRoutingBlockReason::AccountUnhealthy,
    ] {
        assert!(!account_candidate_enabled(true, Some(reason)));
    }
    assert!(!account_candidate_enabled(
        false,
        Some(AccountRoutingBlockReason::QuotaExhausted)
    ));
}

#[tokio::test]
async fn updating_live_membership_scopes_does_not_recreate_a_missing_key_secret() {
    let root = crate::files::test_temp_root("runtime-key-scope");
    let state = DesktopState::open(root.clone()).unwrap();
    let runtime = runtime_from_store(&state).await.unwrap();
    let secret_ref = ManagedGatewayKey::Pool
        .record(state.store().unwrap().keys())
        .unwrap()
        .secret_ref
        .clone();
    secret_store::delete(&secret_ref).unwrap();

    assert!(apply_local_gateway_key_scope(&state, &runtime).unwrap());
    assert!(secret_store::load(&secret_ref).unwrap().is_none());

    for key in state.store().unwrap().keys() {
        secret_store::delete(&key.secret_ref).unwrap();
    }
    drop(runtime);
    drop(state);
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn runtime_creates_and_reuses_the_system_gateway_key() {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let root = crate::files::test_temp_root("runtime-system-key");
    let source_secret_ref = format!("source:system-key-{id}");
    let state = DesktopState::open(root.clone()).unwrap();
    secret_store::save(&source_secret_ref, "upstream-secret").unwrap();
    state
        .store()
        .unwrap()
        .upsert_source(ProviderSourceRecord {
            key_access: None,
            purchase_cost_micro_usd: None,
            id: "source_1".into(),
            name: "Synthetic".into(),
            enabled: true,
            in_pool: true,
            draining: false,
            base_url: "http://127.0.0.1:9/v1".into(),
            secret_ref: source_secret_ref.clone(),
            pricing_provider: None,
            proxy_id: None,
            official_provider_family: None,
            wire_api: zenith_relay_core::WireApi::Responses,
            protocol_config: Default::default(),
            protocol_bindings: Vec::new(),
            models: vec!["gpt-test".into()],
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
        })
        .unwrap();

    let runtime = runtime_from_store(&state).await.unwrap();
    let key = state.store().unwrap().keys()[0].clone();
    let secret = secret_store::load(&key.secret_ref).unwrap().unwrap();
    assert!(key.system);
    assert!(key.enabled);
    assert!(secret.starts_with("zlr_"));

    runtime_from_store(&state).await.unwrap();
    let reused = state.store().unwrap().keys()[0].clone();
    assert_eq!(reused.id, key.id);
    assert_eq!(
        secret_store::load(&reused.secret_ref).unwrap().as_deref(),
        Some(secret.as_str())
    );

    let address = state.gateway.start(runtime, 0).await.unwrap();
    let response = reqwest::Client::new()
        .get(format!("http://{address}/v1/models"))
        .bearer_auth(&secret)
        .header(reqwest::header::CONNECTION, "close")
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    // Drain our own response before shutting down. An unread body can keep
    // the connection task (and its runtime/store handles) alive on Windows.
    assert!(response.text().await.unwrap().contains("gpt-test"));

    state.gateway.stop().await;
    secret_store::delete(&source_secret_ref).unwrap();
    secret_store::delete(&key.secret_ref).unwrap();
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn invalid_source_is_quarantined_without_blocking_other_routes() {
    use crate::local_pool::models::synthetic_responses_source;
    use zenith_relay_core::{
        CacheWriteTtl, CapabilityOrigin, CapabilityStatus, ModelEndpointCapability,
        SourceProtocolBinding, error_codes,
    };

    let id = uuid::Uuid::new_v4().simple().to_string();
    let root = crate::files::test_temp_root("runtime-source-quarantine");
    let state = DesktopState::open(root.clone()).unwrap();
    let source = |name: &str| ProviderSourceRecord {
        id: name.into(),
        name: name.into(),
        secret_ref: format!("source:{name}-quarantine-{id}"),
        models: vec![format!("test-{name}")],
        ..synthetic_responses_source()
    };
    let valid = source("valid");
    let mut invalid_url = source("invalid-url");
    invalid_url.base_url = "not-a-url".into();
    let mut invalid_protocol = source("invalid-protocol");
    let mut binding = SourceProtocolBinding::legacy(WireApi::Responses, &invalid_protocol.models);
    binding.cache_write_ttl = CacheWriteTtl::OneHour;
    invalid_protocol.protocol_bindings.push(binding);
    let mut unrouted = source("unrouted");
    unrouted
        .protocol_config
        .capabilities
        .push(ModelEndpointCapability {
            model_id: unrouted.models[0].clone(),
            upstream_wire_api: WireApi::Responses,
            status: CapabilityStatus::Unsupported,
            origin: CapabilityOrigin::Manual,
            checked_at_ms: 1,
            features: Default::default(),
            reasoning_efforts: Vec::new(),
            token_limits: Default::default(),
            service_tiers: None,
        });
    unrouted.last_error = Some(error_codes::SOURCE_PROTOCOL_INVALID.into());
    let sources = vec![valid, invalid_url, invalid_protocol, unrouted];
    let secret_refs: Vec<_> = sources
        .iter()
        .map(|source| source.secret_ref.clone())
        .collect();
    for secret_ref in &secret_refs {
        secret_store::save(secret_ref, "synthetic-upstream-secret").unwrap();
    }
    state
        .store()
        .unwrap()
        .replace_records(sources, Vec::new())
        .unwrap();

    let runtime = runtime_from_store(&state).await.unwrap();
    let order = runtime.candidate_runtime_order();
    assert_eq!(
        order
            .iter()
            .map(|candidate| candidate.candidate_id.as_str())
            .collect::<Vec<_>>(),
        ["valid"]
    );

    {
        let store = state.store().unwrap();
        for (id, expected) in [
            ("valid", None),
            ("invalid-url", Some(error_codes::SOURCE_RUNTIME_INVALID)),
            (
                "invalid-protocol",
                Some(error_codes::SOURCE_PROTOCOL_INVALID),
            ),
            ("unrouted", None),
        ] {
            assert_eq!(
                store.source(id).unwrap().last_error.as_deref(),
                expected,
                "{id}"
            );
        }
        let key = ManagedGatewayKey::Pool.record(store.keys()).unwrap();
        let secret = secret_store::load(&key.secret_ref).unwrap().unwrap();
        assert_eq!(
            runtime.visible_models_for_secret(&secret, &[WireApi::Responses], 1),
            ["test-valid"]
        );
        secret_store::delete(&key.secret_ref).unwrap();
    }
    for secret_ref in &secret_refs {
        secret_store::delete(secret_ref).unwrap();
    }
    drop(runtime);
    drop(state);
    std::fs::remove_dir_all(root).unwrap();
}
