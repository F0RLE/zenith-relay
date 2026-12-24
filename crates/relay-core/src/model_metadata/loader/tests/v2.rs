use super::*;
use crate::model_metadata::{MODEL_CATALOG_SCHEMA, ReasoningMethod};
use serde_json::json;

#[tokio::test]
async fn aggregates_scoped_controls_and_api_details_without_importing_transport_configuration() {
    let server = Server::start().await;
    let cache = CacheDir::new();
    let loader = server.loader(&cache);
    let mut v2 = reference_payload_v2("model", "high");
    let row = &mut v2["vendor"]["models"]["model"];
    row["modalities"] =
        json!({"input":["text","image/jpeg","image/png","application/pdf"],"output":["text"]});
    row["recommended_api"] = json!("responses");
    row["experimental"] = json!({"modes":{
        "pro":{"body":{"reasoning":{"mode":"pro"},"unrelated":"not-a-preset"}},
        "fast":{"body":{"speed":"fast"}}
    }});
    row["api"] = json!({
        "responses":{"base_url":"https://never-use.invalid","capabilities":{
            "system_updates":true,"tools":{"strict":true,"search":true,"updates":[],"async":false}
        }},
        "chat-completions":{"compatibility":{"reasoning_field":"reasoning_content","max_tokens_field":"max_tokens"}}
    });
    row["capabilities"] = json!({
        "tools":{"supported":true},"system_updates":false,"temperature":false,
        "cache":{"implicit":true,"explicit":{"min_tokens":1024,"ttl":["5m","junk","1h"],"max_breakpoints":4}},
        "reasoning":{"supported":true,"toggle":true,"effort":["low","medium","high","future-effort"],
                     "budget":{"min":512,"max":8192}, "default":{"type":"effort","value":"high"}}
    });
    v2["openai-codex"] = json!({"id":"openai-codex","models":{"model":{
        "id":"model","canonical_id":"vendor/model","api":{"responses":{}},
        "capabilities":{"tools":{"supported":false},"reasoning":{"supported":true,"effort":["max","ultra","persistent"]}}
    }}});
    server.reply(4, StatusCode::OK, &v2.to_string());
    server.reply(
        3,
        StatusCode::OK,
        &json!({"model":{
            "litellm_provider":"vendor","supports_adaptive_thinking":true,
            "supports_web_search":true,"supports_mid_conversation_system":false,
            "prompt_cache_min_tokens":2048,"supports_video_input":true,
            "successor_model":"successor","deprecation_date":"2028-01-01"
        }})
        .to_string(),
    );
    loader.refresh(false).await.unwrap();
    let snapshot = loader.snapshot();
    let row = snapshot.resolve("vendor/model").unwrap();
    let caps = &row.capabilities;
    assert_eq!(caps.adaptive_thinking, Some(true));
    assert_eq!(caps.interleaved_system, Some(false));
    assert_eq!(caps.reasoning_method, Some(ReasoningMethod::Effort));
    assert_eq!(
        caps.reasoning_methods,
        [
            ReasoningMethod::Effort,
            ReasoningMethod::BudgetTokens,
            ReasoningMethod::Toggle
        ]
    );
    assert_eq!(caps.reasoning_effort_levels, ["low", "medium", "high"]);
    assert_eq!(caps.default_reasoning_effort.as_deref(), Some("high"));
    assert_eq!(caps.reasoning_budget_min_tokens, Some(512));
    assert_eq!(caps.reasoning_budget_max_tokens, Some(8192));
    assert_eq!(caps.input_modalities, ["text", "image", "pdf"]);
    assert_eq!(caps.temperature, Some(false));
    assert_eq!(caps.reasoning_modes, ["pro"]);
    assert!(caps.service_tiers.is_empty());
    assert_eq!(
        snapshot.reasoning_levels_for("model"),
        ["low", "medium", "high"]
    );
    let subscription = snapshot.resolve("openai-codex/model").unwrap();
    assert_eq!(subscription.capabilities.reasoning_effort_levels, ["max"]);
    assert_eq!(subscription.capabilities.tool_call, Some(false));
    assert_eq!(subscription.capabilities.input_limit, None);
    assert_eq!(
        subscription.canonical_model_id.as_deref(),
        Some("vendor/model")
    );
    let details = row.details.as_deref().unwrap();
    assert_eq!(details.web_search, Some(true));
    assert_eq!(details.prompt_cache_min_tokens, Some(2048));
    assert_eq!(details.input_formats.len(), 4);
    assert_eq!(details.cache[1].ttl, ["5m", "1h"]);
    assert_eq!(details.cache[1].min_tokens, Some(1024));
    assert_eq!(details.successor_model.as_deref(), Some("successor"));
    assert_eq!(details.deprecation_date.as_deref(), Some("2028-01-01"));
    let api = |id: &str| details.apis.iter().find(|api| api.protocol == id).unwrap();
    assert_eq!(api("responses").system_updates, Some(true));
    assert_eq!(api("responses").tool_async, Some(false));
    assert_eq!(api("responses").tool_updates, Some(vec![]));
    assert_eq!(api("chat-completions").system_updates, Some(false));
    assert_eq!(api("chat-completions").tool_search, None);
    assert_eq!(
        api("chat-completions").reasoning_field.as_deref(),
        Some("reasoning_content")
    );
    let origin = &row.field_provenance["details.apis"];
    assert_eq!(origin.source, "models_dev_v2");
    assert_eq!(
        origin.revision.as_deref(),
        snapshot.sources["models_dev_v2"].revision.as_deref()
    );
    assert_eq!(row.field_provenance["details.webSearch"].source, "litellm");
    let export = json!(snapshot.export_reference_catalog());
    assert!(!export.to_string().contains("never-use.invalid"));
    assert!(!export.to_string().contains("not-a-preset"));
    assert!(jsonschema::is_valid(
        &serde_json::from_str(MODEL_CATALOG_SCHEMA).unwrap(),
        &export
    ));
    assert_eq!(*snapshot, *server.loader(&cache).snapshot());
}

#[tokio::test]
async fn stale_v2_yields_to_fresh_v1_and_recovers_after_304() {
    let cache = CacheDir::new();
    let server = Server::start().await;
    let loader = server.loader(&cache);
    server.reply(
        4,
        StatusCode::OK,
        &reference_payload_v2("model", "max").to_string(),
    );
    loader.refresh(false).await.unwrap();
    assert_eq!(
        loader.snapshot().reasoning_levels_for("vendor/model"),
        ["max"]
    );
    let mut damaged = reference_payload_v2("model", "minimal");
    damaged["vendor"]["models"]["model"]["id"] = json!("other");
    server.reply(4, StatusCode::OK, &damaged.to_string());
    loader.refresh(true).await.unwrap();
    assert_eq!(
        loader.auxiliary_status("models_dev_v2"),
        CatalogStatus::Stale
    );
    assert_eq!(
        server
            .loader(&cache)
            .snapshot()
            .reasoning_levels_for("vendor/model"),
        ["low", "high"]
    );
    server.reply(4, StatusCode::NOT_MODIFIED, "");
    loader.refresh(true).await.unwrap();
    assert_eq!(
        loader.snapshot().reasoning_levels_for("vendor/model"),
        ["max"]
    );
}

#[test]
fn router_obligation_is_not_a_toggle_default_or_a_strict_schema() {
    let router = json!({"data":[
        {"id":"vendor/model","reasoning":{"mandatory":true,"default_enabled":true,
         "supported_efforts":["none","medium"]},"supported_parameters":["response_format","reasoning"]},
        {"id":"vendor/optional","reasoning":{"mandatory":false,"default_enabled":true}}
    ]});
    let payload = merge_payloads(
        [
            Some(json!({"vendor/model":{"reasoning":false}})),
            None,
            Some(router),
            None,
            None,
            None,
            None,
        ],
        [false; SOURCE_COUNT],
    )
    .unwrap();
    let snapshot =
        ModelMetadataCatalog::from_metadata_payload(payload, None, &Default::default()).unwrap();
    let row = snapshot.resolve("openrouter/vendor/model").unwrap();
    assert_eq!(row.capabilities.reasoning_mandatory, Some(true));
    assert_eq!(row.capabilities.reasoning_effort_levels, ["medium"]);
    assert_eq!(row.capabilities.structured_output, Some(false));
    assert_eq!(row.details.as_ref().unwrap().response_format, Some(true));
    assert_eq!(
        snapshot
            .capabilities_for("vendor/model")
            .reasoning_mandatory,
        None
    );
    let optional = snapshot.capabilities_for("openrouter/vendor/optional");
    assert_eq!(optional.reasoning_default_enabled, Some(true));
    assert_eq!(optional.reasoning_mandatory, Some(false));
    assert_eq!(optional.reasoning_method, None);
}

#[test]
fn subscription_only_models_require_the_exact_namespace_and_public_links_are_bounded() {
    let payload = json!({
        "openai-chatgpt/only": {"reasoning":true,"reasoning_effort_levels":["max","ultra"]},
        "google-ai-plan/unique": {"reasoning":true},
        "vendor/sample": {
            "links":[{"url":"https://example.com/docs"},{"url":"file:///not-public"}],
            "benchmarks":[
                {"name":"test","score":12.5,"source":"https://example.com/score"},
                {"name":"other","score":"missing","source":"https://example.com/score"}
            ],
            "deprecation_date":"2026-02-31",
            "successor_model":"other",
            "description":"x".repeat(1025)
        }
    });
    let catalog = ModelMetadataCatalog::from_models_dev_json(&payload.to_string()).unwrap();
    assert!(catalog.resolve("only").is_none());
    assert!(catalog.resolve("unique").is_none());
    assert_eq!(catalog.reasoning_levels_for("openai-chatgpt/only"), ["max"]);
    let details = catalog
        .resolve("vendor/sample")
        .unwrap()
        .details
        .as_ref()
        .unwrap();
    assert_eq!(details.links.len(), 1);
    assert_eq!(details.benchmarks.len(), 1);
    assert_eq!(details.description, None);
    assert_eq!(details.deprecation_date, None);
    assert!(catalog.resolve("other").is_none());
}
