//! Shared admission for native generation and token counts. Client tools
//! carry data only; they never authorize supplier-side execution or fetches.
use super::{ClaudeCache, each, http_features::Extensions, nonempty_text, only};
use crate::{ProtocolFeature, is_ascii_token, protocol::validate_message_controls};
use serde_json::Value;
use std::collections::HashSet;

pub(super) fn fields(body: &Value, extra: &[&str]) -> Option<()> {
    const INPUT: &[&str] = &[
        "model",
        "messages",
        "system",
        "cache_control",
        "tools",
        "tool_choice",
        "thinking",
        "output_config",
    ];
    body.as_object()?
        .keys()
        .all(|key| INPUT.contains(&key.as_str()) || extra.contains(&key.as_str()))
        .then_some(())
}

fn text(block: &Value) -> Option<()> {
    only(block, &["type", "text", "cache_control", "citations"])?;
    if block["type"] != "text"
        || block
            .get("citations")
            .is_some_and(|v| !v.is_null() && !v.as_array().is_some_and(Vec::is_empty))
    {
        return None;
    }
    nonempty_text(&block["text"])
}

fn tool_name(value: &Value) -> Option<&str> {
    value["name"]
        .as_str()
        .filter(|name| is_ascii_token(name, 64))
}

fn tools(v: &Value, cache: &mut ClaudeCache, extensions: &mut Extensions) -> Option<()> {
    let Some(tools) = v.get("tools") else {
        return Some(());
    };
    let mut names = HashSet::new();
    for tool in tools.as_array()? {
        only(
            tool,
            &[
                "type",
                "name",
                "description",
                "input_schema",
                "strict",
                "cache_control",
            ],
        )?;
        if tool.get("type").is_some_and(|t| t != "custom")
            || !names.insert(tool_name(tool)?)
            || tool["input_schema"]["type"] != "object"
            || tool.get("description").is_some_and(|s| !s.is_string())
            || tool.get("strict").is_some_and(|s| !s.is_boolean())
        {
            return None;
        }
        if tool["strict"] == true {
            extensions
                .required
                .insert(ProtocolFeature::StructuredOutput);
        }
        // Anthropic's cache prefix order is tools, system, then messages.
        cache.block(tool.get("cache_control"))?;
    }
    (!names.is_empty()).then_some(())?;
    extensions.required.insert(ProtocolFeature::FunctionTools);
    Some(())
}

fn image(block: &Value, extensions: &mut Extensions) -> Option<()> {
    only(block, &["type", "source", "cache_control"])?;
    let source = &block["source"];
    only(source, &["type", "media_type", "data"])?;
    if source["type"] != "base64" {
        return None;
    }
    let mime = source["media_type"].as_str()?.strip_prefix("image/")?;
    extensions.inline_image(mime, source["data"].as_str()?)
}

fn result(block: &Value, extensions: &mut Extensions) -> Option<()> {
    only(
        block,
        &[
            "type",
            "tool_use_id",
            "content",
            "is_error",
            "cache_control",
        ],
    )?;
    if block.get("is_error").is_some_and(|v| !v.is_boolean()) {
        return None;
    }
    if let Some(content) = block.get("content").filter(|v| !v.is_string()) {
        for part in content.as_array()? {
            if part["type"] == "image" {
                image(part, extensions)?;
            } else {
                text(part)?;
            }
            // Only the outer result can establish a cache boundary.
            if !part["cache_control"].is_null() {
                return None;
            }
        }
    }
    Some(())
}

pub(super) fn history(v: &Value, cache: &mut ClaudeCache) -> Option<Extensions> {
    use ProtocolFeature::{FunctionTools, Reasoning, StructuredOutput, ToolChoice};

    let continuing = v["thread"]["type"] == "continue";
    if continuing && (v.get("system").is_some() || v.get("tools").is_some()) {
        return None;
    }
    let mut extensions = Extensions::default();
    tools(v, cache, &mut extensions)?;
    if let Some(choice) = v.get("tool_choice") {
        if !extensions.required.contains(&FunctionTools) && !continuing {
            return None;
        }
        // The shared translator tolerates null placeholders it can drop.
        // A native request is forwarded, so enforce the closed wire shape.
        if choice.as_object()?.values().any(Value::is_null) {
            return None;
        }
        extensions.required.extend([FunctionTools, ToolChoice]);
        // Replaying already issued calls is not a request for new parallel
        // calls. Only the explicit opt-in requires this separate evidence.
        if choice["disable_parallel_tool_use"] == false {
            extensions
                .required
                .insert(ProtocolFeature::ParallelToolCalls);
        }
    }
    if let Some(output) = v.get("output_config") {
        only(output, &["effort", "format"])?;
        if output.as_object()?.is_empty() {
            return None;
        }
        if let Some(effort) = output.get("effort") {
            if !matches!(
                effort.as_str()?,
                "none" | "low" | "medium" | "high" | "xhigh" | "max"
            ) {
                return None;
            }
            extensions.required.insert(Reasoning);
        }
        if let Some(format) = output.get("format") {
            only(format, &["type", "schema"])?;
            if format["type"] != "json_schema" || format["schema"]["type"] != "object" {
                return None;
            }
            extensions.required.insert(StructuredOutput);
        }
    }
    if let Some(thinking) = v.get("thinking") {
        if thinking.as_object()?.values().any(Value::is_null) {
            return None;
        }
        extensions.required.insert(Reasoning);
    }
    if !extensions.required.is_empty() {
        validate_message_controls(v).ok()?;
    }
    if let Some(system) = v.get("system") {
        if system.is_string() {
            cache.block(None)?;
            nonempty_text(system)?;
        } else {
            each(system, |block| {
                text(block)?;
                cache.block(block.get("cache_control"))
            })?;
        }
    }

    let messages = v["messages"].as_array()?;
    let mut seen = HashSet::new();
    let mut pending = HashSet::new();
    for (index, message) in messages.iter().enumerate() {
        only(message, &["role", "content"])?;
        let assistant = match message["role"].as_str()? {
            "user" => false,
            "assistant" if pending.is_empty() => true,
            _ => return None,
        };
        let content = &message["content"];
        if content.is_string() {
            pending.is_empty().then_some(())?;
            cache.block(None)?;
            nonempty_text(content)?;
            continue;
        }
        let mut results_first = true;
        each(content, |block| {
            match block["type"].as_str()? {
                "text" if assistant || pending.is_empty() => {
                    results_first = false;
                    text(block)?;
                }
                "image" if !assistant && pending.is_empty() => {
                    results_first = false;
                    image(block, &mut extensions)?;
                }
                "thinking" if assistant => {
                    only(block, &["type", "thinking", "signature"])?;
                    block["thinking"].as_str()?;
                    nonempty_text(&block["signature"])?;
                    extensions.required.insert(Reasoning);
                    return Some(());
                }
                "redacted_thinking" if assistant => {
                    only(block, &["type", "data"])?;
                    nonempty_text(&block["data"])?;
                    extensions.required.insert(Reasoning);
                    return Some(());
                }
                "tool_use" if assistant => {
                    only(block, &["type", "id", "name", "input", "cache_control"])?;
                    let id = block["id"].as_str()?;
                    (is_ascii_token(id, 256) && seen.insert(id)).then_some(())?;
                    tool_name(block)?;
                    block["input"].as_object()?;
                    pending.insert(id);
                    extensions.required.insert(FunctionTools);
                }
                "tool_result" if !assistant && results_first => {
                    result(block, &mut extensions)?;
                    let id = block["tool_use_id"].as_str()?;
                    // Only an authenticated continuation can reference calls
                    // omitted from this turn; the bound supplier owns them.
                    if continuing && index == 0 {
                        (is_ascii_token(id, 256) && seen.insert(id)).then_some(())?;
                    } else {
                        pending.remove(id).then_some(())?;
                    }
                    extensions.required.insert(FunctionTools);
                }
                _ => return None,
            }
            cache.block(block.get("cache_control"))
        })?;
        if !assistant && !pending.is_empty() {
            return None;
        }
    }
    (!messages.is_empty() && pending.is_empty()).then_some(extensions)
}
