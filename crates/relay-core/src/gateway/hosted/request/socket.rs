use super::{
    HostedTextRequest, ResponsesCache, each, nonempty_text, only, responses_message,
    responses_text_part, scope_key,
};
use crate::{WireApi, is_ascii_token, is_hosted_model_id};
use ring::hmac;
use serde_json::{Value, json};
use std::collections::HashSet;

pub(super) fn body(
    mut v: Value,
    key: Option<&hmac::Key>,
    generate: Option<bool>,
    parent: Option<&str>,
) -> Option<HostedTextRequest> {
    only(
        &v,
        &[
            "model",
            "input",
            "instructions",
            "store",
            "stream",
            "max_output_tokens",
            "tools",
            "tool_choice",
            "parallel_tool_calls",
            "reasoning",
            "include",
            "prompt_cache_key",
            "prompt_cache_options",
        ],
    )?;
    let model = v["model"].as_str()?.to_owned();
    if !is_hosted_model_id(&model)
        || v.get("store").is_some_and(|x| x != false)
        || v.get("stream").is_some_and(|x| x != true)
        || v.get("instructions")
            .is_some_and(|x| !x.is_null() && !x.is_string())
        || v.get("parallel_tool_calls")
            .is_some_and(|x| !x.is_boolean())
    {
        return None;
    }
    let fields = v.as_object_mut()?;
    for field in ["prompt_cache_options", "prompt_cache_key"] {
        if fields.get(field).is_some_and(Value::is_null) {
            fields.shift_remove(field);
        }
    }
    let mut cache = ResponsesCache::new(v.get("prompt_cache_options"))?;
    if cache.prewarm && generate == Some(true) {
        return None;
    }
    let generate = generate.unwrap_or(!cache.prewarm);
    let output = match v.get("max_output_tokens") {
        Some(n) if generate => u32::try_from(n.as_u64()?)
            .ok()
            .filter(|n| (1..=1_000_000).contains(n))?,
        None if !generate => 0,
        _ => return None,
    };
    if let Some(input) = v.get("input") {
        match input {
            Value::Array(items) if items.is_empty() && (!generate || parent.is_some()) => (),
            Value::Array(_) => each(input, |item| input_item(item, &mut cache))?,
            _ => nonempty_text(input)?,
        }
    } else if generate && parent.is_none() {
        return None;
    }
    if cache.prewarm
        && (!v
            .get("input")
            .is_some_and(|input| !input.as_array().is_some_and(Vec::is_empty))
            || !(1..=3).contains(&cache.policy()))
    {
        return None;
    }
    validate_tools(v.get("tools"), v.get("tool_choice"))?;
    if let Some(reasoning) = v.get("reasoning") {
        only(reasoning, &["effort", "summary", "context"])?;
        if reasoning
            .as_object()?
            .values()
            .any(|x| !x.is_string() && !x.is_null())
        {
            return None;
        }
    }
    if let Some(include) = v.get("include") {
        match include.as_array()?.as_slice() {
            [] => (),
            [value] if value == "reasoning.encrypted_content" => (),
            _ => return None,
        }
    }
    if let Some(label) = v.get("prompt_cache_key")
        && let Some(scoped) = scope_key(label.as_str()?, key)?
    {
        v["prompt_cache_key"] = json!(scoped);
    }
    let fields = v.as_object_mut()?;
    fields.shift_remove("stream");
    fields.insert("store".into(), Value::Bool(false));
    fields.insert("type".into(), json!("response.create"));
    if !generate {
        fields.insert("generate".into(), Value::Bool(false));
    }
    if let Some(parent) = parent {
        fields.insert("previous_response_id".into(), json!(parent));
    }
    // Keep the native order of tool schema properties and the exact opaque state.
    let body = serde_json::to_vec(&v).ok()?;
    Some(HostedTextRequest {
        wire: WireApi::Responses,
        reasoning: crate::gateway::request::latency_reasoning(&v, WireApi::Responses),
        model,
        input_bytes: body.len(),
        http_features: Default::default(),
        http_conversion: false,
        tool_history: false,
        max_output_tokens: if generate { output } else { 0 },
        cache_policy: cache.policy(),
        cache_prewarm: cache.prewarm,
        gemini_can_stop_empty: false,
        cache_routing_key: None,
        dialog: None,
        gemini_cache: None,
        gemini_continuation: None,
        stored_interaction: false,
        message_thread: None,
        claude: Default::default(),
        stream: true,
        body,
    })
}

pub(super) fn features(body: &Value) -> i16 {
    let item = |kind: &str| {
        body["input"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["type"] == kind))
    };
    let prewarm = body["prompt_cache_options"]["prewarm"] == true;
    i16::from(body["previous_response_id"].is_string())
        | (i16::from(
            body["tools"]
                .as_array()
                .is_some_and(|tools| !tools.is_empty())
                || item("function_call")
                || item("function_call_output")
                || body["tool_choice"].is_object(),
        ) << 1)
        | (i16::from(
            body["reasoning"].is_object()
                || body["include"]
                    .as_array()
                    .is_some_and(|include| !include.is_empty())
                || item("reasoning"),
        ) << 2)
        | (i16::from(body["generate"] == false && !prewarm) << 3)
        | (i16::from(prewarm) << 4)
}

pub(super) fn input_item(value: &Value, cache: &mut ResponsesCache) -> Option<()> {
    match value["type"].as_str() {
        Some("function_call_output") => {
            only(
                value,
                &[
                    "type", "call_id", "output", "id", "status", "caller", "name",
                ],
            )?;
            direct_caller(value.get("caller"))?;
            if !is_ascii_token(value["call_id"].as_str()?, 256)
                || value.get("id").is_some_and(|id| {
                    !id.is_null() && !id.as_str().is_some_and(|s| is_ascii_token(s, 256))
                })
                || value.get("name").is_some_and(|name| {
                    !name.is_null() && !name.as_str().is_some_and(|s| is_ascii_token(s, 64))
                })
                || (!value["status"].is_null() && value["status"] != "completed")
            {
                return None;
            }
            let output = &value["output"];
            if output.is_string() {
                return Some(());
            }
            each(output, |part| responses_text_part(part, cache))
        }
        Some("function_call") => {
            only(
                value,
                &[
                    "type",
                    "id",
                    "status",
                    "call_id",
                    "name",
                    "arguments",
                    "caller",
                    "async",
                ],
            )?;
            direct_caller(value.get("caller"))?;
            (is_ascii_token(value["call_id"].as_str()?, 256)
                && is_ascii_token(value["name"].as_str()?, 64)
                && value["arguments"].is_string()
                && value.get("async").is_none_or(|flag| flag == false)
                && value
                    .get("id")
                    .is_none_or(|id| id.as_str().is_some_and(|s| is_ascii_token(s, 256)))
                && value
                    .get("status")
                    .is_none_or(|status| status == "completed"))
            .then_some(())
        }
        Some("reasoning") => {
            only(
                value,
                &[
                    "type",
                    "id",
                    "summary",
                    "encrypted_content",
                    "status",
                    "content",
                ],
            )?;
            if !is_ascii_token(value["id"].as_str()?, 256)
                || value
                    .get("status")
                    .is_some_and(|status| status != "completed" && !status.is_null())
            {
                return None;
            }
            nonempty_text(&value["encrypted_content"])?;
            reasoning_parts(&value["summary"], "summary_text")?;
            if let Some(content) = value.get("content").filter(|x| !x.is_null()) {
                reasoning_parts(content, "reasoning_text")?;
            }
            Some(())
        }
        _ => responses_message(value, cache),
    }
}

fn direct_caller(value: Option<&Value>) -> Option<()> {
    if let Some(value) = value.filter(|value| !value.is_null()) {
        only(value, &["type"])?;
        return (value["type"] == "direct").then_some(());
    }
    Some(())
}

fn reasoning_parts(parts: &Value, kind: &str) -> Option<()> {
    for part in parts.as_array()? {
        only(part, &["type", "text"])?;
        if part["type"] != kind || !part["text"].is_string() {
            return None;
        }
    }
    Some(())
}

pub(super) fn validate_tools(tools: Option<&Value>, choice: Option<&Value>) -> Option<()> {
    validate_functions(tools, choice, false)
}

pub(super) fn validate_functions(
    tools: Option<&Value>,
    choice: Option<&Value>,
    nested: bool,
) -> Option<()> {
    let mut names = HashSet::new();
    if let Some(tools) = tools {
        for tool in tools.as_array()? {
            if tool["type"] != "function" {
                return None;
            }
            let tool = if nested {
                only(tool, &["type", "function"])?;
                let function = &tool["function"];
                only(function, &["name", "description", "parameters", "strict"])?;
                function
            } else {
                only(
                    tool,
                    &["type", "name", "description", "parameters", "strict"],
                )?;
                tool
            };
            let name = tool["name"].as_str()?;
            if !is_ascii_token(name, 64)
                || !names.insert(name)
                || tool
                    .get("description")
                    .is_some_and(|x| !x.is_null() && !x.is_string())
                || tool
                    .get("parameters")
                    .is_some_and(|x| !x.is_null() && !x.is_object())
                || tool
                    .get("strict")
                    .is_some_and(|x| !x.is_null() && !x.is_boolean())
            {
                return None;
            }
        }
    }
    if let Some(choice) = choice {
        match choice.as_str() {
            Some("none" | "auto") => (),
            Some("required") if !names.is_empty() => (),
            _ => {
                let function = if nested {
                    only(choice, &["type", "function"])?;
                    only(&choice["function"], &["name"])?;
                    &choice["function"]
                } else {
                    only(choice, &["type", "name"])?;
                    choice
                };
                if choice["type"] != "function" || !names.contains(function["name"].as_str()?) {
                    return None;
                }
            }
        }
    }
    Some(())
}
