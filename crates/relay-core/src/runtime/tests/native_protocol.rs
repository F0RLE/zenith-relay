use super::*;

fn native_catalog() -> crate::model_metadata::ModelMetadataCatalog {
    crate::model_metadata::ModelMetadataCatalog::from_models_dev_json(
        r#"{
            "openai/sol-test": {"name":"Sol Test","family":"gpt"},
            "anthropic/sonnet-test": {"name":"Sonnet Test","family":"claude"},
            "google/flash-test": {"name":"Flash Test","family":"gemini"},
            "xai/grok-test": {"name":"Grok Test","family":"grok"},
            "zhipuai/glm-test": {"name":"GLM Test","family":"glm"}
        }"#,
    )
    .unwrap()
}

fn native_runtime(source: RuntimeSource) -> GatewayRuntime {
    GatewayRuntime::from_pool(
        vec![source],
        vec![RuntimeLocalKey::unrestricted(key(
            "test-key",
            "synthetic-key",
        ))],
        GatewayRuntimeOptions {
            model_metadata_catalog: Some(crate::model_metadata::ModelMetadataCatalogHandle::new(
                native_catalog(),
            )),
            ..Default::default()
        },
        Arc::new(|_| {}),
    )
    .unwrap()
}

#[test]
fn hosted_builds_only_the_qualified_wire_while_local_keeps_the_shared_adapters() {
    for wire in WireApi::ALL_NATIVE {
        let mut provider = source("qualified", "fixture-key", &["fixture-model"]);
        provider.wire_api = wire;
        let hosted = GatewayRuntime::hosted_text_source(provider.clone()).unwrap();
        let bindings = hosted.source_state.sources["qualified"]
            .connector
            .protocol_bindings();
        assert_eq!(bindings.len(), 1, "{wire:?}");
        assert_eq!(bindings[0].wire_api, wire);
        assert_eq!(bindings[0].adapter, SourceAdapter::Native);
        assert_eq!(bindings[0].model_ids, provider.models);

        let mut local = RuntimeSource::unrestricted(provider);
        local.protocol_config.endpoint_hint = Some(wire);
        let runtime = native_runtime(local);
        let bindings = runtime.source_state.sources["qualified"]
            .connector
            .protocol_bindings();
        for client in WireApi::ALL_NATIVE {
            let adapter = SourceAdapter::between(client, wire).unwrap();
            assert!(
                bindings
                    .iter()
                    .any(|b| b.wire_api == client && b.adapter == adapter)
            );
        }
    }
}

#[tokio::test]
async fn source_projections_keep_the_selected_upstreams_evidence_and_credentials() {
    let mut configured =
        RuntimeSource::unrestricted(source("multi", "synthetic-source-key", &["Test-Model"]));
    let upstreams = [
        (WireApi::Responses, 10, "/v1/responses", "authorization"),
        (WireApi::Messages, 20, "/v1/messages", "x-api-key"),
    ];
    configured.protocol_config.capabilities = upstreams
        .iter()
        .map(
            |&(upstream_wire_api, checked_at_ms, _, _)| ModelEndpointCapability {
                model_id: "test-model".into(),
                upstream_wire_api,
                status: CapabilityStatus::Declared,
                origin: CapabilityOrigin::Catalog,
                checked_at_ms,
                features: BTreeMap::new(),
                reasoning_efforts: Vec::new(),
                token_limits: Default::default(),
                service_tiers: None,
            },
        )
        .collect();
    configured.protocol_bindings.push(SourceProtocolBinding {
        wire_api: WireApi::Responses,
        adapter: SourceAdapter::ResponsesToMessages,
        reasoning_mode: MessagesReasoningMode::Adaptive,
        cache_write_ttl: CacheWriteTtl::OneHour,
        model_ids: vec!["Test-Model".into()],
    });
    let runtime = native_runtime(configured);
    for client in [WireApi::Responses, WireApi::Messages] {
        let routes = runtime.executor_routes(
            "multi",
            "test-model",
            &CandidateScope::default(),
            &[client],
            false,
        );
        assert_eq!(routes.len(), upstreams.len());
        assert!(routes[0].adapter.is_passthrough());
        for (upstream, observed_at, path, header) in upstreams {
            let route = routes
                .iter()
                .find(|route| route.adapter.upstream_protocol(client).wire_api() == upstream)
                .unwrap();
            let evidence = route.route_capability.as_ref().unwrap();
            assert_eq!(evidence.upstream_wire_api, upstream);
            assert_eq!(evidence.checked_at_ms, observed_at);
            assert_eq!(route.upstream_url.path(), path);
            assert_eq!(route.source_model, "Test-Model");
            assert_eq!(
                route.cache_write_ttl,
                if client == WireApi::Responses && upstream == WireApi::Messages {
                    CacheWriteTtl::OneHour
                } else {
                    CacheWriteTtl::Provider
                }
            );
            let auth = runtime.prepare_route_authorization(route, 0).await.unwrap();
            assert_eq!(auth.header_name.as_str(), header);
        }
    }
    assert!(matches!(
        runtime.prepare_authorization("multi", 0).await,
        Err(ExecutorPrepareError::Authentication)
    ));
}

#[test]
fn discovery_only_connector_cannot_act_as_a_candidate() {
    let runtime = GatewayRuntime::from_pool(
        vec![
            RuntimeSource::unrestricted(source("discoverable", "synthetic", &[])),
            RuntimeSource::unrestricted(source("routable", "synthetic", &["test"])),
        ],
        vec![RuntimeLocalKey::unrestricted(key("key", "synthetic-local"))],
        GatewayRuntimeOptions::default(),
        Arc::new(|_| {}),
    )
    .unwrap();
    assert!(runtime.source_state.sources.contains_key("discoverable"));
    assert_eq!(
        runtime.api_source_candidate_ids(),
        HashSet::from(["routable".into()])
    );
    assert!(runtime.fence_source_dispatch("discoverable").is_empty());
    assert!(matches!(
        runtime.prepare_source_authorization(
            "discoverable",
            SourceProtocolBindingKey {
                wire_api: WireApi::Responses,
                adapter: SourceAdapter::Native,
            }
        ),
        Err(ExecutorPrepareError::Authentication)
    ));
}

#[test]
fn prepared_sources_keep_their_routes_when_the_reference_catalog_changes() {
    use crate::model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle};

    let catalog = ModelMetadataCatalogHandle::new(ModelMetadataCatalog::empty());
    let configured = RuntimeSource::unrestricted(source(
        "prepared-source",
        "synthetic-source-key",
        &["sonnet-test"],
    ));
    let prepared = configured
        .clone()
        .prepare(Some(&catalog.snapshot()))
        .unwrap();
    assert!(prepared.is_routable());

    catalog.replace(native_catalog());
    assert!(
        !configured
            .prepare(Some(&catalog.snapshot()))
            .unwrap()
            .is_routable()
    );
    let mut local_key = RuntimeLocalKey::unrestricted(key("key", "synthetic-local"));
    local_key.source_ids = Some(vec!["prepared-source".into()]);
    let runtime = GatewayRuntime::from_mixed_pool_allow_unroutable(
        vec![prepared],
        Vec::new(),
        vec![local_key.into()],
        RuntimeChatGptAuth {
            token_authority: Arc::new(TokenAuthority::new(1).unwrap()),
            refresh_adapter: Arc::new(NeverRefresh),
            persistence_adapter: Arc::new(NoopPersistence),
            refresh_skew_ms: 60_000,
            agent_identities: HashMap::new(),
        },
        GatewayRuntimeOptions {
            model_metadata_catalog: Some(catalog),
            ..Default::default()
        },
        Arc::new(|_| {}),
    )
    .unwrap();
    assert_eq!(
        runtime.visible_models_for_secret("synthetic-local", &[WireApi::Responses], 1),
        ["sonnet-test"]
    );
    let route = runtime
        .executor_route(
            "prepared-source",
            "sonnet-test",
            &CandidateScope::default(),
            &[WireApi::Responses],
            false,
        )
        .unwrap();
    assert_eq!(route.adapter, SourceAdapter::Native);
    assert_eq!(route.upstream_url.path(), "/v1/responses");
}

#[test]
fn native_protocol_is_independent_of_the_harness_protocol() {
    let models = [
        "sol-test",
        "sonnet-test",
        "flash-test",
        "grok-test",
        "glm-test",
    ];
    let mut configured = RuntimeSource::unrestricted(source("native-source", "synthetic", &models));
    configured.source.base_url = "https://api.zenithmarket.dev/v1".into();
    let runtime = native_runtime(configured);

    for (model, expected) in [
        ("sol-test", WireApi::Responses),
        ("sonnet-test", WireApi::Messages),
        ("flash-test", WireApi::Gemini),
        ("grok-test", WireApi::ChatCompletions),
        ("glm-test", WireApi::ChatCompletions),
    ] {
        for client in WireApi::ALL {
            let routes = runtime.executor_routes(
                "native-source",
                model,
                &CandidateScope::default(),
                &[client],
                true,
            );
            assert_eq!(routes.len(), 1, "{model}: {client:?}");
            let route = &routes[0];
            assert_eq!(route.client_wire_api, client);
            assert_eq!(
                route.adapter.upstream_protocol(client).wire_api(),
                expected,
                "{model}: {client:?}"
            );
            // Broader candidate eligibility is not another client protocol.
            // Keep a single exact projection and stable binding identity.
            let allowed = std::iter::once(client)
                .chain(WireApi::ALL.into_iter().filter(|wire| *wire != client))
                .collect::<Vec<_>>();
            let expanded = runtime.executor_routes(
                "native-source",
                model,
                &CandidateScope::default(),
                &allowed,
                true,
            );
            assert_eq!(
                expanded.len(),
                1,
                "duplicate projection: {model}: {client:?}"
            );
            assert_eq!(expanded[0].binding_key(), route.binding_key());
            assert_eq!(expanded[0].upstream_url, route.upstream_url);
            let mut streaming = expanded[0].clone();
            runtime.set_route_streaming(&mut streaming, false);
            let non_streaming = runtime.executor_routes(
                "native-source",
                model,
                &CandidateScope::default(),
                &[client],
                false,
            );
            assert_eq!(streaming.upstream_url, non_streaming[0].upstream_url);
        }
    }
    assert_eq!(runtime.lock_scheduler().candidates().count(), 1);
}

#[tokio::test]
async fn google_compatibility_root_is_pinned_with_and_without_stored_hint() {
    for path in ["/v1beta/openai", "/v1beta/openai/"] {
        for with_saved_hint in [false, true] {
            let mut configured =
                RuntimeSource::unrestricted(source("google", "synthetic", &["flash-test"]));
            configured.source.base_url = format!("https://generativelanguage.googleapis.com{path}");
            if with_saved_hint {
                configured.protocol_config =
                    crate::SourceProtocolConfig::automatic(&configured.source.base_url);
            }
            let runtime = native_runtime(configured);
            assert_eq!(
                runtime.visible_models_for_secret("synthetic-key", &[WireApi::Responses], 1),
                ["flash-test"]
            );
            for client in WireApi::ALL_NATIVE {
                let routes = runtime.executor_routes(
                    "google",
                    "flash-test",
                    &CandidateScope::default(),
                    &[client],
                    true,
                );
                assert_eq!(routes.len(), 1, "{path} {with_saved_hint} {client:?}");
                let route = &routes[0];
                assert_eq!(
                    route.adapter.upstream_protocol(client).wire_api(),
                    WireApi::ChatCompletions
                );
                assert_eq!(route.upstream_url.path(), "/v1beta/openai/chat/completions");
                assert_eq!(
                    route.route_capability.as_ref().unwrap().origin,
                    CapabilityOrigin::EndpointUrl
                );
                let auth = runtime.prepare_route_authorization(route, 0).await.unwrap();
                assert_eq!(auth.header_name.as_str(), "authorization");
            }
        }
    }
}

#[test]
fn refreshing_reference_identity_does_not_revoke_an_existing_binding() {
    let model = "future-model";
    let configured =
        RuntimeSource::unrestricted(source("configured-source", "synthetic", &[model]));
    let runtime = native_runtime(configured);
    let ordinary_route = || {
        runtime
            .executor_route(
                "configured-source",
                model,
                &CandidateScope::default(),
                &[WireApi::Responses],
                false,
            )
            .unwrap()
    };
    let first = ordinary_route();
    runtime
        .provider_metadata
        .reference_catalog
        .as_ref()
        .unwrap()
        .replace(
            crate::model_metadata::ModelMetadataCatalog::from_models_dev_json(
                r#"{"google/future-model":{"name":"Future Model","family":"gemini"}}"#,
            )
            .unwrap(),
        );
    let refreshed = ordinary_route();
    assert_eq!(refreshed.binding_key(), first.binding_key());
    assert_eq!(refreshed.upstream_url, first.upstream_url);
}

#[test]
fn missing_native_protocol_cannot_fall_back_to_the_harness_protocol() {
    let configured = RuntimeSource::unrestricted(source(
        "responses-only",
        "synthetic",
        &["sonnet-test", "sol-test"],
    ));
    let runtime = native_runtime(configured);
    assert_eq!(
        runtime.visible_models_for_secret("synthetic-key", &WireApi::ALL, 1),
        ["sol-test"]
    );
    for client in WireApi::ALL {
        assert!(
            runtime
                .executor_routes(
                    "responses-only",
                    "sonnet-test",
                    &CandidateScope::default(),
                    &[client],
                    false,
                )
                .is_empty()
        );
    }
}

#[test]
fn explicit_native_exclusion_cannot_be_recreated_by_the_service_profile() {
    let mut configured = RuntimeSource::unrestricted(source(
        "native-source",
        "synthetic",
        &["sonnet-test", "sol-test"],
    ));
    configured.source.base_url = "https://api.zenithmarket.dev/v1".into();
    configured
        .protocol_config
        .capabilities
        .push(ModelEndpointCapability {
            model_id: "sonnet-test".into(),
            upstream_wire_api: WireApi::Messages,
            status: CapabilityStatus::Unsupported,
            origin: CapabilityOrigin::Manual,
            checked_at_ms: 1,
            features: BTreeMap::new(),
            reasoning_efforts: Vec::new(),
            token_limits: Default::default(),
            service_tiers: None,
        });
    let runtime = native_runtime(configured);
    assert_eq!(
        runtime.visible_models_for_secret("synthetic-key", &WireApi::ALL, 1),
        ["sol-test"]
    );
    assert!(
        runtime
            .executor_routes(
                "native-source",
                "sonnet-test",
                &CandidateScope::default(),
                &[WireApi::Responses],
                false,
            )
            .is_empty()
    );
}
