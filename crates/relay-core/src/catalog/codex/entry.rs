use super::super::context::context_window;
use super::shape::{
    catalog_entry_base, compact_reasoning_level_descriptions, default_string_array,
    optional_non_empty_string, prefer_medium_reasoning_default, upstream_reasoning_levels,
    valid_truncation_policy,
};
use super::{
    CODEX_CATALOG_PRIORITY_BASE, CODEX_RELAY_CATALOG_HASH, codex_catalog_entry_is_compatible,
    codex_model_alias, codex_model_display_name, set_codex_service_tiers,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub(super) const ROUTED_CODEX_BASE_INSTRUCTIONS: &str = concat!(
    "You are a coding agent. Follow the user's instructions and use the available tools. ",
    "Edit files with apply_patch, not the shell or Python. ",
    "Run commands in PowerShell on Windows, and in the user's shell on macOS and Linux. ",
    "When a user asks to use a model for a subagent, inspect the current Relay model catalog ",
    "before saying that the model is unavailable. Do not assume that only GPT models are ",
    "available. Relay model aliases beginning with `zenith/` are routable model IDs; use ",
    "the exact catalog ID for the request and show the decoded model name to the user."
);

pub fn routed_codex_catalog_entry(
    template: Option<&Map<String, Value>>,
    model: &str,
    priority: u64,
    advertised_context_window: Option<u64>,
) -> Value {
    let mut catalog_entry = template.cloned().unwrap_or_default();
    for key in [
        "availability_nux",
        "model_messages",
        "supports_websockets",
        "upgrade",
        "tool_mode",
        "multi_agent_version",
        "multi_agent_reasoning_effort",
        "auto_review_model_override",
        "additional_speed_tiers",
        "service_tiers",
        "default_service_tier",
        "service_tier",
    ] {
        catalog_entry.remove(key);
    }

    catalog_entry.insert("slug".into(), Value::String(codex_model_alias(model)));
    catalog_entry.insert(
        "display_name".into(),
        Value::String(codex_model_display_name(model)),
    );
    catalog_entry.insert(
        "description".into(),
        Value::String("Available through Zenith Relay.".into()),
    );
    catalog_entry.insert("owned_by".into(), Value::String("zenith-relay".into()));
    catalog_entry.insert("shell_type".into(), Value::String("shell_command".into()));
    catalog_entry.insert("visibility".into(), Value::String("list".into()));
    catalog_entry.insert("supported_in_api".into(), Value::Bool(true));
    catalog_entry.insert("use_responses_lite".into(), Value::Bool(false));
    catalog_entry.insert(
        "priority".into(),
        Value::Number(priority.min(i32::MAX as u64).into()),
    );
    catalog_entry.insert(
        "base_instructions".into(),
        Value::String(ROUTED_CODEX_BASE_INSTRUCTIONS.into()),
    );
    catalog_entry.remove("default_reasoning_level");
    catalog_entry.insert("supported_reasoning_levels".into(), json!([]));
    catalog_entry.insert(
        "default_reasoning_summary".into(),
        Value::String("none".into()),
    );
    catalog_entry.insert(
        "supports_reasoning_summary_parameter".into(),
        Value::Bool(false),
    );
    catalog_entry.insert("supports_reasoning_summaries".into(), Value::Bool(false));
    catalog_entry.insert(
        "include_skills_usage_instructions".into(),
        Value::Bool(false),
    );
    catalog_entry.insert("support_verbosity".into(), Value::Bool(false));
    catalog_entry.insert("default_verbosity".into(), Value::Null);
    // Default to serial tool calls. Enable parallel calls only with evidence
    // from the selected upstream's structured Codex catalog.
    catalog_entry.insert("supports_parallel_tool_calls".into(), Value::Bool(false));
    catalog_entry.insert("supports_search_tool".into(), Value::Bool(false));
    catalog_entry.insert("web_search_tool_type".into(), Value::String("text".into()));
    catalog_entry.insert("supports_image_detail_original".into(), Value::Bool(false));
    // Optional input types require model evidence at the publication boundary.
    catalog_entry.insert("input_modalities".into(), json!(["text"]));
    catalog_entry.insert("experimental_supported_tools".into(), json!([]));
    catalog_entry.insert(
        "apply_patch_tool_type".into(),
        Value::String("freeform".into()),
    );
    // Codex requires this client-side parsing default in every catalog entry.
    catalog_entry.insert(
        "truncation_policy".into(),
        json!({"mode": "tokens", "limit": 10000}),
    );
    // Replace template limits with this model's supplied context window.
    catalog_entry.remove("context_window");
    catalog_entry.remove("max_context_window");
    if let Some(context_window) = advertised_context_window.filter(|window| *window > 0) {
        catalog_entry.insert("max_context_window".into(), context_window.into());
    }
    // Do not synthesize auto-compaction metadata for routed models. The
    // client owns that policy, and publishing a Relay-side limit would make
    // the catalog claim a capability that was never observed upstream.
    catalog_entry.remove("auto_compact_token_limit");
    catalog_entry.remove("effective_context_window_percent");
    catalog_entry.insert(
        "comp_hash".into(),
        Value::String(CODEX_RELAY_CATALOG_HASH.into()),
    );
    Value::Object(catalog_entry)
}

/// Codex uses the numeric priority as the picker sort key. Keep it unique
/// after combining native upstream rows with Relay-generated fallback rows.
pub fn normalize_codex_catalog_priorities(models: &mut [Value]) {
    for (index, model) in models.iter_mut().enumerate() {
        let Some(catalog_entry) = model.as_object_mut() else {
            continue;
        };
        let priority = CODEX_CATALOG_PRIORITY_BASE.saturating_add(index as u64);
        catalog_entry.insert("priority".into(), priority.into());
    }
}

/// Only client orchestration hints, never inventory, prompts or transport limits.
pub fn official_codex_mode_rows(catalog: &Value) -> BTreeMap<String, Value> {
    official_codex_rows(catalog, &["ultra", "persistent"])
}

/// Ultra-only projection for callers that do not handle Persistent.
pub fn official_codex_ultra_rows(catalog: &Value) -> BTreeMap<String, Value> {
    official_codex_rows(catalog, &["ultra"])
}

fn official_codex_rows(catalog: &Value, modes: &[&str]) -> BTreeMap<String, Value> {
    catalog
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|model| {
            let slug = model.get("slug")?.as_str()?;
            if !crate::is_valid_model_id(slug) {
                return None;
            }
            let levels = modes
                .iter()
                .filter(|mode| declares_mode(model, mode))
                .map(|mode| json!({"effort":mode}))
                .collect::<Vec<_>>();
            if levels.is_empty() {
                return None;
            }
            let mut row = json!({"slug":slug,"supported_reasoning_levels":levels});
            if declares_ultra(&row) {
                for field in ["multi_agent_version", "multi_agent_reasoning_effort"] {
                    if let Some(value) = model.get(field).and_then(Value::as_str) {
                        row[field] = json!(value);
                    }
                }
            }
            Some((crate::model_id_key(slug), row))
        })
        .collect()
}

pub(crate) fn declares_ultra(model: &Value) -> bool {
    declares_mode(model, "ultra")
}

pub(crate) fn declares_persistent(model: &Value) -> bool {
    declares_mode(model, "persistent")
}

fn declares_mode(model: &Value, mode: &str) -> bool {
    model
        .get("supported_reasoning_levels")
        .and_then(Value::as_array)
        .is_some_and(|levels| {
            levels
                .iter()
                .any(|level| level.get("effort").and_then(Value::as_str) == Some(mode))
        })
}

/// Ultra controls Codex orchestration, separately from provider effort. Only
/// an exact Codex-owned model card may enable it. Require Max and any
/// override: Codex applies multi_agent_reasoning_effort to the first turn too.
/// Never copy transport capabilities or instructions from the reference card.
pub fn apply_codex_ultra_from_official_model(
    catalog_entry: &mut Value,
    official_model: &Value,
    upstream_model: &str,
) -> bool {
    if official_model
        .get("slug")
        .and_then(Value::as_str)
        .is_none_or(|slug| !slug.eq_ignore_ascii_case(upstream_model))
        || !declares_ultra(official_model)
        || official_model["multi_agent_version"] == "disabled"
        || catalog_entry["multi_agent_version"] == "disabled"
    {
        return false;
    }
    let Some(levels) = catalog_entry
        .get_mut("supported_reasoning_levels")
        .and_then(Value::as_array_mut)
    else {
        return false;
    };
    let supports = |effort: &str| {
        levels.iter().any(|level| {
            level
                .get("effort")
                .and_then(Value::as_str)
                .is_some_and(|candidate| candidate.eq_ignore_ascii_case(effort))
        })
    };
    let override_effort = official_model
        .get("multi_agent_reasoning_effort")
        .and_then(Value::as_str);
    if !supports("max") || override_effort.is_some_and(|effort| !supports(effort)) {
        return false;
    }
    if !supports("ultra") {
        levels.push(json!({"effort": "ultra", "description": "Ultra (agents)"}));
    }
    if let Some(version) = official_model
        .get("multi_agent_version")
        .and_then(Value::as_str)
        .filter(|version| matches!(*version, "v1" | "v2"))
    {
        catalog_entry["multi_agent_version"] = json!(version);
    }
    if let Some(effort) = override_effort {
        catalog_entry["multi_agent_reasoning_effort"] = json!(effort);
    } else if let Some(fields) = catalog_entry.as_object_mut() {
        fields.remove("multi_agent_reasoning_effort");
    }
    true
}

pub fn normalize_upstream_codex_catalog_entry(
    template: &Map<String, Value>,
    model: &str,
    priority: u64,
    advertised_context_window: Option<u64>,
) -> Option<Value> {
    let mut catalog_entry =
        catalog_entry_base(template, model, priority, advertised_context_window)?;

    if let Some(image_input) = super::super::source_model_declares_image_input(template) {
        catalog_entry.insert(
            "input_modalities".into(),
            if image_input {
                json!(["text", "image"])
            } else {
                json!(["text"])
            },
        );
    }

    if let Some(default_reasoning_level) = template.get("default_reasoning_level")
        && optional_non_empty_string(template, "default_reasoning_level")
    {
        catalog_entry.insert(
            "default_reasoning_level".into(),
            default_reasoning_level.clone(),
        );
    }

    if let Some(reasoning_levels) = upstream_reasoning_levels(template) {
        catalog_entry.insert("supported_reasoning_levels".into(), reasoning_levels);
        compact_reasoning_level_descriptions(&mut catalog_entry);
    }
    // API routes use Relay's neutral automatic default and never inherit an
    // upstream automatic default such as `ultra`.
    prefer_medium_reasoning_default(&mut catalog_entry);

    for key in [
        "supports_parallel_tool_calls",
        "supports_search_tool",
        "supports_image_detail_original",
        "include_skills_usage_instructions",
        "supports_reasoning_summary_parameter",
        "supports_reasoning_summaries",
    ] {
        if template.get(key).is_some_and(Value::is_boolean) {
            catalog_entry.insert(key.into(), template[key].clone());
        }
    }

    for key in ["default_reasoning_summary", "web_search_tool_type"] {
        let accepted = if key == "default_reasoning_summary" {
            ["auto", "concise", "detailed", "none"].as_slice()
        } else {
            ["text", "text_and_image"].as_slice()
        };
        if template
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|parameter_value| accepted.contains(&parameter_value))
        {
            catalog_entry.insert(key.into(), template[key].clone());
        }
    }

    if let Some(supported_tools) = template.get("experimental_supported_tools") {
        let mut candidate = Map::new();
        candidate.insert(
            "experimental_supported_tools".into(),
            supported_tools.clone(),
        );
        if default_string_array(&candidate, "experimental_supported_tools") {
            catalog_entry.insert(
                "experimental_supported_tools".into(),
                supported_tools.clone(),
            );
        }
    }
    if let Some(truncation_policy) = template.get("truncation_policy") {
        let mut candidate = Map::new();
        candidate.insert("truncation_policy".into(), truncation_policy.clone());
        if valid_truncation_policy(&candidate) {
            catalog_entry.insert("truncation_policy".into(), truncation_policy.clone());
        }
    }

    if advertised_context_window.is_none()
        && let Some(upstream_context_window) =
            template.get("context_window").and_then(context_window)
    {
        catalog_entry.insert("context_window".into(), upstream_context_window.into());
        if let Some(max_context_window) =
            template.get("max_context_window").and_then(context_window)
        {
            catalog_entry.insert("max_context_window".into(), max_context_window.into());
        }
    }

    let mut catalog_value = Value::Object(catalog_entry);
    set_codex_service_tiers(
        &mut catalog_value,
        &super::super::model_service_tiers(model, &[]),
    );
    codex_catalog_entry_is_compatible(&catalog_value).then_some(catalog_value)
}
