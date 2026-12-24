use super::{
    Responses, ResponsesCache, ResponsesInput, each, only, responses_message, responses_text_part,
    socket,
};
use crate::ProtocolFeature::{self, FunctionTools, Images, Reasoning, ToolChoice};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

#[derive(Default)]
pub(super) struct Extensions {
    pub required: BTreeSet<ProtocolFeature>,
    pub reserve_padding: usize,
    images: u8,
}

// Compressed bytes alone are a poor upper bound for a small, uniform screenshot.
// Pad the reservation only, never the supplier body or the settled token count.
const IMAGE_RESERVE_BYTES: usize = 64 * 1024;

fn image(part: &Value) -> Option<(&str, &str)> {
    only(part, &["type", "image_url", "detail"])?;
    if part
        .get("detail")
        .is_some_and(|v| !matches!(v.as_str(), Some("auto" | "low" | "high" | "original")))
    {
        return None;
    }
    let (mime, data) = part["image_url"]
        .as_str()?
        .strip_prefix("data:image/")?
        .split_once(";base64,")?;
    Some((mime, data))
}

impl Extensions {
    pub(super) fn inline_image(&mut self, mime: &str, data: &str) -> Option<()> {
        if self.images >= 4 || !matches!(mime, "png" | "jpeg" | "webp") {
            return None;
        }
        let bytes = STANDARD.decode(data).ok()?;
        let (format, size) = crate::gateway::images::image_header(&bytes);
        let size = size?;
        if format != Some(mime) || size.width > 4096 || size.height > 4096 {
            return None;
        }
        self.images += 1;
        self.required.insert(Images);
        self.reserve_padding += IMAGE_RESERVE_BYTES.saturating_sub(data.len());
        Some(())
    }
}

pub(super) fn validate(v: &mut Responses, cache: &mut ResponsesCache) -> Option<Extensions> {
    let mut extensions = Extensions::default();
    // An empty tool list does not turn a text request into an agent turn.
    if v.tools
        .as_ref()
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
    {
        v.tools = None;
    }
    if v.tool_choice
        .as_ref()
        .is_some_and(|choice| choice == "auto")
    {
        v.tool_choice = None;
    }
    if v.tools.is_some() || v.tool_choice.is_some() || v.parallel_tool_calls.is_some() {
        socket::validate_tools(v.tools.as_ref(), v.tool_choice.as_ref())?;
        extensions.required.insert(FunctionTools);
        if v.tool_choice.is_some() {
            extensions.required.insert(ToolChoice);
        }
    }
    match v.include.as_deref() {
        None => (),
        Some([]) => v.include = None,
        Some([item]) if item == "reasoning.encrypted_content" => {
            extensions.required.insert(Reasoning);
        }
        _ => return None,
    }
    if let Some(reasoning) = &v.reasoning {
        only(reasoning, &["effort"])?;
        let effort = reasoning["effort"].as_str()?;
        if !crate::is_ascii_token(effort, 32) {
            return None;
        }
        extensions.required.insert(Reasoning);
    }
    let ResponsesInput::History(items) = &mut v.input else {
        return Some(extensions);
    };
    if items.is_empty() {
        return None;
    }
    let mut calls = HashMap::new();
    for item in items {
        match item["type"].as_str() {
            Some("reasoning") => {
                socket::input_item(item, cache)?;
                extensions.required.insert(Reasoning);
            }
            Some("function_call" | "function_call_output") => {
                socket::input_item(item, cache)?;
                extensions.required.insert(FunctionTools);
                let id = item["call_id"].as_str()?.to_owned();
                if item["type"] == "function_call" {
                    let name = item["name"].as_str()?.to_owned();
                    if calls.insert(id, Some(name)).is_some() {
                        return None;
                    }
                } else {
                    let name = calls.get_mut(&id)?.take()?;
                    if item.get("name").is_some_and(|v| !v.is_null() && v != &name) {
                        return None;
                    }
                }
            }
            _ if item["role"] == "user" && item["content"].is_array() => {
                only(item, &["type", "role", "content"])?;
                if item.get("type").is_some_and(|kind| kind != "message") {
                    return None;
                }
                each(&item["content"], |part| {
                    if part["type"] != "input_image" {
                        return responses_text_part(part, cache);
                    }
                    let (mime, data) = image(part)?;
                    extensions.inline_image(mime, data)
                })?;
            }
            _ => responses_message(item, cache)?,
        }
        item.sort_all_objects();
    }
    calls.values().all(Option::is_none).then_some(extensions)
}
