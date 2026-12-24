use super::{
    canonical, each, http_features::Extensions, nonempty_text, only, socket, stop_sequences,
};
use crate::{
    ProtocolFeature, is_ascii_token, is_hosted_bare_model_id, is_hosted_model_id,
    protocol::interactions as native,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

fn flag(value: &Value, name: &str) -> Option<bool> {
    value
        .get(name)
        .filter(|v| !v.is_null())
        .map_or(Some(false), Value::as_bool)
}

fn cap(value: &Value) -> Option<u32> {
    let limit = u32::try_from(value.as_u64()?).ok()?;
    (1..=1_000_000).contains(&limit).then_some(limit)
}

pub(super) struct TextMode {
    pub model: String,
    pub cap: u32,
    pub stream: bool,
    pub convertible: bool,
    pub tool_history: bool,
}

pub(super) fn chat(value: &Value, extensions: &mut Extensions) -> Option<TextMode> {
    only(
        value,
        &[
            "model",
            "messages",
            "max_completion_tokens",
            "max_tokens",
            "stream",
            "stream_options",
            "store",
            "n",
            "temperature",
            "top_p",
            "stop",
            "reasoning_effort",
            "tools",
            "tool_choice",
        ],
    )?;
    let model = value["model"].as_str()?;
    if !is_hosted_model_id(model)
        || flag(value, "store")?
        || value.get("n").is_some_and(|n| n.as_u64() != Some(1))
    {
        return None;
    }
    let stream = flag(value, "stream")?;
    if let Some(options) = value
        .get("stream_options")
        .filter(|options| !options.is_null())
    {
        if !stream {
            return None;
        }
        only(options, &["include_usage", "include_obfuscation"])?;
        flag(options, "include_usage")?;
        flag(options, "include_obfuscation")?;
    }
    let limit = match (value.get("max_completion_tokens"), value.get("max_tokens")) {
        (Some(limit), None) | (None, Some(limit)) => cap(limit)?,
        _ => return None,
    };
    let mut convertible = value.get("reasoning_effort").is_none()
        && value
            .pointer("/stream_options/include_obfuscation")
            .is_none();
    if let Some(tools) = value.get("tools") {
        socket::validate_functions(Some(tools), value.get("tool_choice"), true)?;
        let tools = tools.as_array()?;
        if tools.is_empty() || tools.iter().any(|tool| tool["function"]["strict"] == true) {
            return None;
        }
        extensions.required.insert(ProtocolFeature::FunctionTools);
        if value
            .get("tool_choice")
            .is_some_and(|choice| choice != "auto")
        {
            extensions.required.insert(ProtocolFeature::ToolChoice);
        }
    } else if value.get("tool_choice").is_some() {
        return None;
    }
    let mut seen = HashSet::new();
    let mut pending = HashSet::new();
    each(&value["messages"], |item| {
        if item["role"] == "tool" {
            only(item, &["role", "content", "tool_call_id"])?;
            pending
                .remove(item["tool_call_id"].as_str()?)
                .then_some(())?;
            return nonempty_text(&item["content"]);
        }
        if !pending.is_empty() {
            return None;
        }
        if let Some(calls) = item.get("tool_calls") {
            only(item, &["role", "content", "tool_calls"])?;
            if item["role"] != "assistant"
                || (!item["content"].is_null() && !item["content"].is_string())
            {
                return None;
            }
            extensions.required.insert(ProtocolFeature::FunctionTools);
            return each(calls, |call| {
                only(call, &["id", "type", "function"])?;
                let id = call["id"].as_str()?;
                let f = &call["function"];
                only(f, &["name", "arguments"])?;
                (call["type"] == "function"
                    && is_ascii_token(id, 256)
                    && is_ascii_token(f["name"].as_str()?, 64)
                    && crate::strict_json::parse(f["arguments"].as_str()?)
                        .ok()?
                        .is_object()
                    && seen.insert(id)
                    && pending.insert(id))
                .then_some(())
            });
        }
        only(item, &["role", "content", "name"])?;
        if !matches!(
            item["role"].as_str()?,
            "user" | "assistant" | "system" | "developer"
        ) {
            return None;
        }
        if let Some(name) = item.get("name") {
            convertible = false;
            nonempty_text(name)?;
        }
        let content = &item["content"];
        if content.is_string() {
            return nonempty_text(content);
        }
        each(content, |part| {
            only(part, &["type", "text"])?;
            (part["type"] == "text").then_some(())?;
            nonempty_text(&part["text"])
        })
    })?;
    if let Some(stop) = value.get("stop").filter(|stop| !stop.is_null()) {
        if stop.is_string() {
            nonempty_text(stop)?;
        } else {
            stop_sequences(Some(stop), 4)?;
        }
    }
    if !pending.is_empty() || (!extensions.required.is_empty() && !convertible) {
        return None;
    }
    Some(TextMode {
        model: model.to_owned(),
        cap: limit,
        stream,
        convertible,
        tool_history: !seen.is_empty(),
    })
}

pub(super) fn chat_body(value: Value) -> Option<Vec<u8>> {
    // Keep declaration and parameter order on both sides of the admission fence.
    if value.get("tools").is_some() {
        serde_json::to_vec(&value).ok()
    } else {
        canonical(value)
    }
}

pub(super) fn metered_chat(mut value: Value) -> Option<Vec<u8>> {
    value["stream_options"]["include_usage"] = json!(true);
    chat_body(value)
}

fn interaction_text(content: &Value) -> Option<()> {
    only(content, &["type", "text"])?;
    (content["type"] == "text").then_some(())?;
    nonempty_text(&content["text"])
}

fn interaction_tools(value: &Value, extensions: &mut Extensions) -> Option<()> {
    let choice = value["generation_config"].get("tool_choice");
    let Some(tools) = value.get("tools") else {
        return choice.is_none().then_some(());
    };
    socket::validate_functions(Some(tools), None, false)?;
    let tools = tools.as_array()?;
    if tools.is_empty() || tools.iter().any(|f| f.get("strict").is_some()) {
        return None;
    }
    extensions.required.insert(ProtocolFeature::FunctionTools);
    let Some(choice) = choice.filter(|v| *v != "auto") else {
        return Some(());
    };
    if !matches!(choice.as_str(), Some("any" | "none")) {
        only(choice, &["allowed_tools"])?;
        let allowed = &choice["allowed_tools"];
        only(allowed, &["mode", "tools"])?;
        let [name] = allowed["tools"].as_array()?.as_slice() else {
            return None;
        };
        (allowed["mode"] == "any" && tools.iter().any(|f| f["name"] == *name)).then_some(())?;
    }
    extensions.required.insert(ProtocolFeature::ToolChoice);
    Some(())
}

fn interaction_history(input: &Value) -> Option<bool> {
    let mut seen = HashSet::new();
    let mut pending = HashMap::new();
    each(input, |item| match item["type"].as_str()? {
        "text" if pending.is_empty() => interaction_text(item),
        "user_input" | "model_output" if pending.is_empty() => {
            only(item, &["type", "content"])?;
            each(&item["content"], interaction_text)
        }
        "function_call" => {
            only(item, &["type", "id", "name", "arguments"])?;
            let id = item["id"].as_str().filter(|s| is_ascii_token(s, 256))?;
            let name = item["name"].as_str().filter(|s| is_ascii_token(s, 64))?;
            item["arguments"].as_object()?;
            seen.insert(id).then_some(())?;
            pending.insert(id, name);
            Some(())
        }
        "function_result" => {
            only(item, &["type", "call_id", "name", "result"])?;
            let name = pending.remove(item["call_id"].as_str()?)?;
            if item.get("name").is_some_and(|n| n != name) {
                return None;
            }
            (item["result"].is_object() || nonempty_text(&item["result"]).is_some()).then_some(())
        }
        _ => None,
    })?;
    pending.is_empty().then_some(!seen.is_empty())
}

fn interaction_results(input: &Value) -> Option<()> {
    let mut ids = HashSet::new();
    each(input, |item| {
        only(item, &["type", "call_id", "name", "result"])?;
        let id = item["call_id"].as_str()?;
        (item["type"] == "function_result"
            && is_ascii_token(id, 256)
            && ids.insert(id)
            && ids.len() <= 64
            && is_ascii_token(item["name"].as_str()?, 64)
            && (item["result"].is_object() || nonempty_text(&item["result"]).is_some()))
        .then_some(())
    })
}

pub(super) fn interactions(value: &mut Value, extensions: &mut Extensions) -> Option<TextMode> {
    native::validate_request(value).ok()?;
    only(
        value,
        &[
            "model",
            "input",
            "tools",
            "generation_config",
            "system_instruction",
            "stream",
            "store",
            "background",
            "previous_interaction_id",
            "continuation_token",
        ],
    )?;
    // Stored hops are never portable. A checkpoint identifies a particular
    // incomplete hop, not a permission to append arbitrary tool results.
    let store = flag(value, "store")?;
    let previous = native::previous_id(value).ok()?.is_some();
    let checkpoint = !value["continuation_token"].is_null();
    if flag(value, "background")? || previous && !store || checkpoint && !previous {
        return None;
    }
    let model = value["model"].as_str()?;
    is_hosted_bare_model_id(model).then_some(())?;
    if let Some(instruction) = value.get("system_instruction") {
        nonempty_text(instruction)?;
    }
    interaction_tools(value, extensions)?;
    let input = &value["input"];
    let tool_history = if checkpoint {
        if !input.is_null()
            || value.get("tools").is_some()
            || value.get("system_instruction").is_some()
        {
            return None;
        }
        false
    } else if previous && input.is_array() {
        interaction_results(input)?;
        extensions.required.insert(ProtocolFeature::FunctionTools);
        false
    } else if input.is_string() {
        nonempty_text(input)?;
        false
    } else if input.is_object() {
        interaction_text(input)?;
        false
    } else {
        interaction_history(input)?
    };
    if tool_history {
        if store {
            return None;
        }
        extensions.required.insert(ProtocolFeature::FunctionTools);
    }
    let config = &value["generation_config"];
    only(
        config,
        &[
            "max_output_tokens",
            "temperature",
            "top_p",
            "tool_choice",
            "thinking_level",
            "thinking_summaries",
        ],
    )?;
    let limit = cap(&config["max_output_tokens"])?;
    let convertible =
        config.get("thinking_level").is_none() && config.get("thinking_summaries").is_none();
    if !convertible && !extensions.required.is_empty() {
        return None;
    }
    let stream = flag(value, "stream")?;
    let model = model.to_owned();
    let fields = value.as_object_mut()?;
    if !previous {
        fields.shift_remove("previous_interaction_id");
    }
    if !checkpoint {
        fields.shift_remove("continuation_token");
    }
    fields.insert("store".into(), json!(store));
    Some(TextMode {
        model,
        cap: limit,
        stream,
        convertible: convertible && !store,
        tool_history,
    })
}
