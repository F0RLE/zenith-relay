use super::*;
use serde_json::json;

#[test]
fn codex_account_modes_respect_policy_without_becoming_openai_pool_efforts() {
    use crate::model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle};
    use crate::providers::chatgpt::OAuthClientKind;
    use std::collections::BTreeMap;

    let model = "gpt-6.3-astra";
    let fixed = ["low", "medium", "high", "xhigh", "max"];
    for client in [OAuthClientKind::Siwc, OAuthClientKind::Codex] {
        let reference = ModelMetadataCatalog::from_models_dev_json(
            &json!({(model): {"name": "6.3 Astra", "tool_call": true,
                "reasoning_effort_levels": fixed}})
            .to_string(),
        )
        .unwrap();
        assert_eq!(reference.codex_display_name(model), "GPT-6.3 Astra");
        let runtime = account_catalog_runtime(
            None,
            Some(ModelMetadataCatalogHandle::new(reference)),
            &["owner"],
            &[model],
            client,
        );
        let key = runtime.authenticate_secret("secret").unwrap();
        let mut policy = BTreeMap::new();
        for (saved, modes, default) in [
            (&fixed[..], true, json!("medium")),
            (&["max"][..], true, json!("max")),
            (&["medium"][..], false, json!("medium")),
            (&[][..], false, Value::Null),
        ] {
            crate::protocol::update_model_reasoning_policy(
                &mut policy,
                model,
                saved.iter().copied().map(str::to_owned).collect(),
            )
            .unwrap();
            assert_eq!(policy["group:openai"], saved);
            runtime
                .set_model_reasoning_allowed_levels(policy.clone())
                .unwrap();
            let mut expected = saved.to_vec();
            if modes {
                expected.extend(["ultra", "persistent"]);
            }
            for title in ["GPT-6.3-Astra", "6.3 Astra", "gpt-6.3-astra"] {
                let manifest = json!({"models":[{
                    "slug":model,"visibility":"list","display_name":title,
                    "multi_agent_version":"v2",
                    "supported_reasoning_levels":[
                        {"effort":"max"},{"effort":"ultra"},{"effort":"persistent"}
                    ]
                }]});
                let catalog = build_codex_models_response_from_manifests(
                    &runtime,
                    &key,
                    &[model.into()],
                    [("owner".into(), manifest)],
                )
                .unwrap();
                let row = &catalog["models"][0];
                assert_eq!(row["display_name"], "GPT-6.3 Astra");
                assert_eq!(row["slug"], model);
                if modes {
                    assert_eq!(row["multi_agent_version"], "v2");
                }
                assert_eq!(row["default_reasoning_level"], default);
                let levels = row["supported_reasoning_levels"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|level| level["effort"].as_str().unwrap())
                    .collect::<Vec<_>>();
                assert_eq!(levels, expected);
            }
            assert_eq!(runtime.model_reasoning_levels(model), fixed);
            assert_eq!(runtime.model_reasoning_policy_levels(model).unwrap(), saved);
        }
    }
}

#[test]
fn codex_client_modes_cannot_be_enabled_by_reference_effort_names_alone() {
    use crate::model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle};

    let catalog = ModelMetadataCatalog::from_models_dev_json(
        r#"{"gpt-native":{"tool_call":true,"reasoning_effort_levels":["medium","max","ultra","persistent"]}}"#,
    )
    .unwrap();
    let runtime = native_catalog_test_runtime(None, Some(ModelMetadataCatalogHandle::new(catalog)));
    let key = runtime.authenticate_secret("secret").unwrap();
    let result = build_codex_models_response(&runtime, &key, &["gpt-native".into()], None).unwrap();
    let row = &result["models"][0];
    let levels = row["supported_reasoning_levels"].as_array().unwrap();
    assert_eq!(levels.len(), 2);
    assert_eq!(levels[0]["effort"], "medium");
    assert_eq!(levels[1]["effort"], "max");
    assert!(row.get("multi_agent_version").is_none());
}

#[test]
fn codex_modes_follow_exact_future_cards_not_astra_names_or_max() {
    use crate::model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle};
    use std::collections::BTreeMap;

    let future = "gpt-123-future";
    let models = [
        future,
        "gpt-123-future-preview",
        "vendor/gpt-123-future",
        "gpt-6.3-astra",
    ];
    for (tools, max) in [(true, true), (true, false), (false, true)] {
        let mut fixed = vec!["low", "medium", "xhigh"];
        if max {
            fixed.push("max");
        }
        let reference = models.map(|id| {
            (
                id,
                json!({"reasoning":true,"tool_call":tools,"reasoning_effort_levels":fixed}),
            )
        });
        let catalog = ModelMetadataCatalog::from_models_dev_json(
            &json!(BTreeMap::from(reference)).to_string(),
        )
        .unwrap();
        let runtime = native_catalog_test_runtime_with_accounts(
            None,
            Some(ModelMetadataCatalogHandle::new(catalog)),
            &["native-account"],
            &models,
        );
        let key = runtime.authenticate_secret("secret").unwrap();
        let visible = runtime.visible_models(&key, &[WireApi::Responses], 0);
        let manifest = json!({"models":[
            {"slug":future, "multi_agent_version":"v2",
             "supported_reasoning_levels":[{"effort":"ultra"},{"effort":"persistent"}]},
            {"slug":"gpt-6.3-astra", "multi_agent_version":"v2",
             "supported_reasoning_levels":[{"effort":"max"}]}
        ]});
        let project = |manifest: Value| {
            build_codex_models_response_from_manifests(
                &runtime,
                &key,
                &visible,
                [("native-account".into(), manifest)],
            )
            .unwrap()
        };
        let response = project(manifest.clone());
        let rows = response["models"].as_array().unwrap();
        assert_eq!(rows.len(), models.len());
        for row in rows {
            let efforts = row["supported_reasoning_levels"]
                .as_array()
                .unwrap()
                .iter()
                .map(|level| level["effort"].as_str().unwrap())
                .collect::<Vec<_>>();
            if row["slug"] == future && max && tools {
                assert_eq!(row["multi_agent_version"], "v2");
                assert!(row["multi_agent_reasoning_effort"].is_null());
                assert_eq!(
                    efforts,
                    ["low", "medium", "xhigh", "max", "ultra", "persistent"]
                );
            } else {
                assert_eq!(efforts, fixed, "{row}");
            }
            assert_eq!(row["default_reasoning_level"], "medium");
        }
        assert_eq!(runtime.model_reasoning_levels(future), fixed);
        if tools && max {
            let mut disabled = manifest.clone();
            disabled["models"][0]["multi_agent_version"] = json!("disabled");
            let response = project(disabled);
            let row = response["models"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["slug"] == future)
                .unwrap();
            assert_eq!(row["multi_agent_version"], "disabled");
            assert!(!crate::catalog::declares_ultra(row));
            assert_eq!(row["supported_reasoning_levels"][4]["effort"], "persistent");
        }
        let absent =
            build_codex_models_response(&runtime, &key, &["gpt-6.3-astra".into()], None).unwrap();
        assert_eq!(
            absent["models"][0]["supported_reasoning_levels"]
                .as_array()
                .unwrap()
                .len(),
            fixed.len()
        );
    }
}

#[test]
fn bundled_persistent_needs_an_exact_account_card_without_an_effort_list() {
    use crate::gateway::request::codex_modes::CodexMode;
    use crate::model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle};
    use crate::providers::chatgpt::OAuthClientKind;

    let model = "gpt-future";
    let bundled = crate::catalog::official_codex_mode_rows(&json!({"models":[{
        "slug":model,"supported_reasoning_levels":[{"effort":"max"},{"effort":"persistent"}],
        "multi_agent_version":"v2","base_instructions":"Never inherit this"
    }]}));
    assert_eq!(
        bundled[model],
        json!({"slug":model,"supported_reasoning_levels":[{"effort":"persistent"}]})
    );
    for client in [OAuthClientKind::Siwc, OAuthClientKind::Codex] {
        let catalog = ModelMetadataCatalog::from_models_dev_json(
            r#"{"gpt-future":{"tool_call":true,"reasoning_effort_levels":["max"]}}"#,
        )
        .unwrap();
        let runtime = account_catalog_runtime(
            None,
            Some(ModelMetadataCatalogHandle::new(catalog)),
            &["owner"],
            &[model],
            client,
        );
        runtime.set_official_codex_modes(bundled.clone());
        let key = runtime.authenticate_secret("secret").unwrap();
        let reference = runtime.reference_catalog_snapshot();
        let route = runtime
            .client_catalog_routes(&key, model, WireApi::Responses, true, reference.as_deref())
            .next()
            .unwrap();
        let sparse = json!({"slug":model,"visibility":"list"});
        let explicit = |levels: Value| {
            let mut card = sparse.clone();
            card["supported_reasoning_levels"] = levels;
            json!([card])
        };
        let other = json!({"slug":"vendor/gpt-future","visibility":"list"});
        for (cards, expected) in [
            (json!([sparse]), true),
            (json!([]), false),
            (json!([sparse, sparse]), false),
            (json!([{"slug":model,"visibility":"hide"}]), false),
            (json!([other]), false),
            (explicit(json!([])), false),
            (explicit(Value::Null), false),
            (explicit(json!([{"effort":"max"}])), false),
        ] {
            let manifest = json!({"models":cards});
            let projection = build_codex_models_response_from_manifests(
                &runtime,
                &key,
                &[model.into()],
                [("owner".into(), manifest.clone())],
            )
            .unwrap();
            let row = &projection["models"][0];
            assert_eq!(
                crate::catalog::declares_persistent(row),
                expected,
                "{cards}"
            );
            assert!(!crate::catalog::declares_ultra(row));
            runtime.remember_codex_model_manifest("owner", manifest, 0);
            assert_eq!(
                CodexMode::Persistent.allowed_on(
                    &runtime,
                    &route.executor,
                    &route.projection.capabilities,
                    None,
                    Some("disabled"),
                ),
                expected,
                "{cards}"
            );
        }
    }
}

#[test]
fn codex_modes_are_independent_and_bound_to_the_owning_account() {
    use crate::gateway::request::codex_modes::CodexMode;
    use crate::model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle};
    use crate::providers::chatgpt::OAuthClientKind;

    let model = "gpt-future";
    let manifest = |mode: &str| {
        json!({"models":[{
            "slug":model,"visibility":"list","multi_agent_version":"v2",
            "supported_reasoning_levels":[{"effort":"max"},{"effort":mode}]
        }]})
    };
    for client in [OAuthClientKind::Siwc, OAuthClientKind::Codex] {
        let reference = ModelMetadataCatalog::from_models_dev_json(
            r#"{"gpt-future":{"tool_call":true,"reasoning_effort_levels":["max"]}}"#,
        )
        .unwrap();
        let runtime = account_catalog_runtime(
            Some("tenant"),
            Some(ModelMetadataCatalogHandle::new(reference)),
            &["first", "second"],
            &[model],
            client,
        );
        let key = runtime.authenticate_secret("secret").unwrap();
        let visible = runtime.visible_models(&key, &[WireApi::Responses], 0);
        let project = |manifests: Vec<(String, Value)>| {
            let response =
                build_codex_models_response_from_manifests(&runtime, &key, &visible, manifests)
                    .unwrap();
            response["models"][0]["supported_reasoning_levels"]
                .as_array()
                .unwrap()
                .iter()
                .map(|level| level["effort"].clone())
                .collect::<Vec<_>>()
        };
        let first = ("first".to_owned(), manifest("persistent"));
        let second = ("second".to_owned(), manifest("ultra"));
        let foreign = ("foreign".to_owned(), manifest("ultra"));
        assert_eq!(project(vec![first.clone(), foreign]), ["max", "persistent"]);
        assert_eq!(project(vec![second.clone()]), ["max", "ultra"]);
        assert_eq!(
            project(vec![first.clone(), second.clone()]),
            ["max", "ultra", "persistent"]
        );
        runtime.remember_codex_model_manifest(&first.0, first.1, 0);
        runtime.remember_codex_model_manifest(&second.0, second.1, 0);
        let reference = runtime.reference_catalog_snapshot();
        let mut checked = 0;
        for route in runtime.client_catalog_routes(
            &key,
            model,
            WireApi::Responses,
            true,
            reference.as_deref(),
        ) {
            let permits = |mode: CodexMode, effort| {
                mode.allowed_on(
                    &runtime,
                    &route.executor,
                    &route.projection.capabilities,
                    None,
                    Some(effort),
                )
            };
            assert_eq!(
                permits(CodexMode::Persistent, "disabled"),
                route.executor.candidate_id == "first"
            );
            assert_eq!(
                permits(CodexMode::Ultra, "max"),
                route.executor.candidate_id == "second"
            );
            checked += 1;
        }
        assert_eq!(checked, 2);
    }
}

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
    runtime
        .set_model_reasoning_allowed_levels(BTreeMap::from([(
            "group:openai".into(),
            vec!["low".into(), "xhigh".into(), "max".into()],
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
    let declared = json!({"slug":"gpt-native","supported_reasoning_levels":[{"effort":"ultra"}]});
    for cards in [
        json!([{"slug":"gpt-native","supported_reasoning_levels":[{"effort":"max"}]}]),
        json!([{"slug":"gpt-native","supported_reasoning_levels":[]}]),
        json!([{"slug":"gpt-native","supported_reasoning_levels":null}]),
        json!([{"slug":"gpt-native","multi_agent_version":"disabled"}]),
        json!([{"slug":"gpt-native","visibility":"hide","supported_reasoning_levels":[{"effort":"ultra"}]}]),
        json!([declared, {"slug":"gpt-native","supported_reasoning_levels":[]}]),
    ] {
        let response = build_codex_models_response_from_manifests(
            &runtime,
            &key,
            &visible,
            [("native-account".into(), json!({"models":cards}))],
        )
        .unwrap();
        assert!(
            !crate::catalog::declares_ultra(&response["models"][0]),
            "{cards}"
        );
    }
    // An official card cannot re-enable a blocked Ultra override.
    runtime
        .set_model_reasoning_allowed_levels(BTreeMap::from([(
            "group:openai".into(),
            vec!["max".into()],
        )]))
        .unwrap();
    let restricted = build_codex_models_response(&runtime, &key, &visible, None).unwrap();
    assert_eq!(
        restricted["models"][0]["supported_reasoning_levels"],
        json!([{"effort": "max", "description": "max"}])
    );
    assert!(restricted["models"][0].get("multi_agent_version").is_none());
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
