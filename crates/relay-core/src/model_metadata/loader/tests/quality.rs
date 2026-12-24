use super::*;
use crate::model_metadata::{FieldConfidence, MODEL_CATALOG_SCHEMA};
use serde_json::json;

fn reply(server: &Server, source: usize, payload: Value) {
    server.reply(source, StatusCode::OK, &payload.to_string());
}

#[tokio::test]
async fn public_hosts_win_only_in_their_scope_and_never_supply_presets() {
    let server = Server::start().await;
    let cache = CacheDir::new();
    let loader = server.loader(&cache);
    let mut gateway = catalog_validation::reference_payload(5, "model", "max");
    let row = &mut gateway["data"][0];
    row["pricing"] = json!({"input":"not-metadata"});
    row["base_url"] = json!("https://never-use.invalid");
    row["reasoning_options"][0]["body"] = json!({"preset":"never-use"});
    row["reasoning_options"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"toggle"}));
    reply(&server, 5, gateway);
    let details = json!({
        "vercel":{"models":{"vendor/model":{
            "tool_call":false,"reasoning":true,"limit":{"context":8192,"output":1024},
            "reasoning_options":[{"type":"effort","values":["low"]}]
        }}},
        "cerebras":{"models":{"inference-only":{"tool_call":true,"limit":{"context":2048}}}}
    });
    reply(&server, 1, details);
    loader.refresh(true).await.unwrap();
    let snapshot = loader.snapshot();
    let host = snapshot.resolve("vercel/vendor/model").unwrap();
    assert_eq!(host.capabilities.tool_call, Some(true));
    assert_eq!(host.capabilities.context_limit, Some(4096));
    assert_eq!(host.capabilities.input_limit, None);
    assert!(host.capabilities.service_tiers.is_empty());
    assert_eq!(host.capabilities.reasoning_effort_levels, ["max"]);
    assert_eq!(host.capabilities.reasoning_methods.len(), 2);
    let efforts = &host.field_provenance["capabilities.reasoningEffortLevels"];
    assert_eq!(efforts.source, "vercel");
    assert_eq!(efforts.conflicts[0].value, json!(["low"]));
    let native = snapshot.capabilities_for("vendor/model");
    assert_eq!(native.context_limit, None);
    let inference = snapshot.capabilities_for("cerebras/inference-only");
    assert_eq!(inference.tool_call, Some(false));
    assert_eq!(
        snapshot.field_confidence("vercel/vendor/model", "capabilities.contextLimit"),
        Some(FieldConfidence::Disputed)
    );
    assert_eq!(
        snapshot.field_confidence("vercel/vendor/model", "capabilities.outputLimit"),
        Some(FieldConfidence::Direct)
    );
    let export = json!(snapshot.export_reference_catalog());
    assert_eq!(export["quality"]["chatAndResponses"]["limitConflicts"], 1);
    assert_eq!(export["quality"]["all"]["limitConflicts"], 2);
    assert!(!export.to_string().contains("never-use"));
    assert!(!export.to_string().contains("not-metadata"));
    let schema = serde_json::from_str(MODEL_CATALOG_SCHEMA).unwrap();
    assert!(jsonschema::is_valid(&schema, &export));
    server.reply(5, StatusCode::SERVICE_UNAVAILABLE, "");
    loader.refresh(true).await.unwrap();
    let stale = loader.snapshot();
    assert_eq!(
        stale.capabilities_for("vercel/vendor/model").context_limit,
        Some(8192)
    );
    assert_eq!(
        stale.field_confidence("vercel/vendor/model", "capabilities.contextLimit"),
        Some(FieldConfidence::Reference)
    );
    assert_eq!(
        stale.field_confidence("vercel/vendor/model", "capabilities.inputModalities"),
        Some(FieldConfidence::Stale)
    );
    server.reply(5, StatusCode::NOT_MODIFIED, "");
    loader.refresh(true).await.unwrap();
    let restored = loader.snapshot().capabilities_for("vercel/vendor/model");
    assert_eq!(restored.context_limit, Some(4096));
}

#[tokio::test]
async fn confidence_counts_independent_fresh_projects_and_tracks_revisions() {
    let server = Server::start().await;
    let cache = CacheDir::new();
    let loader = server.loader(&cache);
    let id = "vendor/model";
    let field = "capabilities.toolCall";
    reply(&server, 0, json!({id:{"tool_call":false}}));
    let details = json!({"vendor":{"models":{"model":{"tool_call":false}}}});
    reply(&server, 1, details);
    loader.refresh(true).await.unwrap();
    let confidence = || loader.snapshot().field_confidence(id, field);
    assert_eq!(confidence(), Some(FieldConfidence::Reference));
    for value in [1, 2] {
        let lite = json!({"model":{
            "litellm_provider":"vendor","supports_function_calling":false,
            "max_input_tokens":42,"unused":value
        }});
        reply(&server, 3, lite);
        loader.refresh(true).await.unwrap();
        let snapshot = loader.snapshot();
        let row = snapshot.resolve(id).unwrap();
        assert_eq!(row.field_provenance[field].corroborated_by, ["litellm"]);
        assert_eq!(confidence(), Some(FieldConfidence::Corroborated));
        assert_eq!(
            snapshot.field_confidence(id, "protocolPreferences"),
            Some(FieldConfidence::Policy)
        );
        assert_eq!(
            snapshot.field_confidence(id, "capabilities.inputLimit"),
            Some(FieldConfidence::Reference)
        );
        let origin = &row.field_provenance["capabilities.inputLimit"];
        assert_eq!(
            origin.revision.as_deref(),
            snapshot.sources["litellm"].revision.as_deref()
        );
        assert_eq!(*snapshot, *server.loader(&cache).snapshot());
    }
    server.reply(3, StatusCode::BAD_GATEWAY, "");
    loader.refresh(true).await.unwrap();
    assert_eq!(confidence(), Some(FieldConfidence::Reference));
    server.reply(3, StatusCode::NOT_MODIFIED, "");
    loader.refresh(true).await.unwrap();
    assert_eq!(confidence(), Some(FieldConfidence::Corroborated));
}

#[tokio::test]
async fn large_losses_need_the_same_revision_twice_and_do_not_block_other_sources() {
    let server = Server::start().await;
    let cache = CacheDir::new();
    let loader = server.loader(&cache);
    let baseline = |tools| {
        let rows = (0..24).map(|i| {
            let mut row = json!({"limit":{"context":1024},"reasoning":true});
            if tools {
                row["tool_call"] = true.into();
            }
            (format!("large/row-{i}"), row)
        });
        Value::Object(rows.collect())
    };
    reply(&server, 0, baseline(true));
    loader.refresh(false).await.unwrap();
    assert!(loader.last_change().is_none());
    let loader = server.loader(&cache);
    reply(&server, 0, baseline(false));
    let router = catalog_validation::reference_payload(2, "new", "low");
    reply(&server, 2, router);
    loader.refresh(true).await.unwrap();
    assert_eq!(loader.pending_confirmation(), ["models_dev"]);
    assert_eq!(loader.auxiliary_status("models_dev"), CatalogStatus::Stale);
    assert!(loader.snapshot().resolve("openrouter/vendor/new").is_some());
    let reopened = server.loader(&cache).snapshot();
    let supports_tools = |s: &ModelMetadataCatalog| s.capabilities_for("large/row-0").tool_call;
    assert_eq!(supports_tools(&reopened), Some(true));
    server.reply(0, StatusCode::NOT_MODIFIED, "");
    loader.refresh(true).await.unwrap();
    assert!(loader.pending_confirmation().is_empty());
    assert_eq!(supports_tools(&loader.snapshot()), Some(true));
    for context in [4096, 8192] {
        let replacement = json!({"large/row-0":{"limit":{"context":context}},"large/row-1":{}});
        server.reply(0, StatusCode::OK, &replacement.to_string());
        loader.refresh(true).await.unwrap();
        assert_eq!(loader.pending_confirmation(), ["models_dev"]);
        assert!(loader.snapshot().resolve("large/row-23").is_some());
    }
    let loader = server.loader(&cache);
    assert_eq!(loader.pending_confirmation(), ["models_dev"]);
    loader.refresh(true).await.unwrap();
    assert!(loader.pending_confirmation().is_empty());
    let snapshot = loader.snapshot();
    assert!(snapshot.resolve("large/row-23").is_none());
    assert_eq!(
        snapshot.capabilities_for("large/row-0").context_limit,
        Some(8192)
    );
    let delta = loader.last_change().unwrap();
    assert_eq!(delta.revision, snapshot.revision);
    assert_eq!((delta.added, delta.removed, delta.lost_limits), (0, 22, 1));
    assert_eq!(delta.large_limit_changes, 1);
    assert_eq!(delta.lost_capabilities, 2);
    assert_eq!(delta.removed_examples.len(), 8);
    assert_eq!(*snapshot, *server.loader(&cache).snapshot());
}

#[test]
fn service_tier_spellings_and_partial_effort_flags_are_not_disagreements() {
    let payload = |flag: &str| {
        let mut sources = std::array::from_fn(|_| None);
        sources[0] = Some(json!({"vendor/model":{
            "service_tiers":["priority"],
            "reasoning_options":[{"type":"effort","values":["low","high"]}],
            "limit":{"input":0,"output":"bad"}
        }}));
        sources[1] = Some(json!({"vendor":{"models":{"model":{
            "experimental":{"modes":{"fast":{"provider":{"body":{"service_tier":"priority"}}}}},
            "limit":{"output":100}
        }}}}));
        sources[3] = Some(json!({"model":{
            "litellm_provider":"vendor", (flag):true,"max_input_tokens":512
        }}));
        merge_payloads(sources, [false; SOURCE_COUNT]).unwrap()
    };
    let catalog = |flag: &str| {
        ModelMetadataCatalog::from_metadata_payload(payload(flag), None, &Default::default())
            .unwrap()
    };
    let compatible = catalog("supports_high_reasoning_effort");
    let row = compatible.resolve("vendor/model").unwrap();
    assert_eq!(row.capabilities.input_limit, Some(512));
    assert_eq!(row.capabilities.output_limit, Some(100));
    assert_eq!(row.capabilities.reasoning_effort_levels, ["low", "high"]);
    let effort = "capabilities.reasoningEffortLevels";
    assert!(row.field_provenance[effort].conflicts.is_empty());
    assert!(row.field_provenance[effort].corroborated_by.is_empty());
    let tiers = &row.field_provenance["capabilities.serviceTiers"];
    assert!(tiers.conflicts.is_empty());
    let divergent = catalog("supports_max_reasoning_effort");
    assert_eq!(divergent.quality.conflicts_by_field[effort], 1);
}

#[test]
fn host_feeds_reject_duplicate_scopes_including_prefixed_aliases() {
    for source in [5, 6] {
        let mut payload = catalog_validation::reference_payload(source, "model", "high");
        let mut duplicate = payload["data"][0].clone();
        let id = duplicate["id"].as_str().unwrap().to_ascii_uppercase();
        duplicate["id"] = format!("{}/{id}", SOURCES[source]).into();
        payload["data"].as_array_mut().unwrap().push(duplicate);
        assert!(!valid_source_payload(source, &payload));
    }
}
