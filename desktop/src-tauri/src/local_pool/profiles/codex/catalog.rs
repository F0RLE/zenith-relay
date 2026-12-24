use crate::local_pool::error::Result;
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
#[cfg(test)]
use std::fs;
use std::{collections::HashSet, path::Path};
pub(super) use zenith_relay_core::catalog::MAX_MODEL_CATALOG_BYTES;
use zenith_relay_core::model_metadata::ModelMetadataCatalog;
use zenith_relay_core::{
    CODEX_RELAY_CATALOG_HASH, codex_catalog_entry_is_compatible, codex_model_display_name,
    codex_model_is_picker_eligible, decode_codex_model_alias,
    normalize_upstream_codex_catalog_entry, routed_codex_catalog_entry,
};

const DIRECT_SOURCE_FALLBACK_PRIORITY: u64 = 1_000;

mod installed;

pub(in crate::local_pool) use installed::bundled_codex_modes;
#[cfg(test)]
use installed::{codex_cli_file_name, newest_installed_codex_executable};
#[cfg(test)]
use std::time::SystemTime;

mod direct;

#[cfg(test)]
pub(in crate::local_pool::profiles::codex) use direct::direct_source_model_catalog_with_manifest;
use direct::{catalog_entry_is_picker_eligible, model_slug};
pub(in crate::local_pool::profiles::codex) use direct::{
    direct_source_model_catalog_with_capabilities, is_native_catalog_entry,
};

mod input;
mod managed;

pub(crate) use input::CodexCatalog;
pub(super) use managed::build_managed_model_catalog_for_refresh;
#[cfg(test)]
pub(super) use managed::build_managed_model_catalog_with_bundled;
pub(super) use managed::{
    build_managed_model_catalog, read_catalog_values, serialize_model_catalog,
};
use managed::{collect_native_catalog_template, normalize_model_catalog_values};

#[cfg(test)]
mod mode_tests {
    use super::*;
    use zenith_relay_core::catalog::official_codex_mode_rows;

    #[test]
    fn bundled_codex_metadata_uses_exact_models_and_only_client_owned_fields() {
        let catalog = json!({"models": [
            {"slug": "gpt-future", "supported_reasoning_levels": [
                {"effort": "max"}, {"effort": "ultra"}, {"effort": "persistent"}
            ], "multi_agent_version": "v2", "multi_agent_reasoning_effort": "xhigh",
               "base_instructions": "not a Relay instruction",
               "context_window": 272000, "max_context_window": 872000,
               "auto_compact_token_limit": 244800, "effective_context_window_percent": 95},
            {"slug": "gpt-short", "context_window": 272000, "max_context_window": 872000,
               "auto_compact_token_limit": 244800, "effective_context_window_percent": 95,
               "supported_reasoning_levels": [{"effort": "max"}]},
            {"slug": "gpt-other", "supported_reasoning_levels": [{"effort": "max"}]}
        ]});
        let official = official_codex_mode_rows(&catalog);
        assert_eq!(
            official["gpt-future"]["supported_reasoning_levels"],
            json!([{"effort":"ultra"},{"effort":"persistent"}])
        );
        assert!(!official.contains_key("gpt-other"));
        assert!(!official.contains_key("gpt-short"));
        for field in [
            "context_window",
            "max_context_window",
            "auto_compact_token_limit",
            "effective_context_window_percent",
        ] {
            assert!(official["gpt-future"].get(field).is_none(), "{field}");
        }
        let mut relay = routed_codex_catalog_entry(None, "gpt-future", 1_000, None);
        relay["slug"] = json!("gpt-future");
        relay["context_window"] = json!(500_000);
        relay["max_context_window"] = json!(1_050_000);
        relay["auto_compact_token_limit"] = json!(450_000);
        relay["effective_context_window_percent"] = json!(100);
        relay["supported_reasoning_levels"] = json!([
            {"effort": "xhigh", "description": "Extra high"},
            {"effort": "max", "description": "Maximum"}
        ]);
        assert!(codex_catalog_entry_is_compatible(&relay));
        let mut qualified = routed_codex_catalog_entry(None, "vendor/gpt-future", 1_001, None);
        qualified["supported_reasoning_levels"] = json!([{"effort": "xhigh"}, {"effort": "max"}]);
        let relay_catalog = json!({"models": [relay, qualified]});
        let home = crate::files::test_temp_root("codex-ultra");
        let managed = build_managed_model_catalog_with_bundled(
            &home,
            None,
            None,
            &relay_catalog.to_string(),
            official,
        )
        .unwrap();
        let managed: Value = serde_json::from_str(&managed).unwrap();
        // Direct API profiles don't have an owning ChatGPT account card.
        assert_eq!(
            managed["models"][0]["supported_reasoning_levels"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert_eq!(
            managed["models"][0]["supported_reasoning_levels"][2]["effort"],
            "ultra"
        );
        assert_eq!(managed["models"][0]["multi_agent_version"], "v2");
        assert_eq!(managed["models"][0]["context_window"], 500_000);
        assert_eq!(managed["models"][0]["max_context_window"], 1_050_000);
        assert_eq!(managed["models"][0]["auto_compact_token_limit"], 450_000);
        assert_eq!(
            managed["models"][0]["effective_context_window_percent"],
            100
        );
        assert_eq!(
            managed["models"][0]["multi_agent_reasoning_effort"],
            "xhigh"
        );
        assert_ne!(
            managed["models"][0]["base_instructions"],
            "not a Relay instruction"
        );
        assert_eq!(
            managed["models"][1]["supported_reasoning_levels"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn managed_catalog_adds_gpt_6_sol_ultra_without_a_child_effort() {
        let official = official_codex_mode_rows(&json!({"models": [{
            "slug": "gpt-6-sol",
            "supported_reasoning_levels": [{"effort": "ultra"}],
            "multi_agent_version": "v2",
            "base_instructions": "not a Relay instruction"
        }]}));
        let slug = zenith_relay_core::codex_model_alias("gpt-6-sol");
        let mut relay = routed_codex_catalog_entry(None, "gpt-6-sol", 1_000, None);
        relay["slug"] = json!(slug);
        relay["supported_reasoning_levels"] = json!([
            {"effort": "high", "description": "high"},
            {"effort": "max", "description": "max"}
        ]);
        let mut grok = routed_codex_catalog_entry(None, "grok-4.7", 1_001, None);
        grok["supported_reasoning_levels"] = json!([
            {"effort": "high", "description": "high"},
            {"effort": "max", "description": "max"}
        ]);
        let home = crate::files::test_temp_root("codex-ultra-sol");
        let managed = build_managed_model_catalog_with_bundled(
            &home,
            None,
            None,
            &json!({"models": [relay, grok]}).to_string(),
            official,
        )
        .unwrap();
        let managed: Value = serde_json::from_str(&managed).unwrap();
        let sol = &managed["models"][0];
        assert_eq!(sol["supported_reasoning_levels"][2]["effort"], "ultra");
        assert_eq!(
            sol["supported_reasoning_levels"][2]["description"],
            "Ultra (agents)"
        );
        assert_eq!(sol["multi_agent_version"], "v2");
        assert!(sol.get("multi_agent_reasoning_effort").is_none());
        assert_ne!(sol["base_instructions"], "not a Relay instruction");
        assert!(
            managed["models"][1]["supported_reasoning_levels"]
                .as_array()
                .unwrap()
                .iter()
                .all(|level| level["effort"] != "ultra")
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn installed_codex_cli_is_the_only_external_ultra_metadata_source() {
        let cli = json!({"models": [{"slug": "gpt-6-sol", "supported_reasoning_levels": [
            {"effort": "max"}
        ]}]});
        assert!(official_codex_mode_rows(&cli).is_empty());

        let root = crate::files::test_temp_root("codex-bin");
        let older = root.join("older");
        let newer = root.join("newer");
        fs::create_dir_all(&older).unwrap();
        fs::create_dir_all(&newer).unwrap();
        let older_cli = older.join(codex_cli_file_name());
        let newer_cli = newer.join(codex_cli_file_name());
        fs::write(&older_cli, b"old").unwrap();
        fs::write(&newer_cli, b"new").unwrap();
        fs::write(root.join(codex_cli_file_name()), b"not a version directory").unwrap();
        fs::write(newer.join("codex.cmd"), b"ignore").unwrap();
        let now = SystemTime::now();
        fs::File::options()
            .write(true)
            .open(&older_cli)
            .unwrap()
            .set_modified(now - std::time::Duration::from_secs(120))
            .unwrap();
        fs::File::options()
            .write(true)
            .open(&newer_cli)
            .unwrap()
            .set_modified(now)
            .unwrap();
        assert_eq!(
            newest_installed_codex_executable(&root).as_deref(),
            Some(newer_cli.as_path())
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn accepts_chatgpt_catalogs_larger_than_legacy_512_kib_limit() {
        let catalog = json!({
            "models": [{
                "slug": "gpt-large-catalog",
                "description": "x".repeat(600 * 1024)
            }]
        });
        let content = serde_json::to_vec(&catalog).unwrap();
        assert!(content.len() > 512 * 1024);
        assert_eq!(read_catalog_values(&content, false).unwrap().len(), 1);
    }

    #[test]
    fn catalog_reads_preserve_size_limits_and_strict_compatibility() {
        let partial = json!({"slug": "gpt-synthetic"});
        let content = json!({"models": [partial]}).to_string();
        assert_eq!(
            read_catalog_values(content.as_bytes(), false).unwrap(),
            vec![partial]
        );
        assert_eq!(
            read_catalog_values(content.as_bytes(), true)
                .unwrap_err()
                .message,
            "ChatGPT model catalog contains incompatible model entries"
        );
        let max_rows = json!({"models": vec![Value::Null; 4_096]}).to_string();
        assert_eq!(
            read_catalog_values(max_rows.as_bytes(), false)
                .unwrap()
                .len(),
            4_096
        );
        let too_many = json!({"models": vec![Value::Null; 4_097]}).to_string();
        assert_eq!(
            read_catalog_values(too_many.as_bytes(), false)
                .unwrap_err()
                .message,
            "ChatGPT model catalog has no usable models"
        );
        let too_large = vec![b' '; MAX_MODEL_CATALOG_BYTES + 1];
        assert_eq!(
            read_catalog_values(&too_large, false).unwrap_err().message,
            "ChatGPT model catalog exceeds 4 MiB"
        );
    }

    #[test]
    fn published_catalog_keeps_a_byte_budget_even_with_pretty_printing() {
        let overhead = r#"{"models":[{"description":""}]}"#.len() + 1;
        let within_budget = json!({"description": "x".repeat(MAX_MODEL_CATALOG_BYTES - overhead)});
        let content = serialize_model_catalog(&[within_budget]).unwrap();
        assert_eq!(content.len(), MAX_MODEL_CATALOG_BYTES);
        assert_eq!(
            read_catalog_values(content.as_bytes(), false)
                .unwrap()
                .len(),
            1
        );

        let outside_budget =
            json!({"description": "x".repeat(MAX_MODEL_CATALOG_BYTES - overhead + 1)});
        let error = serialize_model_catalog(&[outside_budget]).unwrap_err();
        assert_eq!(error.message, "ChatGPT model catalog exceeds 4 MiB");
    }
}
