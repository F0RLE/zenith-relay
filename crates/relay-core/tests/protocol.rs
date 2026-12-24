use zenith_relay_core::protocol::{DesktopCapabilities, RevealedAccountIdentity};

#[test]
fn desktop_capabilities_expose_local_features_without_server_negotiation() {
    let capabilities = DesktopCapabilities::current();
    for feature in [
        "accounts",
        "account_connectors_v1",
        "gemini_interactions_native_v1",
        "account_import_to_pool",
        "account_identity_reveal",
        "sources",
        "model_pricing",
        "profile_attach",
        "rotation_v3",
        "route_recovery_v1",
        "chatgpt_retry_until_available",
    ] {
        assert!(capabilities.features.contains(feature));
    }
    assert!(capabilities.features.contains("rotation_v3"));
    assert!(!capabilities.features.contains("rotation_v2"));
    assert!(!capabilities.features.contains("profile_key_rotation"));
    assert!(!capabilities.features.contains("backups"));
    let value = serde_json::to_value(capabilities).unwrap();
    assert_eq!(
        value.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["features", "accountConnectors"]
    );
    let connectors = value["accountConnectors"].as_array().unwrap();
    assert_eq!(connectors.len(), 3);
    assert_eq!(
        connectors[0]["alternateFlows"],
        serde_json::json!(["device_authorization"])
    );
    assert!(connectors[1].get("alternateFlows").is_none());
    assert_eq!(
        connectors
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["openai.codex", "openai.siwc", "openai.excel_bps"]
    );
    assert!(
        connectors
            .iter()
            .all(|item| item["providerFamily"] == "openai")
    );
    let legacy: DesktopCapabilities =
        serde_json::from_value(serde_json::json!({"features":["accounts"]})).unwrap();
    assert!(legacy.account_connectors.is_empty());
    assert!(legacy.features.contains("accounts"));
}

#[test]
fn revealed_account_identity_debug_output_is_redacted() {
    let identity = RevealedAccountIdentity {
        account_id: "account-1".into(),
        identity: "private@example.test".into(),
    };
    let debug = format!("{identity:?}");
    assert!(debug.contains("[redacted]"));
    assert!(!debug.contains("private@example.test"));
}

#[test]
fn every_named_key_route_keeps_its_issuer_path_and_sensitive_header_in_both_modes() {
    use zenith_relay_core::{
        ProviderSource, SourceConnector, SourceProtocolBinding, WireApi,
        providers::keys::{KEY_ENDPOINTS, KeyAccess, KeyConnector, VERTEX_ENDPOINT},
    };

    for endpoint in KEY_ENDPOINTS.iter().chain([&VERTEX_ENDPOINT]) {
        let issuer = endpoint.connector;
        let base = match issuer {
            KeyConnector::Vertex => {
                "https://us-central1-aiplatform.googleapis.com/v1/projects/fixture-project/locations/us-central1/publishers/google"
            }
            _ => endpoint.base_url,
        };
        let key = match issuer {
            KeyConnector::KimiCode => "sk-kimi-synthetic",
            KeyConnector::MinimaxPlan => "sk-cp-synthetic",
            _ => "synthetic-only",
        };
        let access = KeyAccess {
            connector: issuer,
            grant_expires_at_ms: (issuer == KeyConnector::Vertex).then_some(1000),
            extra_usage_disabled: endpoint.subscription,
            reserve_basis_points: 0,
        };
        access.validate_key(base, key).unwrap();
        assert!(access.validate_key(base, "").is_err());
        for &wire in endpoint.upstream {
            let source = ProviderSource {
                id: "fixture".into(),
                name: "fixture".into(),
                base_url: base.into(),
                api_key: key.into(),
                wire_api: wire,
                models: vec!["fixture-model".into()],
                proxy_url: None,
            };
            source.validate().unwrap();
            let binding = SourceProtocolBinding::legacy(wire, &source.models);
            let bindings = std::slice::from_ref(&binding);
            access.validate_routes(base, bindings).unwrap();
            let connector = SourceConnector::new(&source, bindings).unwrap();
            let (name, value) = connector.authorization(wire);
            let expected = match wire {
                WireApi::Messages
                    if matches!(
                        issuer,
                        KeyConnector::Anthropic
                            | KeyConnector::KimiCode
                            | KeyConnector::Minimax
                            | KeyConnector::MinimaxPlan
                    ) =>
                {
                    "x-api-key"
                }
                WireApi::Gemini | WireApi::GeminiInteractions if issuer == KeyConnector::Gemini => {
                    "x-goog-api-key"
                }
                _ => "authorization",
            };
            assert_eq!(name.as_str(), expected, "{issuer:?} {wire:?}");
            assert!(value.is_sensitive());
            assert_eq!(
                value.to_str().unwrap().starts_with("Bearer "),
                expected == "authorization"
            );
            assert!(!format!("{connector:?}").contains(key));
            for streaming in [false, true] {
                let url = connector
                    .endpoint(binding.key(), "fixture-model", streaming)
                    .unwrap();
                let leaf = match wire {
                    WireApi::Responses => "responses",
                    WireApi::ChatCompletions => "chat/completions",
                    WireApi::Messages => "messages",
                    WireApi::Gemini if streaming => {
                        "models/fixture-model:streamGenerateContent?alt=sse"
                    }
                    WireApi::Gemini => "models/fixture-model:generateContent",
                    WireApi::GeminiInteractions => "interactions",
                };
                assert_eq!(
                    url.as_str(),
                    format!("{base}/{leaf}"),
                    "{issuer:?} {wire:?}"
                );
            }
        }
    }
}
