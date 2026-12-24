use super::{
    OpenCodeTransport, PROVIDER_ID, ProviderSourceRecord, SourceAdapter, parse_jsonc, protocols,
    remove_managed_configuration, serialize_config, serialize_config_with_model_order,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use zenith_relay_core::{
    ModelContextPolicy, SourceProtocolBinding, WireApi,
    catalog::context_policy::ModelContextWindows, protocol::ModelSummary,
};

pub(super) fn source(bindings: Vec<SourceProtocolBinding>) -> ProviderSourceRecord {
    ProviderSourceRecord {
        key_access: None,
        purchase_cost_micro_usd: None,
        id: "source".into(),
        name: "Source".into(),
        enabled: true,
        in_pool: false,
        draining: false,
        base_url: "https://provider.example/v1".into(),
        secret_ref: "source:test".into(),
        pricing_provider: None,
        proxy_id: None,
        official_provider_family: None,
        wire_api: WireApi::Responses,
        protocol_config: Default::default(),
        protocol_bindings: bindings,
        models: vec![
            "gpt-test".into(),
            "gpt-other".into(),
            "chat-only".into(),
            "claude".into(),
        ],
        allowed_models: Vec::new(),
        excluded_models: Vec::new(),
        priority: 0,
        weight: 1,
        recovery_delay_seconds: 0,
        model_price_overrides: BTreeMap::new(),
        detected_model_prices: BTreeMap::new(),
        last_used_at: None,
        last_test_at: None,
        last_test_status: None,
        last_error: None,
        catalog_issue: None,
    }
}

pub(super) fn model(id: &str, enabled: bool) -> ModelSummary {
    ModelSummary {
        id: id.into(),
        protocol_routes: vec![zenith_relay_core::protocol::ModelProtocolRoute {
            client_wire_api: WireApi::Responses,
            upstream_wire_api: WireApi::Responses,
            features: BTreeMap::new(),
            reasoning_efforts: Vec::new(),
            token_limits: Default::default(),
        }],
        enabled,
        member_count: 1,
        codex_visible: enabled,
        codex_display_name: id.into(),
        catalog_provider: None,
        catalog_source_model_id: None,
        catalog_canonical_model_id: None,
        catalog_family: None,
        catalog_name: None,
        catalog_release_date: None,
        catalog_last_updated: None,
        catalog_status: None,
        catalog_capabilities: None,
        catalog_reasoning: None,
        catalog_reasoning_method: None,
        catalog_reasoning_effort_levels: Vec::new(),
        catalog_default_reasoning_effort: None,
        catalog_reasoning_budget_min_tokens: None,
        catalog_reasoning_budget_max_tokens: None,
        catalog_reasoning_budget_default_tokens: None,
        catalog_tool_call: None,
        catalog_structured_output: None,
        catalog_attachment: None,
        catalog_open_weights: None,
        catalog_input_modalities: Vec::new(),
        catalog_output_modalities: Vec::new(),
        catalog_context_limit: None,
        context: None,
        catalog_input_limit: None,
        catalog_output_limit: None,
        input_micro_usd_per_million: None,
        cached_input_micro_usd_per_million: None,
        cache_write_5m_micro_usd_per_million: None,
        cache_write_1h_micro_usd_per_million: None,
        cache_write_30m_micro_usd_per_million: None,
        cache_write_12h_micro_usd_per_million: None,
        cache_write_micro_usd_per_million: None,
        output_micro_usd_per_million: None,
        token_price: None,
        image_request_prices: Vec::new(),
        custom_price: false,
        reasoning_levels: Vec::new(),
        reasoning_supported_levels: Vec::new(),
        reasoning_allowed_levels: Vec::new(),
        reasoning_configurable: false,
        speed_supported: false,
        speed_tiers: Vec::new(),
        speed_tier: Default::default(),
        speed_configurable: false,
    }
}

#[test]
fn parses_comments_and_trailing_commas_without_changing_strings() {
    let value = parse_jsonc(
        r#"{
                // keep this URL exactly as written
                "url": "https://relay.example/v1//chat",
                "models": ["one", "two", /* after a value
                                            */ ],
                "note": "Ёж \" // /* ,]",
                "path": "C:\\", // trailing comma before closing the object
            }"#,
    )
    .unwrap();
    assert_eq!(value["url"], "https://relay.example/v1//chat");
    assert_eq!(value["models"], json!(["one", "two"]));
    assert_eq!(value["note"], r#"Ёж " // /* ,]"#);
    assert_eq!(value["path"], r"C:\");
}

#[test]
fn malformed_jsonc_does_not_join_tokens_or_erase_empty_entries() {
    for content in [
        r#"{"limit":1/* comment */2}"#,
        r#"{"enabled":tr/* comment */ue}"#,
        "{} /* unfinished comment",
        "{,}",
        "[,]",
        "[1, /* empty entry */ ,]",
        r#"{"limit": /* missing value */ ,}"#,
        r#"{"provider":{/* comment */,}}"#,
    ] {
        assert!(
            parse_jsonc(content).is_err(),
            "accepted malformed JSONC: {content}"
        );
    }
}

#[test]
fn keeps_prepared_catalog_order_and_excludes_disabled_models() {
    let models = vec![
        model("claude-opus-4-8", true),
        model("gpt-5.4", false),
        model("gemini-2.5-pro", true),
    ];
    let order = protocols::apply(
        &mut Map::new(),
        "http://127.0.0.1:14998/v1",
        "synthetic",
        &models,
        Some(OpenCodeTransport::Auto),
    )
    .unwrap();
    assert_eq!(order, ["claude-opus-4-8", "gemini-2.5-pro"]);
}

#[test]
fn configures_opencode_for_responses_tool_calls() {
    let metadata = super::ModelMetadataCatalog::from_models_dev_json(
        r#"{"test/tool-model":{"attachment":true,"tool_call":true,
        "modalities":{"input":["text","image"],"output":["text"]}}}"#,
    )
    .unwrap();
    let mut models = vec![model("tool-model", true)];
    zenith_relay_core::protocol::apply_model_metadata(&mut models, &metadata);
    let mut config = Map::new();
    protocols::apply(
        &mut config,
        "http://127.0.0.1:14998/v1",
        "synthetic",
        &models,
        Some(OpenCodeTransport::Http),
    )
    .unwrap();
    let provider = &config["providers"][PROVIDER_ID];
    assert!(config.get("provider").is_none());
    assert_eq!(
        provider["package"],
        "@opencode/ai/providers/openai-compatible/responses"
    );
    assert_eq!(provider["settings"]["baseURL"], "http://127.0.0.1:14998/v1");
    assert_eq!(provider["settings"]["apiKey"], "synthetic");
    assert_eq!(
        provider["models"]["tool-model"]["capabilities"],
        json!({"tools":true, "input":["text","image"], "output":["text"], "reasoning":{"supported":false}})
    );
    assert!(provider["models"]["tool-model"].get("variants").is_none());
}

fn responses_models(models: &[ModelSummary]) -> Map<String, Value> {
    super::model_config_for_protocol(models, WireApi::Responses)
}

#[test]
fn custom_context_without_output_survives_messages_profile_refresh() {
    let mut model = model("custom-model", true);
    let route = &mut model.protocol_routes[0];
    route.client_wire_api = WireApi::Messages;
    route.upstream_wire_api = WireApi::Messages;
    model.context = Some(
        ModelContextWindows::default().settings(ModelContextPolicy::Custom { tokens: 1_000_000 }),
    );
    let mut config = Map::new();
    let refresh = |config: &mut Map<String, Value>, model: &ModelSummary| {
        protocols::apply(
            config,
            "http://127.0.0.1:14998/v1",
            "synthetic",
            std::slice::from_ref(model),
            Some(OpenCodeTransport::Auto),
        )
        .unwrap();
    };
    refresh(&mut config, &model);
    let provider = "zenith-relay-messages";
    let saved = &mut config.get_mut("providers").unwrap()[provider]["models"]["custom-model"];
    assert_eq!(saved["limit"], json!({"context":1_000_000}));
    saved["limit"]["output"] = 4096.into();
    let variants = json!([{
        "id":"thinking","body":{"thinking":{"type":"enabled","budget_tokens":1024}}
    }]);
    saved["variants"] = variants.clone();
    model.protocol_routes[0].token_limits.context = Some(64_000);
    refresh(&mut config, &model);
    let updated = &config["providers"][provider]["models"]["custom-model"];
    assert_eq!(updated["limit"], json!({"context":64_000,"output":4096}));
    assert_eq!(updated["variants"], variants);
}

#[test]
fn direct_profile_emits_only_known_token_limits() {
    use zenith_relay_core::model_metadata::ModelCapabilities;

    let mut caps = ModelCapabilities {
        input_limit: Some(24_000),
        ..Default::default()
    };
    let direct = |caps: &ModelCapabilities| {
        super::direct_model_config("partial", caps, WireApi::ChatCompletions, None).unwrap()
    };
    assert_eq!(direct(&caps)["limit"], json!({"input":24_000}));
    caps.context_limit = Some(16_000);
    assert_eq!(
        direct(&caps)["limit"],
        json!({"context":16_000,"input":16_000})
    );
    caps.context_limit = None;
    caps.input_limit = None;
    caps.output_limit = Some(4096);
    assert_eq!(direct(&caps)["limit"], json!({"output":4096}));
}

#[test]
fn configured_context_windows_bound_both_input_and_output() {
    let mut model = model("bounded-model", true);
    model.catalog_capabilities = Some(zenith_relay_core::model_metadata::ModelCapabilities {
        context_limit: Some(32000),
        input_limit: Some(24000),
        output_limit: Some(8000),
        ..Default::default()
    });
    model.context = Some(
        ModelContextWindows {
            default_tokens: None,
            maximum_tokens: Some(32_000),
        }
        .settings(ModelContextPolicy::Custom { tokens: 1024 }),
    );
    let configured = responses_models(&[model]);
    assert_eq!(
        configured["bounded-model"]["limit"],
        json!({"context":1024,"input":1024,"output":1024})
    );
}

#[test]
fn model_capabilities_are_shared_by_pool_and_direct_source_configs() {
    let metadata = super::ModelMetadataCatalog::from_models_dev_json(
        r#"{
            "test/text-only": {"reasoning": true, "reasoning_effort_levels": ["low", "high"],
            "attachment": false, "tool_call": true,
            "modalities": {"input": ["text"], "output": ["text"]},
            "limit": {"context": 32000, "input": 24000, "output": 8000}}
        }"#,
    )
    .unwrap();
    let mut models = vec![model("text-only", true), model("unknown", true)];
    zenith_relay_core::protocol::apply_model_metadata(&mut models, &metadata);
    models[0].protocol_routes[0].reasoning_efforts = vec!["low".into(), "high".into()];
    let pooled = responses_models(&models);
    let mut direct = Map::new();
    let mut source = source(Vec::new());
    source.models = vec!["text-only".into(), "unknown".into()];
    protocols::apply_source(&mut direct, &source, "synthetic", &metadata, true).unwrap();
    assert_eq!(
        direct["providers"][PROVIDER_ID]["models"]
            .as_object()
            .unwrap(),
        &pooled
    );
    assert_eq!(
        pooled["text-only"]["capabilities"]["input"],
        json!(["text"])
    );
    assert_eq!(pooled["text-only"]["capabilities"]["tools"], true);
    assert_eq!(pooled["text-only"]["limit"]["context"], 32000);
    let reference_windows = ModelContextWindows {
        default_tokens: None,
        maximum_tokens: Some(32_000),
    };
    models[0].context =
        Some(reference_windows.settings(ModelContextPolicy::Custom { tokens: 16000 }));
    assert_eq!(
        responses_models(&models)["text-only"]["limit"]["context"],
        16000
    );
    assert_eq!(
        responses_models(&models)["text-only"]["limit"]["input"],
        16000
    );
    models[0].context = Some(reference_windows.settings(ModelContextPolicy::Short));
    assert_eq!(
        responses_models(&models)["text-only"]["limit"]["context"],
        8000
    );
    assert_eq!(
        responses_models(&models)["text-only"]["limit"]["input"],
        8000
    );
    models[0].context = Some(reference_windows.settings(ModelContextPolicy::Extended));
    assert_eq!(
        responses_models(&models)["text-only"]["limit"]["context"],
        32000
    );
    assert_eq!(
        responses_models(&models)["text-only"]["limit"]["input"],
        24000
    );
    let published_windows = ModelContextWindows {
        default_tokens: Some(12_000),
        maximum_tokens: Some(32_000),
    };
    models[0].context = Some(published_windows.settings(ModelContextPolicy::Short));
    assert_eq!(
        responses_models(&models)["text-only"]["limit"]["context"],
        12000
    );
    assert_eq!(
        responses_models(&models)["text-only"]["limit"]["input"],
        12000
    );
    models[0].context = Some(published_windows.settings(ModelContextPolicy::Extended));
    assert_eq!(
        responses_models(&models)["text-only"]["limit"]["context"],
        32000
    );
    models[0].context = Some(ModelContextWindows::default().settings(ModelContextPolicy::Extended));
    assert!(
        responses_models(&models)["text-only"]["limit"]
            .get("context")
            .is_none()
    );
    assert_eq!(
        pooled["unknown"]["capabilities"],
        json!({"tools":false, "input":["text"], "output":["text"], "reasoning":{"supported":false}})
    );
    assert!(pooled["unknown"].get("limit").is_none());
    models[0].reasoning_configurable = true;
    models[0].reasoning_allowed_levels = vec!["high".into(), "max".into()];
    let filtered = responses_models(&models);
    assert_eq!(
        filtered["text-only"]["capabilities"]["reasoning"],
        json!({"supported":true,"effort":["high"]})
    );
    // A pool preference cannot reintroduce an effort absent from this route.
    models[0].protocol_routes[0].reasoning_efforts = vec!["low".into()];
    assert_eq!(
        responses_models(&models)["text-only"]["capabilities"]["reasoning"],
        json!({"supported":true})
    );
}

#[test]
fn direct_source_models_include_all_native_protocols() {
    let source = source(vec![
        SourceProtocolBinding::legacy(
            WireApi::Responses,
            &["gpt-test".into(), "gpt-other".into(), "gpt-test".into()],
        ),
        SourceProtocolBinding::legacy(WireApi::ChatCompletions, &["chat-only".into()]),
    ]);

    let mut config = Map::new();
    let metadata = super::ModelMetadataCatalog::empty();
    let models =
        protocols::apply_source(&mut config, &source, "synthetic", &metadata, true).unwrap();
    assert_eq!(
        models,
        metadata.order_model_ids(["gpt-test", "gpt-other", "chat-only", "claude"])
    );
    assert!(
        config["providers"]["zenith-relay-chat"]["models"]
            .get("chat-only")
            .is_some()
    );
}

#[test]
fn direct_source_models_use_the_native_upstream_of_legacy_bridges() {
    let mut binding = SourceProtocolBinding::legacy(WireApi::Responses, &["claude".into()]);
    binding.adapter = SourceAdapter::ResponsesToMessages;
    let source = source(vec![binding]);
    let mut config = Map::new();
    let metadata = super::ModelMetadataCatalog::empty();
    protocols::apply_source(&mut config, &source, "synthetic", &metadata, true).unwrap();
    assert!(
        config["providers"]["zenith-relay-messages"]["models"]
            .get("claude")
            .is_some()
    );
    assert!(
        config["providers"]["zenith-relay"]["models"]
            .get("claude")
            .is_none()
    );
}

#[test]
fn empty_catalog_replaces_stale_models_without_touching_other_providers() {
    let mut config = serde_json::from_value(json!({
        "model": format!("{PROVIDER_ID}/stale-model"),
        "providers": {
            PROVIDER_ID: { "models": { "stale-model": {} } },
            "anthropic": { "name": "Claude" }
        }
    }))
    .unwrap();

    protocols::apply(
        &mut config,
        "http://127.0.0.1:14998/v1",
        "synthetic",
        &[],
        None,
    )
    .unwrap();

    assert_eq!(
        config["providers"][PROVIDER_ID]["models"],
        Value::Object(Map::new())
    );
    assert!(config["providers"].get("anthropic").is_some());
    assert!(config.get("model").is_none());
}

#[test]
fn reconnect_replaces_only_legacy_relay_entries() {
    let foreign_legacy = json!({"npm":"@ai-sdk/openai","options":{"apiKey":"synthetic-other"}});
    let foreign_native = json!({"name":"Unchanged","settings":{"apiKey":"synthetic-newer"}});
    let mut config = json!({
        "provider": {
            "zenith-relay": {"npm":"@ai-sdk/openai","models":{"test-model":{}}},
            "zenith-relay-gemini": {"npm":"@ai-sdk/google","models":{"stale-model":{}}},
            "foreign-legacy": foreign_legacy,
        },
        "providers": {"foreign-native": foreign_native},
        "model": "zenith-relay/test-model#high",
        "default_agent": "custom",
    })
    .as_object()
    .unwrap()
    .clone();
    let url = "http://127.0.0.1:14998/v1";
    protocols::apply(
        &mut config,
        url,
        "synthetic-relay",
        &[model("test-model", true)],
        Some(OpenCodeTransport::Auto),
    )
    .unwrap();
    assert_eq!(config["provider"], json!({"foreign-legacy":foreign_legacy}));
    assert_eq!(config["providers"]["foreign-native"], foreign_native);
    assert_eq!(config["providers"][PROVIDER_ID]["settings"]["baseURL"], url);
    assert!(
        config["providers"][PROVIDER_ID]["models"]
            .get("test-model")
            .is_some()
    );
    assert!(config["providers"].get("zenith-relay-gemini").is_none());
    assert_eq!(config["model"], "zenith-relay/test-model#high");
    assert_eq!(config["default_agent"], "custom");
}

#[test]
fn removing_a_missing_original_only_removes_relay_configuration() {
    let mut config = serde_json::from_value(json!({
        "model": {"providerID":PROVIDER_ID,"model":"gpt-5.6-sol","variant":"high"},
        "providers": {
            PROVIDER_ID: { "name": "Relay" },
            "other-native": { "name": "Native" }
        },
        "provider": {
            "zenith-relay-gemini": { "name": "Old Relay" },
            "anthropic": { "name": "Claude" }
        },
        "theme": "dark"
    }))
    .unwrap();

    assert!(remove_managed_configuration(&mut config));
    assert_eq!(config.get("model"), None);
    assert_eq!(config.get("theme"), Some(&json!("dark")));
    assert_eq!(config["provider"], json!({"anthropic":{"name":"Claude"}}));
    assert_eq!(
        config["providers"],
        json!({"other-native":{"name":"Native"}})
    );
}

#[test]
fn serializes_native_models_in_catalog_order_without_reordering_reasoning() {
    let config = json!({
        "providers": {
            "zenith-relay": {
                "models": {
                    "alpha": {},
                    "zeta": {"capabilities": {"reasoning": {
                        "supported": true, "effort": ["low","xhigh","max"]
                    }}}
                }
            }
        }
    });
    let serialized = serialize_config_with_model_order(
        config.as_object().unwrap(),
        &["zeta".into(), "alpha".into()],
    )
    .unwrap();
    assert_eq!(object_keys_after(&serialized, "models"), ["zeta", "alpha"]);
    assert_eq!(parse_jsonc(&serialized).unwrap(), config);

    let plain = json!({"b": 1, "a": {"z": true, "m": [1, {"q": 2, "p": 3}]}});
    assert_eq!(
        serialize_config(plain.as_object().unwrap()).unwrap(),
        serde_json::to_string_pretty(&plain).unwrap()
    );
}

fn object_keys_after(json: &str, name: &str) -> Vec<String> {
    let marker = format!("\"{name}\"");
    let marker_at = json.find(&marker).unwrap();
    let object_at = json[marker_at + marker.len()..].find('{').unwrap() + marker_at + marker.len();
    let mut keys = Vec::new();
    let mut depth = 0_usize;
    let mut index = object_at;
    let bytes = json.as_bytes();
    while index < bytes.len() {
        match bytes[index] {
            b'"' => {
                let mut end = index + 1;
                let mut escaped = false;
                while end < bytes.len() {
                    match bytes[end] {
                        b'\\' if !escaped => escaped = true,
                        b'"' if !escaped => break,
                        _ => escaped = false,
                    }
                    end += 1;
                }
                let token = json[index + 1..end].to_owned();
                let mut after = end + 1;
                while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                    after += 1;
                }
                if depth == 1 && after < bytes.len() && bytes[after] == b':' {
                    keys.push(token);
                }
                index = end + 1;
            }
            b'{' | b'[' => {
                depth += 1;
                index += 1;
            }
            b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
                index += 1;
            }
            _ => index += 1,
        }
    }
    keys
}
