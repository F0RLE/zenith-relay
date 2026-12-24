use super::provider_scoped_id;
use crate::model_metadata::reasoning::parse_model_reasoning;
use serde_json::{Map, Value, json};

pub(super) fn project_records(payload: Option<Value>) -> Vec<(String, Value)> {
    let Some(Value::Object(records)) = payload else {
        return Vec::new();
    };
    records.into_iter().filter_map(project_record).collect()
}

fn project_record((model_id, record): (String, Value)) -> Option<(String, Value)> {
    let evidence = parse_model_reasoning(&record);
    let Value::Object(mut fields) = record else {
        return None;
    };
    if model_id == "sample_spec" {
        return None;
    }
    let provider = fields.get("litellm_provider")?.as_str()?;
    let qualified_id = provider_scoped_id(provider, &model_id);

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
        ("supports_mid_conversation_system", "interleaved_system"),
        ("supports_adaptive_thinking", "adaptive_thinking"),
        ("thinking_always_on", "reasoning_mandatory"),
        ("supports_web_search", "web_search"),
        ("supports_computer_use", "computer_use"),
        ("supports_tool_search", "tool_search"),
        ("supports_pdf_input", "pdf_input"),
        ("supports_audio_input", "audio_input"),
        ("supports_video_input", "video_input"),
        (
            "supports_native_structured_output",
            "native_structured_output",
        ),
    ] {
        if let Some(flag) = fields.get(from).and_then(Value::as_bool) {
            projected.insert(to.into(), flag.into());
        }
    }
    if let Some(min) = fields
        .get("prompt_cache_min_tokens")
        .and_then(Value::as_u64)
    {
        projected.insert("prompt_cache_min_tokens".into(), min.into());
    }
    if let Some(mode) = fields.get("mode").and_then(Value::as_str) {
        projected.insert("model_type".into(), mode.into());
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
        "supported_endpoints",
        "deprecation_date",
        "successor_model",
        "reasoning_options",
    ] {
        if let Some(value) = fields.swap_remove(field) {
            projected.insert(field.into(), value);
        }
    }
    if evidence.supported != Some(false) && !evidence.levels.is_empty() {
        // Positive flags do not claim that other levels are unsupported.
        // Compare them only after the exact model's full list is known.
        let key = if evidence.levels_explicit {
            "reasoning_effort_levels"
        } else {
            "reasoning_effort_flags"
        };
        projected.insert(key.into(), json!(evidence.levels));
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
