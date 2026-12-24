use super::super::*;
use crate::WireApi;

fn catalog(raw: &str) -> ModelMetadataCatalog {
    ModelMetadataCatalog::from_models_dev_json(raw).unwrap()
}

#[test]
fn models_dev_json_enforces_the_import_byte_limit() {
    let mut raw = String::with_capacity(MAX_MODELS_DEV_JSON_BYTES + 1);
    raw.push_str(r#"{"vendor/model":{}}"#);
    let padding = MAX_MODELS_DEV_JSON_BYTES - raw.len();
    raw.extend(std::iter::repeat_n(' ', padding));
    assert!(ModelMetadataCatalog::from_models_dev_json(&raw).is_ok());
    raw.push(' ');
    assert!(matches!(
        ModelMetadataCatalog::from_models_dev_json(&raw),
        Err(ModelMetadataError::InvalidCatalog)
    ));
}

#[test]
fn resolves_exact_and_unique_leaf_ids() {
    let catalog = catalog(
        r#"{
            "openai/gpt-test":{"name":"GPT Test","family":"gpt","release_date":"2026-01-01"},
            "anthropic/claude-test":{"name":"Claude Test","family":"claude","release_date":"2025-01-01"}
        }"#,
    );
    assert_eq!(
        catalog
            .resolve("openai/gpt-test")
            .unwrap()
            .family
            .as_deref(),
        Some("gpt")
    );
    assert_eq!(
        catalog.resolve("relay/gpt-test").unwrap().provider,
        "openai"
    );
}

#[test]
fn named_scope_miss_never_borrows_a_unique_leaf_or_subscription_alias() {
    let catalog = catalog(
        r#"{
            "maker/future":{"aliases":["maker/old"],"limit":{"context":8000}},
            "openai-codex/only":{"aliases":["openai-codex/old-sub","shortcut"]},
            "xai/region/model":{"tool_call":true},
            "google/model":{"tool_call":false}
        }"#,
    );
    for id in ["future", "maker/old", "relay/future", "relay/maker/future"] {
        assert_eq!(
            catalog.capabilities_for(id).context_limit,
            Some(8000),
            "{id}"
        );
    }
    for id in [
        "different/future",
        "different/old",
        "maker/region/future",
        "relay/different/future",
        "only",
        "old-sub",
        "shortcut",
        "x-ai/model",
        "google-ai-studio/model",
    ] {
        assert!(catalog.resolve(id).is_none(), "{id}");
    }
    assert!(catalog.resolve("openai-codex/shortcut").is_some());
    assert_eq!(
        catalog.capabilities_for("x-ai/region/model").tool_call,
        Some(true)
    );
}

#[test]
fn codex_labels_use_catalog_names_without_guessing_ambiguous_models() {
    let catalog = catalog(
        r#"{
        "openai/new-family": {"name": "Future Native Name"},
        "openai/gpt-6.3-astra": {"name": "GPT-6.3 Astra"},
        "openai/gpt-6-custom": {"name": "GPT-6 Custom Preview"},
        "alpha/shared": {"name": "Alpha Name"},
        "beta/shared": {"name": "Beta Name"},
        "openai/invalid-name": {"name": "Bad\nName"},
        "openai/unnamed": {"family": "future"}
    }"#,
    );
    for (id, name) in [
        ("openai/new-family", "Future Native Name"),
        ("gpt-6.3-astra", "GPT-6.3 Astra"),
        ("gpt-6-custom", "GPT-6 Custom Preview"),
        ("new-family", "Future Native Name"),
        ("relay/new-family", "Future Native Name"),
        ("alpha/shared", "Alpha Name"),
        ("beta/shared", "Beta Name"),
        ("shared", "Shared"),
        ("unrelated/shared", "Shared"),
        ("invalid-name", "Invalid Name"),
        ("unnamed", "Unnamed"),
        ("gpt-123-future", "GPT-123 Future"),
    ] {
        assert_eq!(catalog.codex_display_name(id), name, "{id}");
    }
}

#[test]
fn accepts_models_dev_data_payload_and_maps_capabilities() {
    let catalog = catalog(
        r#"{
            "data": [
                {
                    "id": "openai/gpt-array",
                    "name": "GPT Array",
                    "architecture": {
                        "input_modalities": ["text", "image"],
                        "output_modalities": ["text"]
                    },
                    "context_length": 128000,
                    "supported_parameters": ["reasoning", "structured_outputs", "tools"]
                }
            ]
        }"#,
    );
    let metadata = catalog.resolve("relay/gpt-array").unwrap();
    assert_eq!(metadata.provider, "openai");
    assert_eq!(metadata.name.as_deref(), Some("GPT Array"));
    assert_eq!(metadata.capabilities.context_limit, Some(128000));
    assert_eq!(metadata.capabilities.input_modalities, ["text", "image"]);
    assert_eq!(metadata.capabilities.reasoning, Some(true));
    assert_eq!(metadata.capabilities.tool_call, Some(true));
    assert_eq!(metadata.capabilities.structured_output, Some(true));
}

#[test]
fn keeps_records_without_a_descriptive_name() {
    let catalog = catalog(
        r#"{
            "openai/unnamed": {
                "family": "gpt",
                "release_date": "2026-01-01"
            }
        }"#,
    );
    let metadata = catalog.resolve("openai/unnamed").unwrap();
    assert_eq!(metadata.name, None);
    assert_eq!(metadata.family.as_deref(), Some("gpt"));
}

#[test]
fn ambiguous_leaf_ids_are_not_guessed() {
    let catalog = catalog(
        r#"{
            "openai/shared":{"name":"OpenAI Shared","family":"gpt"},
            "anthropic/shared":{"name":"Anthropic Shared","family":"claude"}
        }"#,
    );
    assert!(catalog.resolve("shared").is_none());
    assert!(catalog.resolve("relay/shared").is_none());
    assert!(catalog.resolve("openai/shared").is_some());
}

#[test]
fn provider_blocks_follow_catalog_and_preserve_manual_override() {
    let catalog = catalog(
        r#"{
        "xai/model-x":{"family":"line-x"},
        "google/model-g":{"family":"line-g"},
        "openai/model-o":{"family":"line-o"},
        "anthropic/model-a":{"family":"line-a"},
        "another/model-n":{"family":"line-n"}
    }"#,
    );
    let inventory = [
        "unknown", "model-x", "model-n", "model-a", "model-g", "model-o",
    ];
    assert_eq!(
        catalog.order_model_ids(inventory),
        [
            "model-o", "model-a", "model-g", "model-x", "model-n", "unknown"
        ]
    );
    let manual = inventory.map(str::to_string);
    assert_eq!(catalog.merge_display_order(inventory, &manual), inventory);
    assert_eq!(
        catalog.merge_display_order(inventory, &[]),
        catalog.order_model_ids(inventory)
    );
}

#[test]
fn provider_order_does_not_use_release_dates() {
    let catalog = catalog(
        r#"{
            "openai/old":{"name":"Old","family":"gpt","release_date":"2025-01-01"},
            "openai/new":{"name":"New","family":"gpt","release_date":"2026-01-01"}
        }"#,
    );
    assert_eq!(
        catalog.order_model_ids(["unknown", "old", "new"]),
        ["new", "old", "unknown"]
    );
    assert_eq!(
        catalog.order_model_ids(["unknown", "new", "old"]),
        ["new", "old", "unknown"]
    );
}

#[test]
fn inferred_provider_blocks_match_native_model_ids() {
    let catalog = catalog(r#"{"openai/placeholder":{}}"#);
    assert_eq!(
        catalog.order_model_ids([
            "grok-4",
            "mystery-model",
            "gemini-2.5",
            "claude-sonnet-5",
            "gpt-6-luna",
            "o3",
        ]),
        [
            "gpt-6-luna",
            "o3",
            "claude-sonnet-5",
            "gemini-2.5",
            "grok-4",
            "mystery-model",
        ]
    );
}

#[test]
fn new_generations_sort_numerically_within_each_line_without_saved_positions() {
    let catalog = ModelMetadataCatalog::empty();
    let expected = [
        "gpt-6.10.2-astra",
        "GPT-6.10-Astra",
        "gpt-6.9-astra",
        "gpt-6-astra",
        "gpt-7-sol",
        "gpt-6.10-sol",
        "gpt-8-terra",
        "gpt-9-luna",
    ];
    let mut inventory = expected;
    inventory.reverse();
    for _ in 0..inventory.len() {
        inventory.rotate_left(1);
        assert_eq!(catalog.order_model_ids(inventory), expected);
    }
}

#[test]
fn unlisted_lines_keep_their_variants_and_snapshots_together() {
    let catalog = ModelMetadataCatalog::empty();
    let expected = [
        "gpt-6-astra",
        "gpt-7",
        "gpt-7-codex-spark-preview",
        "gpt-7-mini",
        "gpt-7-blue-star",
        "gpt-7-blue-star-codex-spark-preview",
        "gpt-7-blue-star-mini",
        "gpt-7-blue-star-mini-2026-01-01:batch",
        "gpt-6.9-blue-star",
        "gpt-8-orbit",
    ];
    assert_eq!(
        catalog.order_model_ids(expected.into_iter().rev()),
        expected
    );
    let identity = catalog.display_identity_for("gpt-7-blue-star-mini-2026-01-01:batch");
    assert_eq!(identity.class, "blue-star");
    assert_eq!(identity.version, [7]);
    assert_eq!(identity.variant, "mini-batch");
    assert_eq!(identity.snapshot, Some(20260101));
    assert_eq!(catalog.protocol_group_for("gpt-7-blue-star-mini"), None);
}

#[test]
fn canonical_ids_sort_new_lines_without_rewriting_source_ids() {
    let catalog = catalog(
        r#"{
          "host/first":{"canonical_model_id":"anthropic/claude-orbit-6-9"},
          "host/second":{"canonical_model_id":"anthropic/claude-orbit-6-10-preview"},
          "host/third":{"canonical_model_id":"anthropic/claude-orbit-6-10"}
        }"#,
    );
    let ids = ["host/first", "host/second", "host/third"];
    let expected = ["host/third", "host/second", "host/first"];
    assert_eq!(catalog.order_model_ids(ids), expected);
    let exported = catalog.export_reference_catalog();
    let exported_ids = exported.models.iter().map(|row| row.id.as_str());
    assert_eq!(exported_ids.collect::<Vec<_>>(), expected);
}

#[test]
fn other_provider_blocks_are_alphabetical_and_stable() {
    let catalog = catalog(
        r#"{
            "beta/model-b":{},
            "alpha/model-a2":{},
            "alpha/model-a1":{},
            "openai/model-o":{}
        }"#,
    );
    assert_eq!(
        catalog.order_model_ids(["model-b", "model-a2", "model-a1", "model-o"]),
        ["model-o", "model-a2", "model-a1", "model-b"]
    );
}

#[test]
fn clearing_saved_order_restores_provider_blocks() {
    let catalog = catalog(
        r#"{
            "anthropic/claude-old":{"release_date":"2025-10-15","last_updated":"2026-09-19"},
            "anthropic/claude-new":{"release_date":"2026-09-01"},
            "openai/gpt-old":{"release_date":"2025-01-01"},
            "openai/gpt-new":{"release_date":"2026-09-04"},
            "google/gemini-old":{"release_date":"2025-01-01"},
            "google/gemini-new":{"release_date":"2026-02-19"},
            "google/gemini-undated":{}
        }"#,
    );
    let inventory = [
        "claude-old",
        "gpt-old",
        "gemini-undated",
        "gemini-old",
        "claude-new",
        "gpt-new",
        "gemini-new",
        "unknown",
    ];
    let manual = inventory.map(str::to_string);
    assert_eq!(catalog.merge_display_order(inventory, &manual), manual);
    let reset = catalog.merge_display_order(inventory, &[]);
    assert_eq!(
        reset,
        [
            "gpt-new",
            "gpt-old",
            "claude-new",
            "claude-old",
            "gemini-new",
            "gemini-old",
            "gemini-undated",
            "unknown",
        ]
    );
    assert_eq!(catalog.merge_display_order(&reset, &[]), reset);
}

#[test]
fn saved_models_keep_their_relative_order() {
    let catalog = catalog(
        r#"{
            "openai/new":{"name":"New","family":"gpt","release_date":"2026-01-01"},
            "openai/middle":{"name":"Middle","family":"gpt","release_date":"2025-01-01"},
            "openai/old":{"name":"Old","family":"gpt","release_date":"2024-01-01"}
        }"#,
    );
    let ordered = catalog.merge_display_order(
        ["old", "middle", "new"],
        &["old".to_string(), "new".to_string()],
    );
    assert_eq!(ordered, ["middle", "old", "new"]);
    assert_eq!(
        ordered
            .iter()
            .filter(|model| ["old", "new"].contains(&model.as_str()))
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["old", "new"]
    );
}

#[test]
fn keeps_source_and_canonical_model_identity_separate() {
    let catalog = catalog(
        r#"{
            "google-vertex/claude-sonnet-6-1": {
                "name": "Claude Sonnet",
                "canonical_model_id": "anthropic/claude-sonnet-6-1"
            }
        }"#,
    );
    let metadata = catalog.resolve("google-vertex/claude-sonnet-6-1").unwrap();
    assert_eq!(metadata.source_model_id, "google-vertex/claude-sonnet-6-1");
    assert_eq!(
        metadata.canonical_model_id.as_deref(),
        Some("anthropic/claude-sonnet-6-1")
    );
}

#[test]
fn preferred_protocol_follows_the_model_group_not_the_host() {
    let catalog = catalog(
        r#"{
            "openai/gpt-test": {"name": "GPT Test", "family": "gpt"},
            "anthropic/claude-test": {"name": "Claude Test", "family": "claude"},
            "google/gemini-test": {"name": "Gemini Test", "family": "gemini"},
            "deepseek/deepseek-test": {"name": "DeepSeek Test", "family": "deepseek"},
            "openrouter/gpt-reseller": {
                "name": "GPT Reseller",
                "family": "gpt",
                "canonical_model_id": "openai/gpt-reseller"
            },
            "google-vertex/claude-vertex": {
                "name": "Claude Vertex",
                "canonical_model_id": "anthropic/claude-vertex"
            },
            "google-vertex/claude-family-only": {
                "name": "Claude Family Only",
                "family": "claude"
            },
            "groq/oss-test": {"name": "OSS Test", "family": "gpt-oss"}
        }"#,
    );
    for (model, expected) in [
        ("openai/gpt-test", WireApi::Responses),
        ("anthropic/claude-test", WireApi::Messages),
        ("google/gemini-test", WireApi::Gemini),
        ("deepseek/deepseek-test", WireApi::Responses),
        // A Relay-qualified or bare ID resolves through its unique leaf.
        ("relay/gpt-test", WireApi::Responses),
        ("claude-test", WireApi::Messages),
        // The reseller namespace never decides; the canonical group does.
        ("openrouter/gpt-reseller", WireApi::Responses),
        ("google-vertex/claude-vertex", WireApi::Messages),
        // Without a canonical ID the family still outranks the host namespace.
        ("google-vertex/claude-family-only", WireApi::Messages),
        // Open-weight models share the Responses preference.
        ("groq/oss-test", WireApi::Responses),
    ] {
        assert_eq!(
            catalog.preferred_protocol_for(model),
            Some(expected),
            "{model}"
        );
    }
}

#[test]
fn preferred_protocol_is_unknown_for_unresolved_or_ambiguous_models() {
    let catalog = catalog(
        r#"{
            "alpha/shared": {"name": "Alpha Name"},
            "beta/shared": {"name": "Beta Name"},
            "openai/gpt-test": {"name": "GPT Test", "family": "gpt"},
            "gpt-capabilities-only": {"service_tiers": ["priority", "ultrafast"]}
        }"#,
    );
    assert_eq!(catalog.preferred_protocol_for("unlisted-model"), None);
    assert_eq!(catalog.preferred_protocol_for("shared"), None);
    assert_eq!(
        catalog.preferred_protocol_for("gpt-capabilities-only"),
        None
    );
}
