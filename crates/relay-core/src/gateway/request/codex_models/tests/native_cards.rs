use super::*;
use crate::codex_model_is_picker_eligible;
use serde_json::json;

#[test]
fn siwc_supplies_listed_title_and_window_only_for_its_own_exact_model() {
    let runtime = account_catalog_runtime(
        None,
        None,
        &["siwc"],
        &["gpt-6.3-astra"],
        crate::providers::chatgpt::OAuthClientKind::Siwc,
    );
    let key = runtime.authenticate_secret("secret").unwrap();
    let visible = runtime.visible_models(&key, &[WireApi::Responses], 0);
    let baseline = build_codex_models_response(&runtime, &key, &visible, None).unwrap();
    for (owner, visibility, listed) in [
        ("siwc", "list", true),
        ("siwc", "hide", false),
        ("siwc", "experimental", false),
        ("another", "list", false),
    ] {
        let manifest = json!({"models":[
            {"slug":"vendor/gpt-6.3-astra","display_name":"Other","visibility":"list"},
            {"slug":"gpt-6.3-astra","display_name":"Astra (preview)","visibility":visibility,
                "context_window":999999,"supports_parallel_tool_calls":true}
        ]});
        let result = build_codex_models_response_from_manifests(
            &runtime,
            &key,
            &visible,
            [(owner.to_owned(), manifest)],
        )
        .unwrap();
        let mut expected = baseline.clone();
        if listed {
            expected["models"][0]["display_name"] = json!("Astra (preview)");
            expected["models"][0]["context_window"] = json!(999999);
            expected["models"][0]["auto_compact_token_limit"] = json!(899999);
        }
        assert_eq!(result, expected);
    }
}

#[test]
fn siwc_client_estimate_is_replaced_by_the_owning_window() {
    let runtime = account_catalog_runtime(
        None,
        None,
        &["siwc"],
        &["gpt-test"],
        crate::providers::chatgpt::OAuthClientKind::Siwc,
    );
    runtime.set_official_codex_modes(BTreeMap::from([("gpt-test".into(), json!({"slug":"gpt-test","context_window":500000,"max_context_window":872000,"effective_context_window_percent":95}))]));
    let key = runtime.authenticate_secret("secret").unwrap();
    let visible = runtime.visible_models(&key, &[WireApi::Responses], 0);
    let result = build_codex_models_response(&runtime, &key, &visible, None).unwrap();
    assert_eq!(result["models"][0]["context_window"], 500000);
    assert_eq!(result["models"][0]["effective_context_window_percent"], 95);
    assert_eq!(
        runtime
            .model_context_windows("gpt-test", ["siwc"])
            .default_tokens,
        Some(500000)
    );
    let manifest = json!({"models":[{"slug":"gpt-test","visibility":"list","context_window":128000,"max_context_window":256000}]});
    runtime.remember_codex_model_manifest("siwc", manifest.clone(), 0);
    let result = build_codex_models_response_from_manifests(
        &runtime,
        &key,
        &visible,
        [("siwc".into(), manifest)],
    )
    .unwrap();
    assert_eq!(result["models"][0]["context_window"], 128000);
    assert_eq!(
        runtime
            .model_context_windows("gpt-test", ["siwc"])
            .maximum_tokens,
        Some(256000)
    );
}

#[test]
fn native_account_catalog_uses_reference_capabilities_despite_conflicting_account_fields() {
    use crate::model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle};

    let catalog = ModelMetadataCatalog::from_models_dev_json(
        r#"{
            "gpt-native": {
                "name": "External catalog title",
                "reasoning": true,
                "reasoning_effort_levels": ["low"],
                "default_reasoning_effort": "low",
                "tool_call": true,
                "limit": {"context": 1050000},
                "modalities": {"input": ["text"], "output": ["text"]}
            }
        }"#,
    )
    .unwrap();
    let runtime = native_catalog_test_runtime(None, Some(ModelMetadataCatalogHandle::new(catalog)));
    runtime.set_official_codex_ultra_models(std::collections::BTreeMap::from([(
        "gpt-native".into(),
        json!({"slug": "gpt-native", "context_window": 272000}),
    )]));
    let key = runtime
        .authenticate(Some(&axum::http::HeaderValue::from_static("Bearer secret")))
        .unwrap();
    let visible = runtime.visible_models(&key, &[WireApi::Responses], 0);
    assert!(
        !runtime
            .codex_model_native_responses_account_ids(&key, "gpt-native")
            .is_empty()
    );
    let mut native_entry = routed_codex_catalog_entry(None, "gpt-native", 1_000, None)
        .as_object()
        .unwrap()
        .clone();
    native_entry.extend([
        ("slug".into(), json!("gpt-native")),
        ("display_name".into(), json!("Native GPT")),
        ("input_modalities".into(), json!(["text"])),
        ("output_modalities".into(), json!(["text"])),
        ("supports_parallel_tool_calls".into(), json!(true)),
        ("use_responses_lite".into(), json!(true)),
        ("supports_search_tool".into(), json!(true)),
        (
            "supported_reasoning_levels".into(),
            json!([{ "effort": "high", "description": "Native high" }]),
        ),
        ("default_reasoning_level".into(), json!("high")),
        ("context_window".into(), json!(128_000)),
        ("max_context_window".into(), json!(256_000)),
        ("auto_compact_token_limit".into(), json!(110_000)),
        ("effective_context_window_percent".into(), json!(90)),
    ]);
    let upstream = json!({"models": [Value::Object(native_entry)]});
    assert!(
        normalize_native_codex_catalog_entry(
            upstream["models"][0].as_object().unwrap(),
            "gpt-native",
            1_000,
            None,
        )
        .is_some()
    );

    let response = build_codex_models_response(&runtime, &key, &visible, Some(&upstream))
        .expect("native catalog");
    let model = &response["models"][0];
    assert_eq!(model["slug"], "gpt-native");
    assert_eq!(model["display_name"], "Native GPT");
    assert_eq!(model["input_modalities"], json!(["text"]));
    assert_eq!(model["output_modalities"], json!(["text"]));
    assert_eq!(model["supports_parallel_tool_calls"], true);
    assert_eq!(model["use_responses_lite"], false);
    assert_eq!(model["supports_search_tool"], false);
    assert_eq!(
        model["supported_reasoning_levels"],
        json!([{"effort": "low", "description": "low"}])
    );
    assert_eq!(model["default_reasoning_level"], "low");
    assert_eq!(model["context_window"], 128_000);
    assert_eq!(model["max_context_window"], 256_000);
    // The owning card's Short window wins over both proportional and API budgets.
    assert_eq!(model["auto_compact_token_limit"], 115_200);
    assert_eq!(model["effective_context_window_percent"], 90);

    runtime.remember_codex_model_manifest("native-account", upstream.clone(), 0);
    let windows = runtime.model_context_windows("gpt-native", ["native-account"]);
    assert_eq!(windows.default_tokens, Some(128_000));
    assert_eq!(windows.maximum_tokens, Some(256_000));
    assert_eq!(
        runtime.model_context_windows("missing", ["native-account"]),
        Default::default()
    );
    let api_windows = runtime.model_context_windows("gpt-native", []);
    assert_eq!(api_windows.default_tokens, None);
    assert_eq!(api_windows.maximum_tokens, Some(1_050_000));

    // A missing account card uses this exact model's external name and
    // capabilities; it does not retain the native-only features above or borrow
    // a context window from the installed Codex card.
    let fallback = build_codex_models_response(&runtime, &key, &visible, None).unwrap();
    assert_eq!(
        fallback["models"][0]["display_name"],
        "External catalog title"
    );
    assert_eq!(fallback["models"][0]["slug"], "gpt-native");
    assert_eq!(fallback["models"][0]["supports_search_tool"], false);
    assert_eq!(fallback["models"][0]["default_reasoning_level"], "low");
    assert!(fallback["models"][0].get("context_window").is_none());
    assert!(fallback["models"][0].get("max_context_window").is_none());
    assert!(
        fallback["models"][0]
            .get("auto_compact_token_limit")
            .is_none()
    );

    // A partial native card can supply capabilities without a title.
    // The normalizer's generated title must not hide a real catalog name.
    let mut unnamed = upstream.clone();
    unnamed["models"][0]
        .as_object_mut()
        .unwrap()
        .remove("display_name");
    let response = build_codex_models_response(&runtime, &key, &visible, Some(&unnamed)).unwrap();
    assert_eq!(
        response["models"][0]["display_name"],
        "External catalog title"
    );
    assert_eq!(response["models"][0]["supports_search_tool"], false);
    assert_eq!(response["models"][0]["default_reasoning_level"], "low");

    for invalid in [
        json!(" \t"),
        json!("malformed\nname"),
        json!("x".repeat(257)),
    ] {
        unnamed["models"][0]["display_name"] = invalid;
        let response =
            build_codex_models_response(&runtime, &key, &visible, Some(&unnamed)).unwrap();
        assert_eq!(
            response["models"][0]["display_name"],
            "External catalog title"
        );
    }

    let mut missing_context = upstream.clone();
    for field in [
        "context_window",
        "max_context_window",
        "auto_compact_token_limit",
        "effective_context_window_percent",
    ] {
        missing_context["models"][0]
            .as_object_mut()
            .unwrap()
            .remove(field);
    }
    let response =
        build_codex_models_response(&runtime, &key, &visible, Some(&missing_context)).unwrap();
    assert!(response["models"][0].get("context_window").is_none());
    assert!(
        response["models"][0]
            .get("auto_compact_token_limit")
            .is_none()
    );

    let explicit = build_codex_models_response(&runtime, &key, &visible, Some(&upstream)).unwrap();
    // Default is the native Short window, with compaction at 90%.
    assert_eq!(explicit["models"][0]["context_window"], 128_000);
    assert_eq!(explicit["models"][0]["auto_compact_token_limit"], 115_200);
    let unknown =
        build_codex_models_response(&runtime, &key, &visible, Some(&missing_context)).unwrap();
    assert!(unknown["models"][0].get("context_window").is_none());
    let restored = build_codex_models_response(&runtime, &key, &visible, Some(&upstream)).unwrap();
    assert_eq!(restored["models"][0]["context_window"], 128_000);

    let mut smaller_native_maximum = upstream.clone();
    smaller_native_maximum["models"][0]["max_context_window"] = json!(120_000);
    let preserved =
        build_codex_models_response(&runtime, &key, &visible, Some(&smaller_native_maximum))
            .unwrap();
    assert_eq!(preserved["models"][0]["context_window"], 120_000);
    assert_eq!(preserved["models"][0]["max_context_window"], 120_000);
    assert_eq!(
        preserved["models"][0]["effective_context_window_percent"],
        100
    );
    assert_eq!(preserved["models"][0]["auto_compact_token_limit"], 108_000);

    runtime
        .set_model_context_policies(std::collections::BTreeMap::from([(
            "gpt-native".into(),
            crate::ModelContextPolicy::Extended,
        )]))
        .unwrap();
    let extended = build_codex_models_response(&runtime, &key, &visible, Some(&upstream)).unwrap();
    assert_eq!(extended["models"][0]["context_window"], 256_000);
    assert_eq!(extended["models"][0]["max_context_window"], 256_000);
    // Extended window 256k: 90% of the selected window.
    assert_eq!(extended["models"][0]["auto_compact_token_limit"], 230_400);
    for (policy, window) in [
        (crate::ModelContextPolicy::Custom { tokens: 64_000 }, 64_000),
        (crate::ModelContextPolicy::Custom { tokens: 96_000 }, 96_000),
        (crate::ModelContextPolicy::Short, 128_000),
    ] {
        runtime
            .set_model_context_policies(std::collections::BTreeMap::from([(
                "gpt-native".into(),
                policy,
            )]))
            .unwrap();
        let current =
            build_codex_models_response(&runtime, &key, &visible, Some(&upstream)).unwrap();
        assert_eq!(current["models"][0]["context_window"], window);
        assert_eq!(
            current["models"][0]["auto_compact_token_limit"],
            window * 90 / 100
        );
    }
    // Catalogs already returned to an earlier request remain its snapshot.
    assert_eq!(extended["models"][0]["context_window"], 256_000);
    assert_eq!(
        runtime.model_context_windows("gpt-native", ["native-account"]),
        windows
    );
}

#[test]
fn native_codex_ultra_survives_reference_projection_when_max_is_routable() {
    use crate::model_metadata::{ModelMetadataCatalog, ModelMetadataCatalogHandle};

    let catalog = ModelMetadataCatalog::from_models_dev_json(
        r#"{"gpt-native":{"reasoning":true,"reasoning_effort_levels":["low","xhigh","max"]}}"#,
    )
    .unwrap();
    let runtime = native_catalog_test_runtime(None, Some(ModelMetadataCatalogHandle::new(catalog)));
    let key = runtime
        .authenticate(Some(&axum::http::HeaderValue::from_static("Bearer secret")))
        .unwrap();
    let visible = runtime.visible_models(&key, &[WireApi::Responses], 0);
    let official = json!({"models": [{
        "slug": "gpt-native",
        "supported_reasoning_levels": [{"effort": "max"}, {"effort": "ultra"}],
        "multi_agent_version": "v2",
        "multi_agent_reasoning_effort": "xhigh"
    }]});
    let result = build_codex_models_response_from_manifests(
        &runtime,
        &key,
        &visible,
        [("native-account".into(), official)],
    )
    .unwrap();
    let row = &result["models"][0];
    assert_eq!(row["slug"], "gpt-native");
    assert_eq!(row["multi_agent_version"], "v2");
    assert_eq!(row["multi_agent_reasoning_effort"], "xhigh");
    assert_eq!(
        row["supported_reasoning_levels"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|level| level["effort"].as_str())
            .collect::<Vec<_>>(),
        ["low", "xhigh", "max", "ultra"]
    );
    assert!(crate::codex_catalog_entry_is_compatible(row));
}

#[test]
fn native_catalog_follows_inventory_replacement_without_a_model_name_allowlist() {
    // Synthetic future identities deliberately include a non-GPT model.
    let retired_model_id = "gpt-123-retired";
    let replacement_model_ids = ["gpt-124-future", "next-family-synthetic"];
    let cards = [
        retired_model_id,
        replacement_model_ids[0],
        replacement_model_ids[1],
    ]
    .into_iter()
    .map(|id| {
        json!({
            "slug": id,
            "display_name": format!("Upstream title for {id}"),
            "supported_reasoning_levels": [{"effort": "high", "description": "High"}],
            "supports_parallel_tool_calls": true
        })
    })
    .collect::<Vec<_>>();
    // A retained manifest must not resurrect a model removed from the pool.
    for inventory in [&[retired_model_id][..], &replacement_model_ids[..]] {
        let runtime =
            native_catalog_test_runtime_with_accounts(None, None, &["native-account"], inventory);
        let key = runtime
            .authenticate(Some(&axum::http::HeaderValue::from_static("Bearer secret")))
            .unwrap();
        let visible = runtime.visible_models(&key, &[WireApi::Responses], 0);
        let response = build_codex_models_response_from_manifests(
            &runtime,
            &key,
            &visible,
            [("native-account".into(), json!({"models": cards}))],
        )
        .unwrap();
        let models = response["models"].as_array().unwrap();
        assert_eq!(models.len(), inventory.len());
        assert_eq!(
            models
                .iter()
                .map(|row| row["slug"].as_str().unwrap())
                .collect::<Vec<_>>(),
            visible
                .iter()
                .map(String::as_str)
                .filter(|id| codex_model_is_picker_eligible(id))
                .collect::<Vec<_>>()
        );
        for (index, model) in models.iter().enumerate() {
            let id = model["slug"].as_str().unwrap();
            assert!(inventory.contains(&id));
            assert_eq!(model["display_name"], format!("Upstream title for {id}"));
            assert_eq!(model["supports_parallel_tool_calls"], true);
            assert_eq!(
                model["priority"],
                crate::CODEX_CATALOG_PRIORITY_BASE + index as u64
            );
            assert!(crate::codex_catalog_entry_is_compatible(model));
        }
    }
}

#[test]
fn native_card_selection_skips_invalid_owners_without_borrowing_foreign_cards() {
    let runtime = native_catalog_test_runtime_with_accounts(
        None,
        None,
        &["native-account", "second-account"],
        &["gpt-native"],
    );
    let key = runtime
        .authenticate(Some(&axum::http::HeaderValue::from_static("Bearer secret")))
        .unwrap();
    let visible = runtime.visible_models(&key, &[WireApi::Responses], 0);
    let mut native = routed_codex_catalog_entry(None, "gpt-native", 1_000, None);
    native["slug"] = json!("gpt-native");
    native["display_name"] = json!("Native account name");
    native["supports_parallel_tool_calls"] = json!(true);
    native["supported_reasoning_levels"] = json!([{"effort": "high", "description": "High"}]);
    let mut invalid = native.clone();
    invalid["display_name"] = json!("First account name");
    invalid["use_responses_lite"] = json!("invalid");
    let mut foreign = native.clone();
    foreign["display_name"] = json!("Foreign account name");
    let manifests = [
        ("unrelated-account".into(), json!({"models": [foreign]})),
        ("native-account".into(), json!({"models": [invalid]})),
        ("second-account".into(), json!({"models": [native]})),
    ];
    for count in [2, 3] {
        let response = build_codex_models_response_from_manifests(
            &runtime,
            &key,
            &visible,
            manifests[..count].iter().cloned(),
        )
        .unwrap();
        let models = response["models"].as_array().unwrap();
        assert_eq!(models.len(), 1);
        let model = &models[0];
        assert_eq!(model["slug"], "gpt-native");
        assert_eq!(
            model["display_name"],
            if count == 3 {
                "Native account name"
            } else {
                "GPT Native"
            }
        );
        assert_eq!(model["supports_parallel_tool_calls"], count == 3);
        assert_eq!(
            model["supported_reasoning_levels"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert_eq!(model["priority"], crate::CODEX_CATALOG_PRIORITY_BASE);
        assert!(crate::codex_catalog_entry_is_compatible(model));
    }
}

#[test]
fn missing_native_card_keeps_identity_without_inheriting_capabilities() {
    for prefix in [None, Some("local")] {
        let runtime = native_catalog_test_runtime(prefix, None);
        let key = runtime
            .authenticate(Some(&axum::http::HeaderValue::from_static("Bearer secret")))
            .unwrap();
        let visible = runtime.visible_models(&key, &[WireApi::Responses], 0);
        let display_id = prefix.map_or_else(
            || "gpt-native".to_string(),
            |prefix| format!("{prefix}/gpt-native"),
        );
        let mut foreign = routed_codex_catalog_entry(None, "gpt-native", 1_000, None);
        foreign["slug"] = json!("gpt-native");
        foreign["display_name"] = json!("Foreign name must not leak");
        foreign["supports_parallel_tool_calls"] = json!(true);
        foreign["use_responses_lite"] = json!(true);
        foreign["supported_reasoning_levels"] = json!([{"effort": "ultra"}]);
        foreign["future_native_capability"] = json!(true);
        foreign["context_window"] = json!(999_999);
        for manifests in [
            Vec::new(),
            vec![(
                "unrelated-account".into(),
                json!({"models": [foreign.clone()]}),
            )],
        ] {
            let response =
                build_codex_models_response_from_manifests(&runtime, &key, &visible, manifests)
                    .expect("native catalog");
            let model = &response["models"][0];
            assert_eq!(model["slug"], display_id);
            assert_eq!(model["display_name"], "GPT Native");
            assert_eq!(model["comp_hash"], crate::CODEX_RELAY_CATALOG_HASH);
            assert_eq!(model["supports_parallel_tool_calls"], false);
            assert_eq!(model["supported_reasoning_levels"], json!([]));
            assert_eq!(model["use_responses_lite"], false);
            assert!(model.get("future_native_capability").is_none());
            assert!(model.get("context_window").is_none());
            assert!(model.get("auto_compact_token_limit").is_none());
            assert!(crate::codex_catalog_entry_is_compatible(model));
        }
        let alias = crate::codex_model_alias(&display_id);
        for requested in [&display_id, &alias] {
            assert_eq!(
                runtime.resolve_configured_account_model(&key, requested),
                Some("gpt-native".into()),
            );
        }
    }
}

#[test]
fn native_card_preserves_the_key_model_prefix() {
    let runtime = native_catalog_test_runtime(Some("local"), None);
    let key = runtime
        .authenticate(Some(&axum::http::HeaderValue::from_static("Bearer secret")))
        .unwrap();
    let visible = runtime.visible_models(&key, &[WireApi::Responses], 0);
    let mut native = routed_codex_catalog_entry(None, "gpt-native", 1_000, None);
    native["slug"] = json!("gpt-native");
    native["supports_parallel_tool_calls"] = json!(true);
    let response = build_codex_models_response_from_manifests(
        &runtime,
        &key,
        &visible,
        [("native-account".into(), json!({"models": [native]}))],
    )
    .unwrap();
    let model = &response["models"][0];
    assert_eq!(model["slug"], "local/gpt-native");
    assert_eq!(model["supports_parallel_tool_calls"], true);
    assert_eq!(
        runtime.resolve_configured_account_model(&key, model["slug"].as_str().unwrap()),
        Some("gpt-native".into()),
    );
}
