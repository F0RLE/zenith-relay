//! SIWC preview request validation and preparation.
use crate::protocol::AdapterError;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const SIWC_AGENT_NAME: &str = "Codex";

pub(crate) fn sanitize_siwc_headers(headers: &mut reqwest::header::HeaderMap) {
    let removed: Vec<_> = headers
        .keys()
        .filter(|name| {
            !matches!(
                name.as_str(),
                "authorization"
                    | "content-type"
                    | "accept"
                    | "user-agent"
                    | "accept-encoding"
                    | "content-length"
            )
        })
        .cloned()
        .collect();
    for name in removed {
        headers.remove(name);
    }
}

/// Client response references are resolved by the runtime before preparation.
pub(crate) fn validate_siwc_client_request(body: &Value) -> Result<(), AdapterError> {
    validate_request(body, false)
}

fn validate_request(body: &Value, prepared: bool) -> Result<(), AdapterError> {
    let object = body
        .as_object()
        .ok_or_else(|| AdapterError::parameter_unsupported_for("body"))?;
    for field in [
        "background",
        "conversation",
        "max_tool_calls",
        "metadata",
        "moderation",
        "multi_agent",
        "prompt",
        "prompt_cache_retention",
        "safety_identifier",
        "temperature",
        "top_logprobs",
        "top_p",
        "truncation",
        "user",
    ] {
        if object.contains_key(field) {
            return Err(AdapterError::siwc_parameter_unsupported_for(field));
        }
    }
    if let Some(limit) = object
        .get("max_output_tokens")
        .filter(|limit| !limit.is_null())
        && !limit.as_u64().is_some_and(|limit| limit > 0)
    {
        return Err(AdapterError::invalid_request().with_parameter("max_output_tokens"));
    }
    if object
        .get("store")
        .is_some_and(|v| v != &Value::Bool(false))
    {
        return Err(AdapterError::parameter_unsupported_for("store"));
    }
    // `generate` belongs to response.create on a WebSocket, not HTTP.
    // Preserve no-generation warmups through the documented Responses cache
    // prewarm option rather than dropping false and accidentally generating.
    let prewarm = match object.get("generate") {
        None | Some(Value::Bool(true)) => false,
        Some(Value::Bool(false)) => true,
        Some(_) => return Err(AdapterError::parameter_unsupported_for("generate")),
    };
    if prewarm
        && object
            .get("prompt_cache_options")
            .is_some_and(|options| !options.is_object())
    {
        return Err(AdapterError::parameter_unsupported_for(
            "prompt_cache_options",
        ));
    }
    if let Some(tools) = object.get("tools") {
        // The adapter may add a single hosted clock after admission. Client
        // declarations and replayed additional_tools keep the preview allowlist.
        let persistent = prepared
            && body
                .pointer("/reasoning/experimental/persistent/deadline")
                .and_then(Value::as_str)
                == Some("24h")
            && body.pointer("/reasoning/effort").is_none()
            && body["model"].as_str().is_some_and(crate::is_valid_model_id);
        validate_tools(tools, persistent)?;
    }
    let items = match object.get("input") {
        None | Some(Value::String(_)) => &[][..],
        Some(Value::Array(items)) => items.as_slice(),
        Some(_) => return Err(AdapterError::parameter_unsupported_for("input")),
    };
    for item in items {
        if item.get("role").and_then(Value::as_str) == Some("system") {
            return Err(AdapterError::parameter_unsupported_for("input.role.system"));
        }
        if item.get("type").and_then(Value::as_str) == Some("additional_tools") {
            validate_siwc_tools(
                item.get("tools")
                    .ok_or_else(|| AdapterError::parameter_unsupported_for("additional_tools"))?,
            )?;
        }
        if let Some(content) = item.get("content").and_then(Value::as_array) {
            for part in content {
                if matches!(
                    part.get("type").and_then(Value::as_str),
                    Some("input_audio" | "input_video" | "audio" | "video")
                ) {
                    return Err(AdapterError::parameter_unsupported_for("input.media"));
                }
            }
        }
    }
    Ok(())
}

/// Local provenance for socket planning. Never infer a generated declaration
/// from the shape of an `additional_tools` item supplied by the client.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum SiwcToolTurn {
    #[default]
    Other,
    Ordinary {
        prepended: bool,
    },
    TextCompaction,
}

#[derive(Debug)]
pub(crate) struct SiwcPreparation {
    pub(crate) limit_omitted: bool,
    pub(crate) tool_turn: SiwcToolTurn,
}

fn codex_text_compaction(body: &Value) -> bool {
    use crate::protocol::client_metadata::{TURN_METADATA_HEADER, parse_metadata_object};

    // A socket's handshake may describe a different request. Only the current
    // frame can identify Codex's text summary, which expects a normal message.
    body["tools"].as_array().is_some_and(Vec::is_empty)
        && body["parallel_tool_calls"] == false
        && body["input"]
            .as_array()
            .and_then(|items| items.last())
            .is_some_and(|item| item["type"] == "message" && item["role"] == "user")
        && body["client_metadata"][TURN_METADATA_HEADER]
            .as_str()
            .and_then(parse_metadata_object)
            .is_some_and(|meta| {
                meta.get("request_kind").and_then(Value::as_str) == Some("compaction")
                    && meta
                        .get("compaction")
                        .is_some_and(|details| details["implementation"] == "responses")
            })
}

pub(crate) fn prepare_siwc_request(body: &mut Value) -> Result<SiwcPreparation, AdapterError> {
    validate_request(body, true)?;
    if body
        .get("previous_response_id")
        .is_some_and(|value| !value.is_null())
    {
        return Err(AdapterError::parameter_unsupported_for(
            "previous_response_id",
        ));
    }
    let prewarm = body.get("generate") == Some(&Value::Bool(false));
    let object = body.as_object_mut().expect("validated SIWC body");
    let limit_omitted = object
        .remove("max_output_tokens")
        .is_some_and(|limit| !limit.is_null());
    let input = object.entry("input").or_insert_with(|| json!([]));
    if let Some(text) = input.as_str() {
        *input = json!([{"role":"user","content":text}]);
    }
    let items = input.as_array().expect("validated SIWC input");
    let has_tool_history = items
        .iter()
        .any(|item| item.get("type").and_then(Value::as_str) == Some("additional_tools"));
    let historical_tools: BTreeMap<_, _> = items
        .iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("additional_tools"))
        .filter_map(|item| item.get("tools").and_then(Value::as_array))
        .flatten()
        .filter(|tool| {
            matches!(
                tool.get("type").and_then(Value::as_str),
                Some("function" | "custom")
            )
        })
        .filter_map(|tool| {
            tool.get("name")
                .and_then(Value::as_str)
                .map(|name| (name.to_string(), tool.to_string()))
        })
        .collect();
    // Preserve declared history; current definitions override it only at the tail.
    let mut bare = Vec::new();
    if let Some(tools) = object.get_mut("tools").and_then(Value::as_array_mut) {
        tools.retain(|tool| {
            if matches!(
                tool.get("type").and_then(Value::as_str),
                Some("function" | "custom")
            ) {
                if tool
                    .get("name")
                    .and_then(Value::as_str)
                    .and_then(|name| historical_tools.get(name))
                    .is_none_or(|previous| previous != &tool.to_string())
                {
                    bare.push(tool.clone());
                }
                false
            } else {
                true
            }
        });
    }
    let mut prepended = false;
    if !bare.is_empty() {
        let input = object
            .get_mut("input")
            .and_then(Value::as_array_mut)
            .expect("validated input");
        let (prefix, appended): (Vec<_>, Vec<_>) = bare.into_iter().partition(|tool| {
            !has_tool_history
                || tool
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| {
                        !historical_tools.contains_key(name)
                            && input.iter().any(|item| {
                                matches!(
                                    item.get("type").and_then(Value::as_str),
                                    Some("function_call" | "custom_tool_call")
                                ) && item.get("name").and_then(Value::as_str) == Some(name)
                                    && item.get("namespace").is_none_or(Value::is_null)
                            })
                    })
        });
        // A legacy call without loading history still needs its definition first.
        if !prefix.is_empty() {
            prepended = true;
            input.insert(
                0,
                json!({"type":"additional_tools","role":"developer","tools":prefix}),
            );
        }
        if !appended.is_empty() {
            input.push(json!({"type":"additional_tools","role":"developer","tools":appended}));
        }
    }
    object.remove("previous_response_id");
    object.remove("generate");
    if prewarm {
        object
            .entry("prompt_cache_options")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .expect("validated cache options")
            .insert("prewarm".into(), Value::Bool(true));
    }
    object.insert("store".into(), Value::Bool(false));
    object.insert("stream".into(), Value::Bool(true));
    let tool_turn = if has_tool_history || prewarm {
        SiwcToolTurn::Other
    } else if prepended
        || body["tools"]
            .as_array()
            .is_some_and(|tools| !tools.is_empty())
    {
        SiwcToolTurn::Ordinary { prepended }
    } else if codex_text_compaction(body) {
        SiwcToolTurn::TextCompaction
    } else {
        SiwcToolTurn::Other
    };
    Ok(SiwcPreparation {
        limit_omitted,
        tool_turn,
    })
}

pub(crate) fn validate_siwc_tools(tools: &Value) -> Result<(), AdapterError> {
    validate_tools(tools, false)
}

fn validate_tools(tools: &Value, mut allow_clock: bool) -> Result<(), AdapterError> {
    for tool in tools
        .as_array()
        .ok_or_else(|| AdapterError::parameter_unsupported_for("tools"))?
    {
        match tool.get("type").and_then(Value::as_str) {
            Some("clock") if allow_clock && tool.as_object().is_some_and(|t| t.len() == 1) => {
                allow_clock = false;
            }
            Some("function" | "custom" | "web_search" | "web_search_preview") => {}
            Some("namespace") => {
                for child in tool
                    .get("tools")
                    .and_then(Value::as_array)
                    .ok_or_else(|| AdapterError::parameter_unsupported_for("tools.namespace"))?
                {
                    if !matches!(
                        child.get("type").and_then(Value::as_str),
                        Some("function" | "custom")
                    ) {
                        return Err(AdapterError::parameter_unsupported_for("tools.namespace"));
                    }
                }
            }
            _ => return Err(AdapterError::parameter_unsupported_for("tools")),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
