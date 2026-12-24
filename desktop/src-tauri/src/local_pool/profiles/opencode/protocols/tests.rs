use super::*;
use zenith_relay_core::protocol::ModelProtocolRoute;

mod pooled_capabilities;
mod transport;

#[test]
fn pooled_sdk_selection_accepts_streaming_adapters_to_interactions() {
    let mut buffered = model("buffered-only", WireApi::Responses);
    for route in &mut buffered.protocol_routes {
        route.features.insert(
            zenith_relay_core::ProtocolFeature::Streaming,
            zenith_relay_core::CapabilityStatus::Unsupported,
        );
    }
    let interactions = model("interactions-bridged", WireApi::GeminiInteractions);
    let mut native_only = model("interactions-native-only", WireApi::GeminiInteractions);
    native_only.protocol_routes = vec![ModelProtocolRoute {
        client_wire_api: WireApi::GeminiInteractions,
        upstream_wire_api: WireApi::GeminiInteractions,
        features: BTreeMap::new(),
        reasoning_efforts: Vec::new(),
        token_limits: Default::default(),
    }];
    let supported = model("supported", WireApi::Messages);
    let models = [buffered, native_only, interactions, supported];
    let mut config = Map::new();
    let selected = apply(
        &mut config,
        "http://127.0.0.1:14998/v1",
        "synthetic",
        &models,
        Some(OpenCodeTransport::Auto),
    )
    .unwrap();
    assert_eq!(selected, ["interactions-bridged", "supported"]);
    for (_, id, _) in GROUPS {
        let Some(provider) = config["providers"].get(id) else {
            continue;
        };
        let configured = provider["models"].as_object().unwrap();
        assert!(!configured.contains_key("buffered-only"));
        assert!(!configured.contains_key("interactions-native-only"));
    }
    assert!(
        config["providers"][PROVIDER_ID]["models"]
            .get("interactions-bridged")
            .is_some()
    );
    assert!(
        config["providers"]["zenith-relay-messages"]["models"]
            .get("supported")
            .is_some()
    );
}

#[test]
fn direct_connection_chooses_a_streaming_native_protocol_and_rejects_an_empty_selection() {
    use zenith_relay_core::SourceProtocolBinding;
    let ids = ["opaque-model".to_owned()];
    let mut source = super::super::tests::source(vec![
        SourceProtocolBinding::legacy(WireApi::Responses, &ids),
        SourceProtocolBinding::legacy(WireApi::Messages, &ids),
    ]);
    source.models = ids.to_vec();
    let metadata =
        ModelMetadataCatalog::from_models_dev_json(r#"{"test/opaque-model":{}}"#).unwrap();
    source.protocol_config.capabilities = [
        (WireApi::Responses, "unsupported", 1000),
        (WireApi::Messages, "declared", 2000),
    ]
    .map(|(protocol, status, context)| {
        serde_json::from_value(json!({
            "modelId":"opaque-model","upstreamWireApi":protocol,"status":"declared",
            "origin":"catalog","checkedAtMs":1,"features":{"streaming":status},
            "tokenLimits":{"context":context,"output":context/10}
        }))
        .unwrap()
    })
    .to_vec();
    let mut config = Map::new();
    let exported = apply_source(&mut config, &source, "synthetic", &metadata, true).unwrap();
    assert_eq!(exported, ["opaque-model"]);
    assert!(
        config["providers"][PROVIDER_ID]["models"]
            .get("opaque-model")
            .is_none()
    );
    assert_eq!(
        config["providers"]["zenith-relay-messages"]["models"]["opaque-model"]["limit"],
        json!({"context":2000,"output":200})
    );
    for endpoint in &mut source.protocol_config.capabilities {
        endpoint.features.insert(
            zenith_relay_core::ProtocolFeature::Streaming,
            zenith_relay_core::CapabilityStatus::Unsupported,
        );
    }
    let original = config.clone();
    assert!(apply_source(&mut config, &source, "synthetic", &metadata, true).is_err());
    assert_eq!(config, original);
}

fn model(id: &str, native: WireApi) -> ModelSummary {
    let mut model = super::super::tests::model(id, true);
    model.protocol_routes = WireApi::ALL
        .into_iter()
        .map(|client| ModelProtocolRoute {
            client_wire_api: client,
            upstream_wire_api: native,
            features: BTreeMap::new(),
            reasoning_efforts: vec!["high".into()],
            token_limits: Default::default(),
        })
        .collect();
    model
}

#[test]
fn direct_profile_variants_follow_exact_endpoint_denials_and_effort_intersections() {
    use zenith_relay_core::{ModelEndpointCapability, SourceProtocolBinding};

    let metadata = ModelMetadataCatalog::from_models_dev_json(r#"{
        "test/opaque-model":{"reasoning":true,"reasoning_effort_levels":["low","medium","high"],"tool_call":true},
        "test/other-model":{"reasoning":true,"reasoning_effort_levels":["low","high"],"tool_call":true}
    }"#).unwrap();
    let ids = vec!["opaque-model".into(), "other-model".into()];
    for protocol in [WireApi::Responses, WireApi::Messages, WireApi::Gemini] {
        let mut source =
            super::super::tests::source(vec![SourceProtocolBinding::legacy(protocol, &ids)]);
        source.models = ids.clone();
        source.protocol_config.endpoint_hint = Some(protocol);
        let endpoint = |features, efforts| -> ModelEndpointCapability {
            serde_json::from_value(json!({
                "modelId":"opaque-model","upstreamWireApi":protocol,"status":"declared",
                "origin":"catalog","checkedAtMs":1,"features":features,"reasoningEfforts":efforts
            }))
            .unwrap()
        };
        let provider_id = GROUPS
            .iter()
            .find(|(wire, _, _)| *wire == protocol)
            .unwrap()
            .1;
        source.protocol_config.capabilities = vec![endpoint(
            json!({"function_tools":"unsupported"}),
            json!(["high", "max"]),
        )];
        let mut config = Map::new();
        apply_source(&mut config, &source, "synthetic", &metadata, false).unwrap();
        let models = &config["providers"][provider_id]["models"];
        let opaque = &models["opaque-model"]["capabilities"];
        assert_eq!(opaque["tools"], false);
        assert_eq!(
            opaque["reasoning"],
            json!({"supported":true,"effort":["high"]})
        );
        let other = &models["other-model"]["capabilities"];
        assert_eq!(other["tools"], true);
        assert_eq!(
            other["reasoning"],
            json!({"supported":true,"effort":["low","high"]})
        );

        source.protocol_config.capabilities = vec![endpoint(
            json!({"reasoning":"unsupported"}),
            json!(["high"]),
        )];
        apply_source(&mut config, &source, "synthetic", &metadata, false).unwrap();
        let model = &config["providers"][provider_id]["models"]["opaque-model"];
        assert_eq!(model["capabilities"]["tools"], true);
        assert_eq!(
            model["capabilities"]["reasoning"],
            json!({"supported":false})
        );
        assert!(model.get("variants").is_none());
        assert_eq!(
            metadata.capabilities_for("opaque-model").reasoning,
            Some(true)
        );
    }
}

#[test]
fn direct_profiles_keep_numeric_limits_scoped_to_the_selected_source_endpoint() {
    use zenith_relay_core::{ModelEndpointCapability, SourceProtocolBinding};

    let metadata = ModelMetadataCatalog::from_models_dev_json(
        r#"{
        "test/opaque-model":{
            "reasoning":true,"reasoning_effort_levels":["low","high"],"tool_call":true,
            "limit":{"context":128000,"input":96000,"output":32000}
        },
        "test/other-model":{"limit":{"context":64000,"input":48000,"output":16000}}
    }"#,
    )
    .unwrap();
    for protocol in [WireApi::Responses, WireApi::Messages] {
        let ids = vec!["opaque-model".into(), "other-model".into()];
        let mut source =
            super::super::tests::source(vec![SourceProtocolBinding::legacy(protocol, &ids)]);
        source.models = ids;
        source.wire_api = protocol;
        source.protocol_config.endpoint_hint = Some(protocol);
        let capability = |upstream, limits| -> ModelEndpointCapability {
            serde_json::from_value(json!({
                "modelId":"opaque-model","upstreamWireApi":upstream,
                "status":"unknown","origin":"catalog","checkedAtMs":1,
                "tokenLimits":limits
            }))
            .unwrap()
        };
        source.protocol_config.capabilities = vec![
            capability(
                protocol,
                json!({"context":32000,"input":24000,"output":8000}),
            ),
            capability(
                if protocol == WireApi::Responses {
                    WireApi::Messages
                } else {
                    WireApi::Responses
                },
                json!({"context":1000,"input":800,"output":200}),
            ),
        ];
        let provider_id = GROUPS
            .iter()
            .find(|(wire, _, _)| *wire == protocol)
            .unwrap()
            .1;
        let mut config = Map::new();
        apply_source(&mut config, &source, "synthetic", &metadata, false).unwrap();
        let models = &config["providers"][provider_id]["models"];
        let restricted = json!({"context":32000,"input":24000,"output":8000});
        let reference = json!({"context":128000,"input":96000,"output":32000});
        assert_eq!(models["opaque-model"]["limit"], restricted);
        assert_eq!(
            models["other-model"]["limit"],
            json!({"context":64000,"input":48000,"output":16000})
        );
        assert_eq!(
            models["opaque-model"]["capabilities"]["reasoning"]["supported"],
            true
        );
        assert_eq!(models["opaque-model"]["capabilities"]["tools"], true);
        assert_eq!(
            metadata.capabilities_for("opaque-model").context_limit,
            Some(128000)
        );

        source.protocol_config.capabilities = vec![capability(
            protocol,
            json!({"context":256000,"input":192000,"output":64000}),
        )];
        apply_source(&mut config, &source, "synthetic", &metadata, false).unwrap();
        // Fresh profiles use the current ceiling; existing windows stay editable.
        assert_eq!(
            config["providers"][provider_id]["models"]["opaque-model"]["limit"],
            restricted
        );
        let mut fresh = Map::new();
        apply_source(&mut fresh, &source, "synthetic", &metadata, false).unwrap();
        assert_eq!(
            fresh["providers"][provider_id]["models"]["opaque-model"]["limit"],
            reference
        );

        source.protocol_config.capabilities.clear();
        fresh.clear();
        apply_source(&mut fresh, &source, "synthetic", &metadata, false).unwrap();
        assert_eq!(
            fresh["providers"][provider_id]["models"]["opaque-model"]["limit"],
            reference
        );
    }
}

#[test]
fn direct_interactions_sources_require_an_sdk_supported_native_route() {
    use zenith_relay_core::SourceProtocolBinding;

    let mut source = super::super::tests::source(vec![
        SourceProtocolBinding::legacy(WireApi::GeminiInteractions, &["interactions-only".into()]),
        SourceProtocolBinding::legacy(WireApi::Responses, &["supported".into()]),
    ]);
    source.models = vec!["interactions-only".into(), "supported".into()];
    let mut config = Map::new();
    let metadata = ModelMetadataCatalog::empty();
    let exported = apply_source(&mut config, &source, "synthetic", &metadata, false).unwrap();
    assert_eq!(exported, ["supported"]);
    assert!(
        config["providers"][PROVIDER_ID]["models"]
            .get("supported")
            .is_some()
    );
    for (_, provider_id, _) in GROUPS {
        assert!(
            config["providers"][provider_id]["models"]
                .get("interactions-only")
                .is_none()
        );
    }

    source.models = vec!["interactions-only".into()];
    source.protocol_bindings.truncate(1);
    config.insert("model".into(), format!("{PROVIDER_ID}/supported").into());
    assert!(apply_source(&mut config, &source, "synthetic", &metadata, true).is_err());
    let exported = apply_source(&mut config, &source, "synthetic", &metadata, false).unwrap();
    assert!(exported.is_empty());
    assert!(!config.contains_key("model"));
    for (_, provider_id, _) in GROUPS {
        assert!(config["providers"].get(provider_id).is_none_or(|provider| {
            provider["models"]
                .as_object()
                .is_some_and(|models| models.is_empty())
        }));
    }
}

#[test]
fn groups_new_models_by_native_package_and_preserves_selection_and_settings() {
    let models = [
        model("open", WireApi::Responses),
        model("chat", WireApi::ChatCompletions),
        model("claude", WireApi::Messages),
        model("gemini", WireApi::Gemini),
    ];
    let mut config = Map::new();
    apply(
        &mut config,
        "http://127.0.0.1:14998/v1",
        "synthetic",
        &models,
        Some(OpenCodeTransport::Http),
    )
    .unwrap();
    for (_, id, package) in GROUPS {
        assert_eq!(config["providers"][id]["package"], package);
        assert_eq!(
            config["providers"][id]["models"].as_object().unwrap().len(),
            1
        );
    }
    assert_eq!(
        config["providers"]["zenith-relay-gemini"]["settings"]["baseURL"],
        "http://127.0.0.1:14998/v1beta"
    );
    // A previous Relay version pinned the native Messages model to the
    // Responses SDK. It must move to its native group and keep user edits.
    let providers = config.get_mut("providers").unwrap();
    providers["zenith-relay-messages"]["models"]
        .as_object_mut()
        .unwrap()
        .remove("claude");
    providers["zenith-relay"]["models"]["claude"] =
        json!({"name":"My model","settings":{"custom":true}});
    providers["zenith-relay"]["settings"]["timeout"] = 45000.into();
    config.insert("model".into(), "zenith-relay/claude#high".into());
    apply(
        &mut config,
        "http://127.0.0.1:14998/v1",
        "synthetic",
        &models,
        Some(OpenCodeTransport::Http),
    )
    .unwrap();
    assert_eq!(config["model"], "zenith-relay-messages/claude#high");
    assert!(
        config["providers"]["zenith-relay"]["models"]
            .get("claude")
            .is_none()
    );
    let moved = &config["providers"]["zenith-relay-messages"]["models"]["claude"];
    assert_eq!(moved["name"], "My model");
    assert_eq!(moved["settings"]["custom"], true);
    assert_eq!(
        config["providers"]["zenith-relay"]["settings"]["timeout"],
        45000
    );
}

#[test]
fn converted_only_models_keep_their_existing_provider() {
    let mut bridged = model("bridged", WireApi::Messages);
    bridged
        .protocol_routes
        .retain(|route| route.client_wire_api != WireApi::Messages);
    let mut config = Map::from_iter([(
        "providers".into(),
        json!({"zenith-relay-chat":{"models":{"bridged":{}}}}),
    )]);
    apply(
        &mut config,
        "http://127.0.0.1:14998/v1",
        "synthetic",
        &[bridged],
        Some(OpenCodeTransport::Auto),
    )
    .unwrap();
    assert!(
        config["providers"]["zenith-relay-chat"]["models"]
            .get("bridged")
            .is_some()
    );
    assert!(
        config["providers"]["zenith-relay"]["models"]
            .get("bridged")
            .is_none()
    );
}

#[test]
fn native_reasoning_describes_only_levels_the_protocol_can_send() {
    for (protocol, levels, expected) in [
        (
            WireApi::Messages,
            vec!["none", "minimal", "high", "xhigh", "max", "ultra"],
            json!({"supported":true,"effort":["none","high","xhigh","max"]}),
        ),
        (
            WireApi::Gemini,
            vec!["none", "minimal", "high", "max", "ultra"],
            json!({"supported":true,"toggle":true,"effort":["minimal","high"]}),
        ),
        (
            WireApi::Gemini,
            vec!["none"],
            json!({"supported":true,"toggle":true,"effort":[]}),
        ),
    ] {
        let mut model = model("synthetic-model", protocol);
        for route in &mut model.protocol_routes {
            route.reasoning_efforts = levels.iter().map(|effort| (*effort).to_owned()).collect();
        }
        let generated = model_config_for_protocol(&[model], protocol);
        assert_eq!(
            generated["synthetic-model"]["capabilities"]["reasoning"],
            expected
        );
        assert!(generated["synthetic-model"].get("variants").is_none());
    }
}

#[test]
fn direct_refresh_preserves_selection_and_narrows_reference_capabilities() {
    use zenith_relay_core::{
        CapabilityOrigin, CapabilityStatus, ModelEndpointCapability, ProtocolFeature,
        SourceProtocolBinding,
    };
    let ids = vec!["claude".into(), "gpt-test".into()];
    let mut source = super::super::tests::source(vec![
        SourceProtocolBinding::legacy(WireApi::Responses, &ids),
        SourceProtocolBinding::legacy(WireApi::Messages, &ids),
    ]);
    source
        .protocol_config
        .capabilities
        .push(ModelEndpointCapability {
            model_id: "claude".into(),
            upstream_wire_api: WireApi::Messages,
            status: CapabilityStatus::Declared,
            origin: CapabilityOrigin::Catalog,
            checked_at_ms: 1,
            features: BTreeMap::from([(
                ProtocolFeature::FunctionTools,
                CapabilityStatus::Unsupported,
            )]),
            reasoning_efforts: vec!["none".into(), "high".into()],
            token_limits: Default::default(),
            service_tiers: None,
        });
    let metadata = ModelMetadataCatalog::from_models_dev_json(r#"{
        "test/claude":{"reasoning":true,"reasoning_effort_levels":["none","low","high","ultra"],"tool_call":true}
    }"#).unwrap();
    let selected = json!({"providerID":"user-provider","model":"selected","variant":"fast"});
    let mut config = Map::from_iter([
        ("model".into(), selected.clone()),
        (
            "providers".into(),
            json!({"zenith-relay-messages":{"models":{"claude":{},"gpt-test":{}}}}),
        ),
    ]);
    apply_source(&mut config, &source, "synthetic", &metadata, false).unwrap();
    assert_eq!(config["model"], selected);
    let models = &config["providers"]["zenith-relay-messages"]["models"];
    // Refresh keeps the user's selection, while moving GPT to its native SDK.
    assert!(models.get("gpt-test").is_none());
    assert_eq!(models["claude"]["capabilities"]["tools"], false);
    assert_eq!(
        models["claude"]["capabilities"]["reasoning"],
        json!({"supported":true,"effort":["none","high"]})
    );
    let fallback_models = config["providers"]["zenith-relay"]["models"]
        .as_object()
        .unwrap();
    assert_eq!(fallback_models.len(), 3);
    assert!(fallback_models.contains_key("gpt-test"));
    assert!(fallback_models.contains_key("gpt-other"));
    assert!(fallback_models.contains_key("chat-only"));
}

#[test]
fn refresh_replaces_effort_list_and_keeps_manual_variants() {
    let mut supported = model("claude", WireApi::Messages);
    supported.catalog_provider = Some("anthropic".into());
    supported.catalog_reasoning = Some(true);
    supported.catalog_reasoning_effort_levels = vec!["high".into(), "ultra".into()];
    let mut unknown = model("unknown", WireApi::Responses);
    unknown.protocol_routes.clear();
    let variants = json!([
        {"id":"custom","settings":{"temperature":0.2}},
        {"id":"deliberate","settings":{"thinking":{"type":"enabled","budgetTokens":4096}}}
    ]);
    let mut config = Map::from_iter([(
        "providers".into(),
        json!({"zenith-relay-messages":{"models":{
            "claude": {
                "capabilities":{"reasoning":{"supported":true,"effort":["low"]}},
                "variants":variants,
            },
            "unknown": {},
        }}}),
    )]);
    apply(
        &mut config,
        "http://127.0.0.1:14998/v1",
        "synthetic",
        &[supported, unknown],
        Some(OpenCodeTransport::Auto),
    )
    .unwrap();
    let models = &config["providers"]["zenith-relay-messages"]["models"];
    assert_eq!(
        models["claude"]["capabilities"]["reasoning"],
        json!({"supported":true,"effort":["high"]})
    );
    assert_eq!(models["claude"]["variants"], variants);
    assert!(models.get("unknown").is_none());
}

#[test]
fn native_model_migration_tolerates_malformed_managed_provider_fields() {
    for target_provider in [
        json!("invalid"),
        json!({"models": "invalid", "name": "Custom"}),
    ] {
        let mut config = Map::from_iter([
            (
                "model".into(),
                json!({"providerID":"zenith-relay","model":"claude","variant":"high"}),
            ),
            (
                "providers".into(),
                json!({
                    "zenith-relay": {"models": {"claude": {"name": "My Claude", "settings": {"custom": true}}}},
                    "zenith-relay-messages": target_provider.clone(),
                    "user-provider": {"models": {"user-model": {"name": "Untouched"}}}
                }),
            ),
        ]);
        apply(
            &mut config,
            "http://127.0.0.1:14998/v1",
            "synthetic",
            &[model("claude", WireApi::Messages)],
            Some(OpenCodeTransport::Auto),
        )
        .unwrap();
        assert_eq!(
            config["model"],
            json!({"providerID":"zenith-relay-messages","model":"claude","variant":"high"})
        );
        let migrated = &config["providers"]["zenith-relay-messages"]["models"]["claude"];
        assert_eq!(migrated["name"], "My Claude");
        assert_eq!(migrated["settings"]["custom"], true);
        assert_eq!(
            config["providers"]["user-provider"]["models"]["user-model"]["name"],
            "Untouched"
        );
        if target_provider.is_object() {
            assert_eq!(
                config["providers"]["zenith-relay-messages"]["name"],
                "Custom"
            );
        }
    }
}
