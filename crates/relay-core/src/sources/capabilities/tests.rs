use super::*;
use serde_json::json;

#[path = "tests/catalog_paths.rs"]
mod catalog_paths;
mod group_overrides;

#[test]
fn snapshot_keeps_endpoint_evidence_when_a_saved_binding_is_invalid() {
    let models = ["synthetic-model".into()];
    let config = SourceProtocolConfig {
        revision: 17,
        endpoint_hint: Some(WireApi::Responses),
        ..Default::default()
    };
    let mut binding = SourceProtocolBinding::legacy(WireApi::Responses, &models);
    binding.cache_write_ttl = CacheWriteTtl::FiveMinutes;

    let snapshot = config.resolve_snapshot(
        "https://source.example.test/v1",
        &models,
        &[binding],
        WireApi::Responses,
        None,
    );

    assert!(snapshot.bindings.is_err());
    assert_eq!(snapshot.config.revision, config.revision);
    assert_eq!(snapshot.config.endpoint_hint, config.endpoint_hint);
    let [endpoint] = snapshot.config.capabilities.as_slice() else {
        panic!("expected the pinned endpoint observation");
    };
    assert_eq!(endpoint.model_id, models[0]);
    assert_eq!(endpoint.origin, CapabilityOrigin::EndpointUrl);
    assert_eq!(endpoint.status, CapabilityStatus::Declared);
}

#[test]
fn explicit_endpoint_exclusions_survive_refresh_reload_and_timestamp_order() {
    let model = "synthetic-model";
    for (manual_status, catalog_status) in [
        (CapabilityStatus::Unsupported, CapabilityStatus::Declared),
        (CapabilityStatus::Declared, CapabilityStatus::Unsupported),
    ] {
        for manual_time in [1, 100, 200] {
            for pin in [None, Some(WireApi::Messages)] {
                let manual: ModelEndpointCapability = serde_json::from_value(json!({
                    "modelId": model,
                    "upstreamWireApi": "messages",
                    "status": manual_status,
                    "origin": "manual",
                    "checkedAtMs": manual_time
                }))
                .unwrap();
                let mut config = SourceProtocolConfig {
                    endpoint_hint: pin,
                    capabilities: vec![manual],
                    ..Default::default()
                };
                let endpoints = if catalog_status.available() {
                    vec!["responses", "messages"]
                } else {
                    vec!["responses"]
                };
                config.merge_catalog(catalog_capabilities(
                    &json!({
                        "data": [{"id": model, "supported_endpoint_types": endpoints}]
                    }),
                    100,
                ));
                let mut restored: SourceProtocolConfig =
                    serde_json::from_value(serde_json::to_value(&config).unwrap()).unwrap();
                let effective = restored
                    .effective_capabilities("https://source.example.test/v1", &[model.into()]);
                let denied = effective
                    .iter()
                    .find(|row| row.upstream_wire_api == WireApi::Messages)
                    .unwrap();
                assert_eq!(denied.status, CapabilityStatus::Unsupported);
                assert_eq!(
                    denied.origin,
                    if manual_status == CapabilityStatus::Unsupported {
                        CapabilityOrigin::Manual
                    } else {
                        CapabilityOrigin::Catalog
                    }
                );
                let routes = restored
                    .resolve(
                        "https://source.example.test/v1",
                        &[model.into()],
                        &[],
                        WireApi::Responses,
                    )
                    .unwrap();
                assert_eq!(routes.is_empty(), pin.is_some());
                assert!(routes.iter().all(|route| {
                    route.adapter.upstream_protocol(route.wire_api).wire_api() == WireApi::Responses
                }));
                // Complete new discovery may replace an old catalog denial,
                // while a retained manual exclusion still applies.
                restored.merge_catalog(catalog_capabilities(
                    &json!({
                        "data": [{"id": model, "supported_endpoint_types": ["responses", "messages"]}]
                    }),
                    300,
                ));
                let updated = restored
                    .effective_capabilities("https://source.example.test/v1", &[model.into()]);
                let messages = updated
                    .iter()
                    .find(|row| row.upstream_wire_api == WireApi::Messages)
                    .unwrap();
                assert_eq!(
                    messages.status,
                    if manual_status == CapabilityStatus::Unsupported {
                        CapabilityStatus::Unsupported
                    } else {
                        CapabilityStatus::Declared
                    }
                );
                restored
                    .capabilities
                    .retain(|row| row.origin != CapabilityOrigin::Manual);
                let routes = restored
                    .resolve(
                        "https://source.example.test/v1",
                        &[model.into()],
                        &[],
                        WireApi::Responses,
                    )
                    .unwrap();
                assert!(upstreams(&routes, model).contains(&WireApi::Messages));
            }
        }
    }
}

#[test]
fn feature_only_observations_do_not_grant_an_endpoint() {
    for feature in ProtocolFeature::ALL {
        for origin in [CapabilityOrigin::Catalog, CapabilityOrigin::Manual] {
            for status in [
                CapabilityStatus::Declared,
                CapabilityStatus::Confirmed,
                CapabilityStatus::Unsupported,
            ] {
                let mut observation: ModelEndpointCapability = serde_json::from_value(json!({
                    "modelId": "synthetic-model",
                    "upstreamWireApi": "messages",
                    "status": "unknown",
                    "origin": origin,
                    "checkedAtMs": 1
                }))
                .unwrap();
                observation.features.insert(feature, status);
                let config = SourceProtocolConfig {
                    capabilities: vec![observation],
                    ..Default::default()
                };
                let effective = config.effective_capabilities(
                    "https://source.example.test/v1",
                    &["synthetic-model".into()],
                );
                assert_eq!(effective.len(), 1);
                assert_eq!(effective[0].status, CapabilityStatus::Unknown);
                assert_eq!(effective[0].features.get(&feature), Some(&status));
                let routes = config
                    .resolve(
                        "https://source.example.test/v1",
                        &["synthetic-model".into()],
                        &[],
                        WireApi::Responses,
                    )
                    .unwrap();
                assert_eq!(
                    upstreams(&routes, "synthetic-model"),
                    BTreeSet::from([WireApi::Responses])
                );
            }
        }
    }
}

#[test]
fn explicit_feature_exclusions_survive_discovery_and_reload() {
    for feature in ProtocolFeature::ALL {
        for manual_endpoint_status in [CapabilityStatus::Declared, CapabilityStatus::Unknown] {
            for manual_feature_status in
                [CapabilityStatus::Confirmed, CapabilityStatus::Unsupported]
            {
                for manual_time in [1, 100, 200] {
                    let mut manual: ModelEndpointCapability = serde_json::from_value(json!({
                        "modelId": "synthetic-model",
                        "upstreamWireApi": "messages",
                        "status": manual_endpoint_status,
                        "origin": "manual",
                        "checkedAtMs": manual_time
                    }))
                    .unwrap();
                    manual.features.insert(feature, manual_feature_status);
                    let mut catalog = manual.clone();
                    catalog.origin = CapabilityOrigin::Catalog;
                    catalog.status = CapabilityStatus::Declared;
                    catalog.checked_at_ms = 100;
                    let catalog_feature_status = if manual_feature_status.available() {
                        CapabilityStatus::Unsupported
                    } else {
                        CapabilityStatus::Confirmed
                    };
                    catalog.features.insert(feature, catalog_feature_status);
                    let mut config = SourceProtocolConfig {
                        capabilities: vec![manual],
                        ..Default::default()
                    };
                    config.merge_catalog(vec![catalog.clone()]);
                    let mut restored: SourceProtocolConfig =
                        serde_json::from_value(serde_json::to_value(&config).unwrap()).unwrap();
                    let effective = restored.effective_capabilities(
                        "https://source.example.test/v1",
                        &["synthetic-model".into()],
                    );
                    let messages = effective
                        .iter()
                        .find(|row| row.upstream_wire_api == WireApi::Messages)
                        .unwrap();
                    assert!(messages.status.available());
                    assert_eq!(
                        messages.features.get(&feature),
                        Some(&CapabilityStatus::Unsupported)
                    );
                    assert_eq!(
                        crate::model_metadata::ModelCapabilities::default()
                            .protocol_features_for_route(Some(messages))
                            .get(&feature),
                        Some(&CapabilityStatus::Unsupported)
                    );
                    if manual_feature_status == CapabilityStatus::Unsupported {
                        restored
                            .capabilities
                            .retain(|row| row.origin != CapabilityOrigin::Manual);
                    }
                    catalog.checked_at_ms = 300;
                    catalog
                        .features
                        .insert(feature, CapabilityStatus::Confirmed);
                    restored.merge_catalog(vec![catalog]);
                    let effective = restored.effective_capabilities(
                        "https://source.example.test/v1",
                        &["synthetic-model".into()],
                    );
                    assert_eq!(
                        effective[0].features.get(&feature),
                        Some(&CapabilityStatus::Confirmed)
                    );
                }
            }
        }
    }
}

#[test]
fn interactions_is_an_explicit_upstream_contract_not_a_generate_content_alias() {
    let models = vec!["synthetic-model".into()];
    let generate_url = "https://example.test/v1beta/models/synthetic-model:generateContent";
    let generate = SourceProtocolConfig::automatic(generate_url)
        .resolve(generate_url, &models, &[], WireApi::Gemini)
        .unwrap();
    assert!(generate.iter().all(
        |route| route.adapter.upstream_protocol(route.wire_api).wire_api() == WireApi::Gemini
    ));
    assert!(
        generate
            .iter()
            .any(|route| route.wire_api == WireApi::GeminiInteractions)
    );
    let interactions_url = "https://example.test/v1beta/interactions";
    let interactions = SourceProtocolConfig::automatic(interactions_url)
        .resolve(interactions_url, &models, &[], WireApi::GeminiInteractions)
        .unwrap();
    assert_eq!(interactions.len(), WireApi::ALL_NATIVE.len());
    for client in WireApi::ALL_NATIVE {
        let route = interactions
            .iter()
            .find(|route| route.wire_api == client)
            .unwrap();
        assert_eq!(
            route.adapter.upstream_protocol(client).wire_api(),
            WireApi::GeminiInteractions
        );
        assert_eq!(
            route.adapter.is_passthrough(),
            client == WireApi::GeminiInteractions
        );
    }
}

#[test]
fn catalog_models_are_routable_without_generation_probes() {
    let config = SourceProtocolConfig::automatic("https://example.test/v1");
    let models = vec!["claude-test".into(), "gpt-test".into()];
    let routes = config
        .resolve("https://example.test/v1", &models, &[], WireApi::Responses)
        .unwrap();
    assert_eq!(routes.len(), WireApi::ALL_NATIVE.len());
    assert!(routes.iter().all(|route| route.model_ids == models));
    assert!(
        catalog_capabilities(
            &json!({"data":[{"id":"gpt-test","pricing":{"input":1}}]}),
            1
        )
        .is_empty()
    );
}

#[test]
fn participant_catalog_only_supplies_endpoint_identity() {
    let mut row = json!({"id":"future-model", "supported_reasoning_efforts":["low","high"],
        "capabilities":{"reasoning":true,"tools":false}});
    assert!(catalog_capabilities(&json!({"data":[row.clone()]}), 42).is_empty());
    row["supported_endpoint_types"] = json!(["messages"]);
    let observations = catalog_capabilities(&json!({"data":[row]}), 42);
    assert!(observations.iter().all(|observation| {
        observation.features.is_empty() && observation.reasoning_efforts.is_empty()
    }));
    assert!(observations.iter().any(|observation| {
        observation.upstream_wire_api == WireApi::Messages && observation.status.available()
    }));
}

#[test]
fn legacy_configuration_uses_automatic_routes() {
    let config = SourceProtocolConfig::default();
    let routes = config
        .resolve(
            "https://example.test/v1",
            &["gpt-test".into()],
            &[],
            WireApi::Responses,
        )
        .unwrap();
    assert_eq!(routes.len(), WireApi::ALL_NATIVE.len());
    assert!(routes.iter().all(|route| route.model_ids == ["gpt-test"]));
}

#[test]
fn catalog_endpoint_exclusions_remove_stale_native_messages_routes() {
    let model = "synthetic-model".to_string();
    let base_url = "https://example.test/v1";
    let legacy = [SourceProtocolBinding {
        wire_api: WireApi::Messages,
        adapter: SourceAdapter::Native,
        reasoning_mode: MessagesReasoningMode::Disabled,
        cache_write_ttl: CacheWriteTtl::Provider,
        model_ids: vec![model.clone()],
    }];
    let mut config = SourceProtocolConfig::default();
    config.merge_catalog(catalog_capabilities(
        &json!({"data":[{"id":model,"supported_endpoint_types":["messages"]}]}),
        1,
    ));
    config.merge_catalog(catalog_capabilities(
        &json!({"data":[{"id":model,"supported_endpoint_types":["chat_completions","responses"]}]}),
        2,
    ));
    let routes = config
        .resolve(base_url, &[model], &legacy, WireApi::Messages)
        .unwrap();
    assert!(routes.iter().all(|route| {
        route.adapter.upstream_protocol(route.wire_api).wire_api() != WireApi::Messages
    }));
    let messages = routes
        .iter()
        .filter(|route| route.wire_api == WireApi::Messages)
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 2);
    assert!(messages.iter().all(|route| !route.adapter.is_passthrough()));
}

#[test]
fn legacy_bridge_supplies_physical_protocol_without_restricting_clients() {
    let legacy = [SourceProtocolBinding {
        wire_api: WireApi::Responses,
        adapter: SourceAdapter::ResponsesToMessages,
        reasoning_mode: MessagesReasoningMode::Adaptive,
        cache_write_ttl: CacheWriteTtl::Provider,
        model_ids: vec![],
    }];
    for (url, upstream) in [
        ("https://example.test/v1", WireApi::Messages),
        (
            "https://example.test/v1/chat/completions",
            WireApi::ChatCompletions,
        ),
    ] {
        let routes = SourceProtocolConfig::automatic(url)
            .resolve(url, &["future-model".into()], &legacy, WireApi::Responses)
            .unwrap();
        assert_eq!(routes.len(), WireApi::ALL_NATIVE.len());
        assert!(routes.iter().all(|route| {
            route.model_ids == ["future-model"]
                && route.adapter.upstream_protocol(route.wire_api).wire_api() == upstream
        }));
    }
}

#[test]
fn endpoint_metadata_and_gemini_methods_are_scoped_declarations() {
    let observations = catalog_capabilities(
        &json!({"data":[
            {"id":"mixed","supported_endpoint_types":["openai","anthropic"]},
            {"id":"unknown"}
        ]}),
        42,
    );
    assert_eq!(observations.len(), 4);
    assert!(
        observations
            .iter()
            .all(|observation| observation.model_id == "mixed")
    );
    assert_eq!(
        observations
            .iter()
            .filter(|observation| observation.status.available())
            .count(),
        2
    );
    let gemini = catalog_capabilities(
        &json!({"models":[
            {"name":"models/test","supportedGenerationMethods":["generateContent","countTokens"]},
            {"name":"models/embed","supportedGenerationMethods":["embedContent"]}
        ]}),
        43,
    );
    assert_eq!(gemini.len(), 2);
    assert_eq!(gemini[0].upstream_wire_api, WireApi::Gemini);
    assert!(
        !gemini[0]
            .features
            .contains_key(&ProtocolFeature::FunctionTools)
    );
    let mut config =
        SourceProtocolConfig::automatic("https://generativelanguage.googleapis.com/v1beta");
    config.merge_catalog(gemini);
    let routes = config
        .resolve(
            "https://generativelanguage.googleapis.com/v1beta",
            &["test".into(), "embed".into()],
            &[],
            WireApi::Gemini,
        )
        .unwrap();
    assert_eq!(routes.len(), WireApi::ALL_NATIVE.len());
    assert!(routes.iter().all(|route| route.model_ids == ["test"]));
}

#[test]
fn one_model_retains_all_declared_upstream_contracts_across_clients() {
    let models = vec!["mixed".into()];
    let mut config = SourceProtocolConfig::default();
    config.merge_catalog(catalog_capabilities(
        &json!({"data":[{
            "id":"mixed",
            "supported_endpoint_types":["responses", "messages"]
        }]}),
        42,
    ));

    let routes = config
        .resolve("https://example.test/v1", &models, &[], WireApi::Responses)
        .unwrap();
    assert_eq!(routes.len(), WireApi::ALL_NATIVE.len() * 2);
    let upstreams = routes
        .iter()
        .map(|route| route.adapter.upstream_protocol(route.wire_api).wire_api())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        upstreams,
        BTreeSet::from([WireApi::Responses, WireApi::Messages])
    );
    assert_eq!(
        routes
            .iter()
            .find(|route| route.wire_api == WireApi::Responses)
            .unwrap()
            .adapter,
        SourceAdapter::Native
    );
    assert_eq!(
        routes
            .iter()
            .find(|route| route.wire_api == WireApi::Messages)
            .unwrap()
            .adapter,
        SourceAdapter::Native
    );
}

#[test]
fn source_profile_preserves_additional_declared_endpoints() {
    let models = vec!["claude-test".into()];
    let mut config = SourceProtocolConfig::automatic("https://api.anthropic.com/v1");
    config.merge_catalog(catalog_capabilities(
        &json!({"data":[{
            "id":"claude-test",
            "supported_endpoint_types":["responses", "messages"]
        }]}),
        42,
    ));

    let routes = config
        .resolve(
            "https://api.anthropic.com/v1",
            &models,
            &[],
            WireApi::Responses,
        )
        .unwrap();
    let upstreams = routes
        .iter()
        .map(|route| route.adapter.upstream_protocol(route.wire_api).wire_api())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        upstreams,
        BTreeSet::from([WireApi::Responses, WireApi::Messages])
    );
}

#[test]
fn failed_generation_probe_does_not_remove_catalog_models() {
    let models = vec!["test".into()];
    let mut config = SourceProtocolConfig {
        capabilities: catalog_capabilities(
            &json!({"data":[{"id":"test","supported_endpoint_types":["responses"]}]}),
            1,
        ),
        ..Default::default()
    };
    config.capabilities.push(ModelEndpointCapability {
        model_id: "test".into(),
        upstream_wire_api: WireApi::Responses,
        status: CapabilityStatus::Confirmed,
        origin: CapabilityOrigin::GenerationProbe,
        checked_at_ms: 2,
        features: BTreeMap::from([(ProtocolFeature::Text, CapabilityStatus::Unsupported)]),
        reasoning_efforts: vec![],
        token_limits: Default::default(),
        service_tiers: None,
    });
    let resolved = config
        .resolve("https://example.test/v1", &models, &[], WireApi::Responses)
        .unwrap();
    assert_eq!(resolved.len(), WireApi::ALL_NATIVE.len());
    assert!(resolved.iter().all(|route| route.model_ids == ["test"]));
    assert!(
        resolved
            .iter()
            .any(|route| route.wire_api == WireApi::Responses)
    );
    let capabilities = config.effective_capabilities("https://example.test/v1", &models);
    let responses = capabilities
        .iter()
        .find(|observation| observation.upstream_wire_api == WireApi::Responses)
        .unwrap();
    assert_eq!(responses.origin, CapabilityOrigin::Catalog);
    assert_eq!(responses.status, CapabilityStatus::Declared);
    assert_ne!(
        responses.features.get(&ProtocolFeature::Text),
        Some(&CapabilityStatus::Unsupported)
    );
}

#[test]
fn successful_generation_probe_does_not_override_catalog_routes() {
    let models = vec!["test".into()];
    let mut config = SourceProtocolConfig {
        capabilities: catalog_capabilities(
            &json!({"data":[{"id":"test","supported_endpoint_types":["responses"]}]}),
            1,
        ),
        ..Default::default()
    };
    config.capabilities.push(ModelEndpointCapability {
        model_id: "test".into(),
        upstream_wire_api: WireApi::ChatCompletions,
        status: CapabilityStatus::Confirmed,
        origin: CapabilityOrigin::GenerationProbe,
        checked_at_ms: 2,
        features: BTreeMap::from([(ProtocolFeature::Text, CapabilityStatus::Confirmed)]),
        reasoning_efforts: vec![],
        token_limits: Default::default(),
        service_tiers: None,
    });

    let routes = config
        .resolve("https://example.test/v1", &models, &[], WireApi::Responses)
        .unwrap();
    assert!(routes.iter().all(|route| {
        route.adapter.upstream_protocol(route.wire_api).wire_api() == WireApi::Responses
    }));
    assert!(
        config
            .effective_capabilities("https://example.test/v1", &models)
            .iter()
            .all(|capability| capability.origin != CapabilityOrigin::GenerationProbe)
    );
}

#[test]
fn stored_participant_features_do_not_override_endpoint_identity() {
    let config = SourceProtocolConfig {
        capabilities: vec![ModelEndpointCapability {
            model_id: "synthetic-model".into(),
            upstream_wire_api: WireApi::Messages,
            status: CapabilityStatus::Declared,
            origin: CapabilityOrigin::Catalog,
            checked_at_ms: 1,
            features: BTreeMap::from([(ProtocolFeature::Text, CapabilityStatus::Unsupported)]),
            reasoning_efforts: vec![],
            token_limits: Default::default(),
            service_tiers: None,
        }],
        ..Default::default()
    };
    let routes = config
        .resolve(
            "https://example.test/v1",
            &["synthetic-model".into()],
            &[],
            WireApi::Responses,
        )
        .unwrap();
    assert_eq!(routes.len(), WireApi::ALL_NATIVE.len());
    assert!(routes.iter().all(
        |route| route.adapter.upstream_protocol(route.wire_api).wire_api() == WireApi::Messages
    ));
}

#[test]
fn old_configuration_ignores_legacy_mode_and_checks_probe_revision() {
    let mut config: SourceProtocolConfig = serde_json::from_value(json!({})).unwrap();
    let legacy: SourceProtocolConfig = serde_json::from_value(json!({"mode":"manual"})).unwrap();
    assert_eq!(legacy, SourceProtocolConfig::default());
    let observation = ModelEndpointCapability {
        model_id: "test".into(),
        upstream_wire_api: WireApi::Responses,
        status: CapabilityStatus::Confirmed,
        origin: CapabilityOrigin::GenerationProbe,
        checked_at_ms: 42,
        features: BTreeMap::new(),
        reasoning_efforts: vec![],
        token_limits: Default::default(),
        service_tiers: None,
    };
    config.invalidate("https://example.test/v1");
    assert!(!config.apply_probe(0, observation.clone()));
    assert!(config.apply_probe(1, observation));
    config.invalidate("https://other.test/v1");
    assert!(config.capabilities.is_empty());
}

#[test]
fn explicit_endpoint_and_service_profile_do_not_match_lookalikes() {
    assert_eq!(
        endpoint_url_protocol("https://example.test/custom/chat/completions"),
        Some(WireApi::ChatCompletions)
    );
    assert_eq!(
        service_protocol("https://openrouter.ai/api/v1"),
        Some(WireApi::Responses)
    );
    assert_eq!(
        service_protocol("https://openrouter.ai.example.test/v1"),
        None
    );
    assert_eq!(
        service_protocol("https://api.zenithmarket.dev/v1"),
        Some(WireApi::Responses)
    );
    assert_eq!(
        service_protocol("https://api.zenithmarket.dev.example.test/v1"),
        None
    );
}

#[test]
fn protocol_specific_roots_require_the_documented_origin_and_path() {
    for (url, expected) in [
        (
            "https://generativelanguage.googleapis.com/v1beta/openai/",
            Some(WireApi::ChatCompletions),
        ),
        (
            "https://generativelanguage.googleapis.com/v1beta/openai/models",
            Some(WireApi::ChatCompletions),
        ),
        (
            "https://api.deepseek.com/anthropic",
            Some(WireApi::Messages),
        ),
        (
            "https://api.deepseek.com/anthropic/v1/",
            Some(WireApi::Messages),
        ),
        ("https://generativelanguage.googleapis.com/v1beta", None),
        (
            "https://generativelanguage.googleapis.com/v1beta/openai/other",
            None,
        ),
        (
            "https://generativelanguage.googleapis.com:8443/v1beta/openai/",
            None,
        ),
        (
            "https://generativelanguage.googleapis.com.example.test/v1beta/openai/",
            None,
        ),
        ("https://example.test/anthropic", None),
    ] {
        assert_eq!(endpoint_url_protocol(url), expected, "{url}");
    }
}

#[test]
fn known_multi_protocol_service_declares_its_generation_endpoints() {
    let models = vec![
        "gpt-5.6-sol".into(),
        "claude-fable-5".into(),
        "gemini-3.8-flash".into(),
        "grok-4.6".into(),
    ];
    let mut config = SourceProtocolConfig::automatic("https://api.zenithmarket.dev/v1");
    config.capabilities.push(ModelEndpointCapability {
        model_id: "gpt-5.6-sol".into(),
        upstream_wire_api: WireApi::Responses,
        status: CapabilityStatus::Confirmed,
        origin: CapabilityOrigin::GenerationProbe,
        checked_at_ms: 42,
        features: BTreeMap::from([(ProtocolFeature::Text, CapabilityStatus::Confirmed)]),
        reasoning_efforts: vec![],
        token_limits: Default::default(),
        service_tiers: None,
    });

    let routes = config
        .resolve(
            "https://api.zenithmarket.dev/v1",
            &models,
            &[],
            WireApi::Responses,
        )
        .unwrap();

    assert_eq!(routes.len(), WireApi::ALL.len() * WireApi::ALL_NATIVE.len());
    for client in WireApi::ALL_NATIVE {
        let client_routes = routes
            .iter()
            .filter(|route| route.wire_api == client)
            .collect::<Vec<_>>();
        assert!(client_routes.iter().all(|route| route.model_ids == models));
        assert_eq!(
            client_routes
                .iter()
                .map(|route| route.adapter.upstream_protocol(client).wire_api())
                .collect::<BTreeSet<_>>(),
            BTreeSet::from(WireApi::ALL)
        );
    }
}

#[test]
fn direct_anthropic_service_uses_messages_for_every_client_contract() {
    let models = vec!["claude-sonnet-test".into()];
    let config = SourceProtocolConfig::automatic("https://api.anthropic.com/v1");
    let routes = config
        .resolve(
            "https://api.anthropic.com/v1",
            &models,
            &[],
            WireApi::Responses,
        )
        .unwrap();

    assert_eq!(routes.len(), WireApi::ALL_NATIVE.len());
    assert!(routes.iter().all(|route| {
        route.adapter.upstream_protocol(route.wire_api).wire_api() == WireApi::Messages
    }));
}

#[test]
fn direct_gemini_service_uses_generate_content_for_every_client_contract() {
    let models = vec!["gemini-flash-test".into()];
    let config =
        SourceProtocolConfig::automatic("https://generativelanguage.googleapis.com/v1beta");
    let routes = config
        .resolve(
            "https://generativelanguage.googleapis.com/v1beta",
            &models,
            &[],
            WireApi::Responses,
        )
        .unwrap();

    assert_eq!(routes.len(), WireApi::ALL_NATIVE.len());
    assert!(routes.iter().all(|route| {
        route.adapter.upstream_protocol(route.wire_api).wire_api() == WireApi::Gemini
    }));
}

fn reference_catalog() -> crate::model_metadata::ModelMetadataCatalog {
    crate::model_metadata::ModelMetadataCatalog::from_models_dev_json(
        r#"{
            "openai/gpt-test": {"name": "GPT Test", "family": "gpt"},
            "anthropic/claude-test": {"name": "Claude Test", "family": "claude"},
            "google/gemini-test": {"name": "Gemini Test", "family": "gemini"},
            "deepseek/deepseek-test": {"name": "DeepSeek Test", "family": "deepseek"}
        }"#,
    )
    .unwrap()
}

fn upstreams(routes: &[SourceProtocolBinding], model: &str) -> BTreeSet<WireApi> {
    routes
        .iter()
        .filter(|route| route.model_ids.iter().any(|id| id == model))
        .map(|route| route.adapter.upstream_protocol(route.wire_api).wire_api())
        .collect()
}

#[test]
fn relay_fast_autoroutes_shared_inventory_without_model_endpoint_fields() {
    use WireApi::{ChatCompletions, Gemini, Messages, Responses};
    let catalog = crate::model_metadata::ModelMetadataCatalog::from_models_dev_json(
        r#"{"openai/gpt-test":{},"anthropic/claude-test":{},"google/gemini-test":{},
             "xai/grok-test":{},"zhipuai/glm-test":{}}"#,
    )
    .unwrap();
    let cases: [(&str, &[WireApi]); 6] = [
        ("gpt-test", &[Responses, ChatCompletions]),
        ("claude-test", &[Messages, ChatCompletions]),
        ("gemini-test", &[Gemini, ChatCompletions]),
        ("grok-test", &[ChatCompletions]),
        ("glm-test", &[ChatCompletions]),
        ("unclassified-test", &[ChatCompletions]),
    ];
    let models = cases.iter().map(|(id, _)| (*id).into()).collect::<Vec<_>>();
    let bindings = [SourceProtocolBinding::legacy(Responses, &[])];
    let resolve = |url| {
        SourceProtocolConfig::automatic(url)
            .resolve_with_catalog(url, &models, &bindings, Responses, Some(&catalog))
            .unwrap()
    };
    for url in [
        "https://relay.fast/v1",
        "https://direct.relay-fast.com/v1/models",
        "https://ru.relay-fast.com",
    ] {
        let routes = resolve(url);
        for (model, protocols) in cases {
            assert_eq!(
                upstreams(&routes, model),
                protocols.iter().copied().collect(),
                "{url}: {model}"
            );
        }
    }
    for url in [
        "https://relay.fast.example.test/v1",
        "https://relay.fast:8443/v1",
        "https://relay.fast/custom/v1",
    ] {
        assert!(upstreams(&resolve(url), "gemini-test").is_empty(), "{url}");
    }
    assert_eq!(
        upstreams(&resolve("https://relay.fast/v1beta/models"), "gemini-test"),
        BTreeSet::from([Gemini])
    );
}

#[test]
fn relay_fast_catalog_evidence_and_pins_beat_the_service_profile() {
    use WireApi::{ChatCompletions, Gemini, Responses};
    let url = "https://relay.fast/v1";
    let model = "gemini-test";
    let models = [model.into()];
    let catalog = reference_catalog();
    let resolve = |config: &SourceProtocolConfig, url| {
        let routes = config
            .resolve_with_catalog(url, &models, &[], Responses, Some(&catalog))
            .unwrap();
        upstreams(&routes, model)
    };
    let mut config = SourceProtocolConfig::automatic(url);
    config.merge_catalog(catalog_capabilities(
        &json!({"data":[{"id":model,"supported_endpoint_types":["openai"]}]}),
        1,
    ));
    assert_eq!(resolve(&config, url), BTreeSet::from([ChatCompletions]));
    config.group_overrides.insert("google".into(), Gemini);
    assert!(resolve(&config, url).is_empty());
    config.group_overrides.clear();
    assert!(resolve(&config, "https://relay.fast/v1beta").is_empty());

    config.capabilities.retain_mut(|row| {
        if row.upstream_wire_api != ChatCompletions {
            return false;
        }
        row.origin = CapabilityOrigin::Manual;
        row.status = CapabilityStatus::Unsupported;
        true
    });
    assert_eq!(resolve(&config, url), BTreeSet::from([Gemini]));
}

#[test]
fn catalog_preferences_never_create_support_on_an_unknown_reseller() {
    let url = "https://reseller.example.test/v1";
    let models = ["gpt-test", "claude-test", "gemini-test", "deepseek-test"]
        .map(String::from)
        .to_vec();
    let routes = SourceProtocolConfig::automatic(url)
        .resolve_with_catalog(
            url,
            &models,
            &[],
            WireApi::ChatCompletions,
            Some(&reference_catalog()),
        )
        .unwrap();
    for model in ["gpt-test", "claude-test", "gemini-test", "deepseek-test"] {
        if model != "deepseek-test" {
            assert!(upstreams(&routes, model).is_empty(), "{model}");
            continue;
        }
        // One physical upstream for every harness, every client protocol served.
        assert_eq!(
            upstreams(&routes, model),
            BTreeSet::from([WireApi::ChatCompletions]),
            "{model}"
        );
        let clients = routes
            .iter()
            .filter(|route| route.model_ids.iter().any(|id| id == model))
            .map(|route| route.wire_api)
            .collect::<BTreeSet<_>>();
        assert_eq!(clients.len(), WireApi::ALL_NATIVE.len(), "{model}");
    }
}

#[test]
fn without_a_reference_catalog_the_previous_resolution_is_unchanged() {
    let url = "https://reseller.example.test/v1";
    let models = vec!["claude-test".to_string()];
    let config = SourceProtocolConfig::automatic(url);
    let plain = config
        .resolve(url, &models, &[], WireApi::ChatCompletions)
        .unwrap();
    let with_none = config
        .resolve_with_catalog(url, &models, &[], WireApi::ChatCompletions, None)
        .unwrap();
    assert_eq!(plain, with_none);
    assert_eq!(
        upstreams(&plain, "claude-test"),
        BTreeSet::from([WireApi::ChatCompletions])
    );
}

#[test]
fn explicit_source_endpoint_takes_priority_over_manufacturer_hint() {
    let url = "https://reseller.example.test/v1/chat/completions";
    let models = vec!["claude-test".to_string()];
    let routes = SourceProtocolConfig::automatic(url)
        .resolve_with_catalog(
            url,
            &models,
            &[],
            WireApi::Responses,
            Some(&reference_catalog()),
        )
        .unwrap();
    assert_eq!(
        upstreams(&routes, "claude-test"),
        BTreeSet::from([WireApi::ChatCompletions])
    );
    assert_eq!(routes.len(), WireApi::ALL_NATIVE.len());
}

#[test]
fn unsupported_native_protocol_does_not_fall_through_to_a_foreign_contract() {
    let url = "https://reseller.example.test/v1";
    let models = vec!["claude-test".to_string()];
    let mut config = SourceProtocolConfig::automatic(url);
    config.capabilities.push(ModelEndpointCapability {
        model_id: "claude-test".into(),
        upstream_wire_api: WireApi::Messages,
        status: CapabilityStatus::Unsupported,
        origin: CapabilityOrigin::Catalog,
        checked_at_ms: 1,
        features: BTreeMap::new(),
        reasoning_efforts: Vec::new(),
        token_limits: Default::default(),
        service_tiers: None,
    });
    let routes = config
        .resolve_with_catalog(
            url,
            &models,
            &[],
            WireApi::ChatCompletions,
            Some(&reference_catalog()),
        )
        .unwrap();
    assert!(routes.is_empty());
}

#[test]
fn responses_preference_yields_to_declared_source_evidence() {
    let url = "https://reseller.example.test/v1";
    let catalog = crate::model_metadata::ModelMetadataCatalog::from_models_dev_json(
        r#"{"deepseek/deepseek-test": {"name": "DeepSeek Test", "family": "deepseek"}}"#,
    )
    .unwrap();
    let models = vec!["deepseek-test".to_string()];
    let mut config = SourceProtocolConfig::automatic(url);
    config.capabilities.push(ModelEndpointCapability {
        model_id: "deepseek-test".into(),
        upstream_wire_api: WireApi::Messages,
        status: CapabilityStatus::Declared,
        origin: CapabilityOrigin::Catalog,
        checked_at_ms: 1,
        features: BTreeMap::new(),
        reasoning_efforts: Vec::new(),
        token_limits: Default::default(),
        service_tiers: None,
    });
    let routes = config
        .resolve_with_catalog(url, &models, &[], WireApi::Responses, Some(&catalog))
        .unwrap();
    assert_eq!(
        upstreams(&routes, "deepseek-test"),
        BTreeSet::from([WireApi::Messages])
    );
}

#[test]
fn rejected_legacy_native_protocol_does_not_enable_a_foreign_fallback() {
    let url = "https://reseller.example.test/v1";
    let models = vec!["claude-test".to_string()];
    let config = SourceProtocolConfig {
        capabilities: vec![ModelEndpointCapability {
            model_id: models[0].clone(),
            upstream_wire_api: WireApi::Messages,
            status: CapabilityStatus::Unsupported,
            origin: CapabilityOrigin::Catalog,
            checked_at_ms: 1,
            features: BTreeMap::new(),
            reasoning_efforts: Vec::new(),
            token_limits: Default::default(),
            service_tiers: None,
        }],
        ..SourceProtocolConfig::automatic(url)
    };
    let legacy = vec![SourceProtocolBinding {
        wire_api: WireApi::Messages,
        adapter: SourceAdapter::Native,
        reasoning_mode: MessagesReasoningMode::Disabled,
        cache_write_ttl: CacheWriteTtl::Provider,
        model_ids: models.clone(),
    }];
    let routes = config
        .resolve_with_catalog(
            url,
            &models,
            &legacy,
            WireApi::ChatCompletions,
            Some(&reference_catalog()),
        )
        .unwrap();
    assert!(routes.is_empty());
}

#[test]
fn rejected_endpoints_are_not_recreated_by_hints_or_fallback() {
    let url = "https://api.anthropic.com/v1/messages";
    let models = vec!["claude-test".to_string()];
    let config = SourceProtocolConfig {
        capabilities: WireApi::ALL
            .into_iter()
            .map(|upstream_wire_api| ModelEndpointCapability {
                model_id: models[0].clone(),
                upstream_wire_api,
                status: CapabilityStatus::Unsupported,
                origin: CapabilityOrigin::Catalog,
                checked_at_ms: 1,
                features: BTreeMap::new(),
                reasoning_efforts: Vec::new(),
                token_limits: Default::default(),
                service_tiers: None,
            })
            .collect(),
        ..SourceProtocolConfig::automatic(url)
    };
    let routes = config
        .resolve_with_catalog(
            url,
            &models,
            &[],
            WireApi::Responses,
            Some(&reference_catalog()),
        )
        .unwrap();
    assert!(routes.is_empty());
}
