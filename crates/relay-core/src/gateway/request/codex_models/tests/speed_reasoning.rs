use super::*;
use serde_json::json;

#[test]
fn unknown_reference_modes_do_not_invent_speeds_from_account_fields() {
    use crate::gateway::request::normalization::ServiceTierPolicy;

    let models = ["gpt-future", "gpt-another-synthetic"];
    let runtime =
        native_catalog_test_runtime_with_accounts(None, None, &["native-account"], &models);
    let key = runtime.authenticate_secret("secret").unwrap();
    let visible = runtime.visible_models(&key, &[WireApi::Responses], 0);
    for fields in [
        json!({}),
        json!({"service_tiers": [], "additional_speed_tiers": []}),
        json!({"service_tiers": null, "additional_speed_tiers": "invalid"}),
        json!({"service_tiers": [{"id":"unrelated"}], "default_service_tier": "unrelated"}),
    ] {
        let sparse = json!({"models": models.iter().map(|id| {
            let mut row = fields.clone();
            row["slug"] = json!(id);
            row
        }).collect::<Vec<_>>()});
        runtime.remember_codex_model_manifest("native-account", sparse.clone(), now_ms());
        let response = build_codex_models_response_from_manifests(
            &runtime,
            &key,
            &visible,
            [("native-account".into(), sparse)],
        )
        .unwrap();
        assert_eq!(response["models"].as_array().unwrap().len(), models.len());
        for model in response["models"].as_array().unwrap() {
            let id = model["slug"].as_str().unwrap();
            assert!(models.contains(&id));
            assert_eq!(model["service_tiers"], json!([]));
            assert_eq!(model["additional_speed_tiers"], json!([]));
            assert!(model.get("default_service_tier").is_none());
            let mut request = json!({"model": id, "service_tier": "ultrafast"});
            let policy = ServiceTierPolicy::pool_owned(&request);
            let selected = policy.selected_tier();
            assert_eq!(selected, DefaultServiceTier::Ultrafast);
            policy.prepare_for_candidate(&mut request, selected, WireApi::Responses);
            assert_eq!(request["service_tier"], "ultrafast");
        }
    }
}

#[test]
fn native_speed_fields_cannot_expand_reference_modes() {
    let models = ["gpt-future"];
    let runtime =
        native_catalog_test_runtime_with_accounts(None, None, &["basis-account"], &models);
    let key = runtime.authenticate_secret("secret").unwrap();
    let visible = runtime.visible_models(&key, &[WireApi::Responses], 0);
    let manifest = json!({
        "models": [{
            "slug": "gpt-future",
            "service_tiers": [{"id": "priority"}],
            "additional_speed_tiers": ["fast"]
        }]
    });
    let response = build_codex_models_response_from_manifests(
        &runtime,
        &key,
        &visible,
        [("basis-account".into(), manifest)],
    )
    .unwrap();
    let model = &response["models"][0];
    assert_eq!(model["service_tiers"], json!([]));
    assert_eq!(model["additional_speed_tiers"], json!([]));
}

#[test]
fn very_high_reasoning_alias_reaches_the_live_chatgpt_catalog() {
    use crate::model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle};
    use std::collections::BTreeMap;

    for (reference_level, saved_level) in [("very_high", "xhigh"), ("xhigh", "extra_high")] {
        let metadata = json!({
            "gpt-native": {
                "reasoning": true,
                "reasoning_effort_levels": ["low", "medium", "high", reference_level, "max"],
                "default_reasoning_effort": reference_level
            }
        });
        let catalog = ModelMetadataCatalog::from_models_dev_json(&metadata.to_string()).unwrap();
        let runtime = native_catalog_test_runtime_with_accounts(
            None,
            Some(ModelMetadataCatalogHandle::new(catalog)),
            &["native-account"],
            &["gpt-native"],
        );
        runtime
            .set_model_reasoning_allowed_levels(BTreeMap::from([(
                "gpt-native".into(),
                vec![saved_level.into()],
            )]))
            .unwrap();
        let key = runtime.authenticate_secret("secret").unwrap();
        let visible = runtime.visible_models(&key, &[WireApi::Responses], 0);
        let response = build_codex_models_response_from_manifests(
            &runtime,
            &key,
            &visible,
            [(
                "native-account".into(),
                json!({"models": [{"slug": "gpt-native"}]}),
            )],
        )
        .unwrap();
        assert_eq!(
            response["models"][0]["supported_reasoning_levels"],
            json!([{"effort": "xhigh", "description": "xhigh"}]),
            "reference {reference_level}, saved policy {saved_level}"
        );
        assert_eq!(response["models"][0]["default_reasoning_level"], "xhigh");
    }
}

#[test]
fn installed_codex_ultra_reaches_the_live_catalog_without_an_account_card() {
    use crate::model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle};
    use std::collections::BTreeMap;

    let catalog = ModelMetadataCatalog::from_models_dev_json(
        r#"{"gpt-native":{"reasoning":true,"reasoning_effort_levels":["low","xhigh","max"]}}"#,
    )
    .unwrap();
    let runtime = native_catalog_test_runtime_with_accounts(
        None,
        Some(ModelMetadataCatalogHandle::new(catalog)),
        &["native-account"],
        &["gpt-native"],
    );
    runtime.set_official_codex_ultra_models(BTreeMap::from([(
        "gpt-native".to_string(),
        json!({
            "slug": "gpt-native",
            "supported_reasoning_levels": [{"effort": "ultra"}],
            "multi_agent_version": "v2",
            "multi_agent_reasoning_effort": "xhigh"
        }),
    )]));
    let key = runtime.authenticate_secret("secret").unwrap();
    let visible = runtime.visible_models(&key, &[WireApi::Responses], 0);
    let response = build_codex_models_response_from_manifests(
        &runtime,
        &key,
        &visible,
        [(
            "native-account".into(),
            json!({"models": [{"slug": "gpt-native"}]}),
        )],
    )
    .unwrap();
    let levels = response["models"][0]["supported_reasoning_levels"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|level| level["effort"].as_str())
        .collect::<Vec<_>>();
    assert_eq!(levels, ["low", "xhigh", "max", "ultra"]);
    assert_eq!(response["models"][0]["multi_agent_version"], "v2");
    assert_eq!(
        response["models"][0]["multi_agent_reasoning_effort"],
        "xhigh"
    );
}

#[test]
fn manual_reasoning_modes_prefer_medium_over_provider_ultra_default() {
    let mut model = json!({
        "default_reasoning_level": "ultra",
        "supported_reasoning_levels": [
            {"effort": "low"},
            {"effort": "medium"},
            {"effort": "ultra"}
        ]
    });

    publish_reasoning_levels(
        &mut model,
        &["low".to_string(), "medium".to_string(), "ultra".to_string()],
        false,
    );

    assert_eq!(model["default_reasoning_level"], "medium");
}

#[test]
fn manual_reasoning_modes_do_not_keep_provider_ultra_default_without_medium() {
    let mut model = json!({
        "default_reasoning_level": "ultra",
        "supported_reasoning_levels": [
            {"effort": "low"},
            {"effort": "high"},
            {"effort": "ultra"}
        ]
    });

    publish_reasoning_levels(
        &mut model,
        &["low".to_string(), "high".to_string(), "ultra".to_string()],
        false,
    );

    assert!(model.get("default_reasoning_level").is_none());
}

#[test]
fn manual_reasoning_modes_allow_provider_specific_efforts() {
    let mut model = json!({
        "default_reasoning_level": "low",
        "supported_reasoning_levels": [
            {"effort": "low", "description": "Provider low"}
        ]
    });

    publish_reasoning_levels(
        &mut model,
        &["low".to_string(), "xhigh".to_string(), "max".to_string()],
        false,
    );

    assert_eq!(
        model["supported_reasoning_levels"],
        json!([
            {"effort": "low", "description": "Provider low"},
            {"effort": "xhigh", "description": "xhigh"},
            {"effort": "max", "description": "max"}
        ])
    );
    assert!(model.get("default_reasoning_level").is_none());
}

#[test]
fn very_high_aliases_keep_the_provider_description_and_one_picker_option() {
    let mut model = json!({
        "supported_reasoning_levels":[
            {"effort":"Very high","description":"Provider very high"},
            {"effort":"x_high","description":"Duplicate"},
            {"effort":"high","description":"Provider high"}
        ]
    });
    publish_reasoning_levels(&mut model, &["extra_high".into(), "high".into()], false);
    assert_eq!(
        model["supported_reasoning_levels"],
        json!([
            {"effort":"high","description":"Provider high"},
            {"effort":"xhigh","description":"Provider very high"}
        ])
    );
    publish_reasoning_levels(&mut model, &["extra_high".into()], false);
    assert_eq!(
        model["supported_reasoning_levels"],
        json!([
            {"effort":"xhigh","description":"Provider very high"}
        ])
    );
    assert_eq!(model["default_reasoning_level"], "xhigh");
}

#[test]
fn no_manual_override_preserves_provider_reasoning_modes() {
    let mut model = json!({
        "default_reasoning_level": "ultra",
        "supported_reasoning_levels": [
            {"effort": "low"},
            {"effort": "high"},
            {"effort": "ultra"}
        ]
    });

    publish_reasoning_levels(
        &mut model,
        &["low".into(), "high".into(), "ultra".into()],
        true,
    );

    assert_eq!(
        model["supported_reasoning_levels"],
        json!([{"effort": "low"}, {"effort": "high"}, {"effort": "ultra"}])
    );
    assert_eq!(model["default_reasoning_level"], "ultra");
}

#[test]
fn empty_routable_efforts_clear_catalog_defaults_and_summary_controls() {
    let mut model = json!({
        "supported_reasoning_levels":[{"effort":"max"}],
        "default_reasoning_level":"max",
        "default_reasoning_summary":"auto",
        "supports_reasoning_summary_parameter":true,
        "supports_reasoning_summaries":true
    });
    publish_reasoning_levels(&mut model, &[], true);
    assert_eq!(model["supported_reasoning_levels"], json!([]));
    assert!(model.get("default_reasoning_level").is_none());
    assert_eq!(model["default_reasoning_summary"], "none");
    assert_eq!(model["supports_reasoning_summary_parameter"], false);
    assert_eq!(model["supports_reasoning_summaries"], false);
}
