mod pagination;
mod partial;

use super::fetch::parse_upstream_models;
use super::pricing::merge_route_model_price;
use super::*;
use crate::UpstreamProtocol;
use crate::WireApi;
use crate::{CapabilityOrigin, CapabilityStatus};
use axum::{Json, Router, routing::get};
use tokio::net::TcpListener;

#[test]
fn merges_generic_and_messages_prices_for_one_model() {
    let generic = ApiModelPriceOverride {
        input_micro_usd_per_million: 1,
        cached_input_micro_usd_per_million: Some(2),
        cache_write_5m_micro_usd_per_million: None,
        cache_write_1h_micro_usd_per_million: None,
        output_micro_usd_per_million: 3,
        ..Default::default()
    };
    let messages = ApiModelPriceOverride {
        cache_write_5m_micro_usd_per_million: Some(4),
        cache_write_1h_micro_usd_per_million: Some(5),
        ..generic
    };
    assert_eq!(merge_route_model_price(generic, messages), Some(messages));
    assert!(
        merge_route_model_price(
            generic,
            ApiModelPriceOverride {
                input_micro_usd_per_million: 99,
                ..messages
            }
        )
        .is_none()
    );
}

#[test]
fn discovered_schedules_merge_only_when_compatible() {
    use serde_json::json;

    let model = json!({
        "id": "synthetic-model",
        "inputMicroUsdPerMillion": 1_000_000,
        "outputMicroUsdPerMillion": 2_000_000
    });
    let plain = detected_model_price(&model).unwrap();
    for field in [
        "flex",
        "priority",
        "ultrafast",
        "above100k",
        "above128k",
        "above200k",
        "above272k",
        "above512k",
        "cacheWriteMicroUsdPerMillion",
        "cacheWrite5mMicroUsdPerMillion",
        "cacheWrite1hMicroUsdPerMillion",
    ] {
        let quoted = |rate: u64| {
            let mut model = model.clone();
            model[field] = if field.starts_with("above") {
                json!({ "priority": { "input": rate } })
            } else if field.starts_with("cacheWrite") {
                json!(rate)
            } else {
                json!({ "input": rate })
            };
            detected_model_price(&model).unwrap()
        };
        let price = quoted(0);
        let conflicting = quoted(4_000_000);
        assert_ne!(price, plain, "{field} has an explicit zero");
        for (left, right, expected) in [
            (plain, price, Some(price)),
            (price, plain, Some(price)),
            (price, price, Some(price)),
            (price, conflicting, None),
            (conflicting, price, None),
        ] {
            assert_eq!(merge_route_model_price(left, right), expected, "{field}");
        }
    }
}

#[test]
fn generic_model_catalog_retains_explicit_cache_write_windows() {
    let models = parse_upstream_models(
        UpstreamProtocol::Responses,
        &serde_json::json!({"data": [{
            "id": "claude-test",
            "inputCostMicrousdPerMillion": 1_000_000,
            "outputCostMicrousdPerMillion": 2_000_000,
            "promptCacheWriteCostsByTtl": { "5m": 1_250_000, "1h": 2_500_000 }
        }]}),
    )
    .unwrap();
    let price = models[0].1.as_ref().unwrap();
    assert_eq!(price.cache_write_5m_micro_usd_per_million, Some(1_250_000));
    assert_eq!(price.cache_write_1h_micro_usd_per_million, Some(2_500_000));
}

#[test]
fn compatible_catalog_protocols_do_not_invent_cache_write_windows() {
    for protocol in [
        UpstreamProtocol::Responses,
        UpstreamProtocol::ChatCompletions,
        UpstreamProtocol::Messages,
        UpstreamProtocol::GeminiGenerateContent,
    ] {
        let model = serde_json::json!({
            "id": "synthetic-model",
            "name": "models/synthetic-model",
            "supportedGenerationMethods": ["generateContent"],
            "inputMicroUsdPerMillion": 1_000_000,
            "outputMicroUsdPerMillion": 2_000_000,
            "cacheCreationInputCostMicrousdPerMillion": 0
        });
        let catalog = if protocol == UpstreamProtocol::GeminiGenerateContent {
            serde_json::json!({"models": [model]})
        } else {
            serde_json::json!({"data": [model]})
        };
        let models = parse_upstream_models(protocol, &catalog).unwrap();
        let price = models[0].1.as_ref().unwrap();
        assert_eq!(
            price.cache_write_micro_usd_per_million,
            Some(0),
            "{protocol:?}"
        );
        assert_eq!(
            price.cache_write_5m_micro_usd_per_million, None,
            "{protocol:?}"
        );
        assert_eq!(
            price.cache_write_1h_micro_usd_per_million, None,
            "{protocol:?}"
        );
    }
}

#[test]
fn native_gemini_catalog_requires_generate_content_capability() {
    let models = parse_upstream_models(
        UpstreamProtocol::GeminiGenerateContent,
        &serde_json::json!({"models": [
            {"name": "models/gemini-usable", "supportedGenerationMethods": ["generateContent"]},
            {"name": "models/gemini-unsupported", "supportedGenerationMethods": ["countTokens"]}
        ]}),
    )
    .unwrap();
    assert_eq!(models[0].0, "gemini-usable");
    assert_eq!(models.len(), 1);
}

#[test]
fn malformed_model_rows_are_not_a_valid_catalog() {
    for protocol in [
        UpstreamProtocol::Responses,
        UpstreamProtocol::ChatCompletions,
        UpstreamProtocol::Messages,
        UpstreamProtocol::GeminiGenerateContent,
        UpstreamProtocol::GeminiInteractions,
    ] {
        let valid = serde_json::json!({
            "id": "synthetic-model",
            "name": "models/synthetic-model",
            "supportedGenerationMethods": ["generateContent"]
        });
        assert!(
            parse_upstream_models(protocol, &serde_json::json!({"data": [], "models": []}))
                .unwrap()
                .is_empty()
        );
        for invalid in [
            serde_json::Value::Null,
            serde_json::json!(3),
            serde_json::json!("synthetic-model"),
            serde_json::json!([]),
            serde_json::json!({}),
            serde_json::json!({"id": 3, "name": 3}),
            serde_json::json!({"id": "", "name": ""}),
            serde_json::json!({"id": "   ", "name": "   "}),
            serde_json::json!({"id": "models/", "name": "models/"}),
        ] {
            for records in [
                serde_json::json!([invalid.clone()]),
                serde_json::json!([valid.clone(), invalid]),
            ] {
                let payload = serde_json::json!({"data": records, "models": records});
                assert!(
                    parse_upstream_models(protocol, &payload).is_none(),
                    "{protocol:?} accepted malformed inventory: {payload}"
                );
            }
        }
    }
}

#[tokio::test]
async fn valid_empty_catalog_is_successful() {
    let app = Router::new().route(
        "/v1/models",
        get(|| async { Json(serde_json::json!({"data": []})) }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let source = ProviderSource {
        id: "source-empty".into(),
        name: "Empty source".into(),
        base_url: format!("http://{address}/v1"),
        api_key: "secret".into(),
        wire_api: WireApi::Responses,
        models: Vec::new(),
        proxy_url: None,
    };

    let discovery = discover_source_models_and_protocol_bindings(&source, &[])
        .await
        .unwrap();
    assert!(discovery.models.is_empty());
    assert_eq!(discovery.protocol_bindings.len(), 1);
    assert!(discovery.protocol_bindings[0].model_ids.is_empty());
    server.abort();
}

#[tokio::test]
async fn pinned_endpoint_catalog_uses_its_protocol_instead_of_stale_bindings() {
    use axum::http::{HeaderMap, StatusCode};
    use serde_json::json;

    let app = Router::new().route(
        "/compat/v1/models",
        get(|headers: HeaderMap| async move {
            if headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                != Some("Bearer synthetic-key")
                || headers.contains_key("x-api-key")
            {
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"error":"wrong protocol"})),
                );
            }
            (StatusCode::OK, Json(json!({"data":[{"id":"chat-model"}]})))
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let source = ProviderSource {
        id: "pinned-source".into(),
        name: "Synthetic compatible source".into(),
        base_url: format!("http://{address}/compat/v1/chat/completions"),
        api_key: "synthetic-key".into(),
        wire_api: WireApi::Messages,
        models: vec!["old-model".into()],
        proxy_url: None,
    };
    let stale = SourceProtocolBinding::legacy(WireApi::Messages, &source.models);
    let discovery =
        discover_source_with_protocol_config(&source, &[stale], &SourceProtocolConfig::default())
            .await;
    server.abort();
    let discovery = discovery.unwrap();
    assert_eq!(discovery.models, ["chat-model"]);
    assert_eq!(discovery.protocol_bindings.len(), 1);
    assert_eq!(
        discovery.protocol_bindings[0].upstream_protocol(),
        UpstreamProtocol::ChatCompletions
    );
}

#[test]
fn apply_catalog_replaces_models_and_only_a_resolved_url() {
    let price = ApiModelPriceOverride {
        input_micro_usd_per_million: 1,
        cached_input_micro_usd_per_million: None,
        cache_write_5m_micro_usd_per_million: None,
        cache_write_1h_micro_usd_per_million: None,
        output_micro_usd_per_million: 2,
        ..Default::default()
    };
    let catalog = ModelEndpointCapability {
        model_id: "model-a".into(),
        upstream_wire_api: WireApi::Responses,
        status: CapabilityStatus::Declared,
        origin: CapabilityOrigin::Catalog,
        checked_at_ms: 10,
        features: BTreeMap::new(),
        reasoning_efforts: Vec::new(),
        token_limits: Default::default(),
        service_tiers: None,
    };
    let probe = ModelEndpointCapability {
        model_id: "old".into(),
        upstream_wire_api: WireApi::Responses,
        status: CapabilityStatus::Confirmed,
        origin: CapabilityOrigin::GenerationProbe,
        checked_at_ms: 1,
        features: BTreeMap::new(),
        reasoning_efforts: Vec::new(),
        token_limits: Default::default(),
        service_tiers: None,
    };
    let mut base_url = "https://kept.example/v1".to_string();
    let mut models = vec!["old".into()];
    let mut bindings = vec![SourceProtocolBinding::legacy(
        WireApi::ChatCompletions,
        &["old".into()],
    )];
    let mut config = SourceProtocolConfig {
        revision: 4,
        capabilities: vec![
            ModelEndpointCapability {
                model_id: "stale".into(),
                ..catalog.clone()
            },
            probe.clone(),
        ],
        endpoint_hint: Some(WireApi::ChatCompletions),
        credential_protocols: Some(vec![WireApi::ChatCompletions, WireApi::Responses]),
        group_overrides: BTreeMap::from([("anthropic".into(), WireApi::Messages)]),
    };
    let mut prices = BTreeMap::from([("old".into(), price)]);
    let resolved = SourceDiscovery {
        models: vec!["model-a".into()],
        protocol_bindings: vec![SourceProtocolBinding::legacy(
            WireApi::Responses,
            &["model-a".into()],
        )],
        resolved_base_url: Some("https://resolved.example/v1".into()),
        detected_model_prices: BTreeMap::from([("model-a".into(), price)]),
        capabilities: vec![catalog.clone()],
        ..Default::default()
    };

    resolved.apply_catalog(
        &mut base_url,
        &mut models,
        &mut bindings,
        &mut config,
        &mut prices,
    );

    assert_eq!(base_url, "https://resolved.example/v1");
    assert_eq!(models, ["model-a"]);
    assert_eq!(bindings, resolved.protocol_bindings);
    assert_eq!(prices, resolved.detected_model_prices);
    assert_eq!(config.revision, 4);
    assert_eq!(config.endpoint_hint, Some(WireApi::ChatCompletions));
    assert_eq!(
        config.credential_protocols,
        Some(vec![WireApi::ChatCompletions, WireApi::Responses])
    );
    assert_eq!(config.group_overrides["anthropic"], WireApi::Messages);
    assert_eq!(config.capabilities, vec![probe.clone(), catalog]);

    let unresolved = SourceDiscovery {
        models: vec!["model-b".into()],
        protocol_bindings: vec![SourceProtocolBinding::legacy(
            WireApi::Responses,
            &["model-b".into()],
        )],
        resolved_base_url: None,
        detected_model_prices: BTreeMap::new(),
        capabilities: Vec::new(),
        ..Default::default()
    };
    unresolved.apply_catalog(
        &mut base_url,
        &mut models,
        &mut bindings,
        &mut config,
        &mut prices,
    );

    assert_eq!(base_url, "https://resolved.example/v1");
    assert_eq!(models, ["model-b"]);
    assert_eq!(bindings, unresolved.protocol_bindings);
    assert!(prices.is_empty());
    assert_eq!(config.capabilities, vec![probe]);
}

#[test]
fn source_catalog_changed_follows_apply_catalog() {
    let price = ApiModelPriceOverride {
        input_micro_usd_per_million: 1,
        cached_input_micro_usd_per_million: None,
        cache_write_5m_micro_usd_per_million: None,
        cache_write_1h_micro_usd_per_million: None,
        output_micro_usd_per_million: 2,
        ..Default::default()
    };
    let mut base_url = "https://kept.example/v1".to_string();
    let mut models = vec!["model-a".into()];
    let mut bindings = vec![SourceProtocolBinding::legacy(
        WireApi::Responses,
        &["model-a".into()],
    )];
    let mut config = SourceProtocolConfig::default();
    let mut prices = BTreeMap::from([("model-a".into(), price)]);
    let before = SourceCatalogEvidence {
        base_url: &base_url,
        models: &models,
        protocol_bindings: &bindings,
        protocol_config: &config,
        detected_model_prices: &prices,
    };
    assert!(!source_catalog_changed(&before, &before));

    let same = SourceDiscovery {
        models: models.clone(),
        protocol_bindings: bindings.clone(),
        resolved_base_url: None,
        detected_model_prices: prices.clone(),
        capabilities: Vec::new(),
        ..Default::default()
    };
    let previous_base = base_url.clone();
    let previous_models = models.clone();
    let previous_bindings = bindings.clone();
    let previous_config = config.clone();
    let previous_prices = prices.clone();
    same.apply_catalog(
        &mut base_url,
        &mut models,
        &mut bindings,
        &mut config,
        &mut prices,
    );
    assert!(!source_catalog_changed(
        &SourceCatalogEvidence {
            base_url: &previous_base,
            models: &previous_models,
            protocol_bindings: &previous_bindings,
            protocol_config: &previous_config,
            detected_model_prices: &previous_prices,
        },
        &SourceCatalogEvidence {
            base_url: &base_url,
            models: &models,
            protocol_bindings: &bindings,
            protocol_config: &config,
            detected_model_prices: &prices,
        },
    ));

    let changed = SourceDiscovery {
        models: vec!["model-b".into()],
        resolved_base_url: Some("https://resolved.example/v1".into()),
        detected_model_prices: BTreeMap::new(),
        ..same
    };
    changed.apply_catalog(
        &mut base_url,
        &mut models,
        &mut bindings,
        &mut config,
        &mut prices,
    );
    assert!(source_catalog_changed(
        &SourceCatalogEvidence {
            base_url: &previous_base,
            models: &previous_models,
            protocol_bindings: &previous_bindings,
            protocol_config: &previous_config,
            detected_model_prices: &previous_prices,
        },
        &SourceCatalogEvidence {
            base_url: &base_url,
            models: &models,
            protocol_bindings: &bindings,
            protocol_config: &config,
            detected_model_prices: &prices,
        },
    ));
    assert_eq!(base_url, "https://resolved.example/v1");
    assert_eq!(models, ["model-b"]);
    assert!(prices.is_empty());
}
