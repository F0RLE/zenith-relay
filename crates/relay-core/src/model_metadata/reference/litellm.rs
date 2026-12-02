use super::provider_scoped_id;
use crate::model_metadata::reasoning::parse_effort_flags;
use serde_json::{Map, Value, json};

pub(super) fn project_records(payload: Option<Value>) -> Vec<(String, Value)> {
    let Some(Value::Object(records)) = payload else {
        return Vec::new();
    };
    records.into_iter().filter_map(project_record).collect()
}

fn project_record((model_id, record): (String, Value)) -> Option<(String, Value)> {
    let Value::Object(mut fields) = record else {
        return None;
    };
    if model_id == "sample_spec" {
        return None;
    }
    let provider = fields.get("litellm_provider")?.as_str()?;
    let qualified_id = provider_scoped_id(provider, &model_id);
    let efforts = parse_effort_flags(&fields);

    // Insertion order is part of the merged JSON revision.
    let mut projected = Map::new();
    for (from, to) in [
        ("supports_function_calling", "tool_call"),
        ("supports_response_schema", "structured_output"),
        ("supports_vision", "attachment"),
        ("supports_reasoning", "reasoning"),
        ("supports_prompt_caching", "prompt_caching"),
        ("supports_parallel_function_calling", "parallel_tool_call"),
        ("supports_tool_choice", "tool_choice"),
        ("supports_native_streaming", "streaming"),
    ] {
        if let Some(flag) = fields.get(from).and_then(Value::as_bool) {
            projected.insert(to.into(), flag.into());
        }
    }
    for field in [
        "aliases",
        "canonical_model_id",
        "protocol_preferences",
        "supported_modalities",
        "supported_output_modalities",
        "supported_service_tiers",
        "service_tiers",
        "supported_parameters",
        "reasoning_options",
    ] {
        if let Some(value) = fields.swap_remove(field) {
            projected.insert(field.into(), value);
        }
    }
    if !efforts.is_empty() {
        projected.insert("reasoning_effort_levels".into(), json!(efforts));
    }
    let mut modalities = Map::new();
    for (from, to) in [
        ("supported_modalities", "input"),
        ("supported_output_modalities", "output"),
    ] {
        if let Some(value) = projected.get(from).filter(|value| value.is_array()) {
            modalities.insert(to.into(), value.clone());
        }
    }
    if !modalities.is_empty() {
        projected.insert("modalities".into(), modalities.into());
    }
    let mut token_limits = Map::new();
    // Legacy `max_tokens` is not context evidence.
    for (from, to) in [
        ("max_input_tokens", "input"),
        ("max_output_tokens", "output"),
    ] {
        if let Some(limit) = fields
            .get(from)
            .and_then(Value::as_u64)
            .filter(|limit| *limit > 0)
        {
            token_limits.insert(to.into(), limit.into());
        }
    }
    if !token_limits.is_empty() {
        projected.insert("limit".into(), token_limits.into());
    }
    Some((qualified_id, projected.into()))
}

#[cfg(test)]
mod tests;
