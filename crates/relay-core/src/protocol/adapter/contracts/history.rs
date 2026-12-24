//! Portable Responses history and restoration of provider-owned assistant turns.

use super::{
    AdapterContinuationState, AdapterError, AdapterResult, ResponsesInput, previous_response_id,
    request_tool_catalog,
};
use crate::WireApi;
use serde_json::Value;
use std::borrow::Cow;

pub(super) fn prepare_request<'a>(
    request: &'a Value,
    previous: Option<&AdapterContinuationState>,
    model: &str,
) -> AdapterResult<Cow<'a, Value>> {
    if previous_response_id(request).is_some() {
        return Ok(Cow::Borrowed(request));
    }
    if let Some(previous) = previous {
        let mismatch =
            || AdapterError::mismatch(crate::usage::ContinuationMismatch::AdapterHistory);
        let key = super::super::translation::continuation_key(WireApi::Responses, request, model)?
            .ok_or_else(mismatch)?;
        if previous.history_key.as_deref() != Some(&key) {
            return Err(mismatch());
        }
        let input = request
            .get("input")
            .and_then(Value::as_array)
            .ok_or_else(AdapterError::invalid_request)?;
        let end = input
            .iter()
            .rposition(is_assistant_item)
            .ok_or_else(mismatch)?;
        let suffix = &input[end + 1..];
        // A reasoning item may belong to the saved assistant turn, but cannot
        // advance its boundary across a tool result or a new user message.
        let consumed = suffix
            .iter()
            .take_while(|item| is_reasoning(item) || item["type"] == "additional_tools")
            .enumerate()
            .filter_map(|(index, item)| is_reasoning(item).then_some(index + 1))
            .last()
            .unwrap_or(0);
        let suffix = &suffix[consumed..];
        if suffix.iter().any(is_reasoning) {
            return Err(AdapterError::misplaced_continuation_reasoning());
        }
        // Loaded tools can live in historical control items. Collect the
        // current catalog before removing its already-materialized prefix.
        let mut tools =
            request_tool_catalog(request.get("tools"), ResponsesInput::from_items(input))?;
        let mut resumed = request
            .as_object()
            .ok_or_else(AdapterError::invalid_request)?
            .iter()
            .map(|(name, value)| {
                let value = match name.as_str() {
                    "input" => Value::Array(suffix.to_vec()),
                    "tools" => tools.take().map_or_else(|| value.clone(), Value::Array),
                    _ => value.clone(),
                };
                (name.clone(), value)
            })
            .collect::<serde_json::Map<_, _>>();
        resumed.insert("previous_response_id".into(), key.into());
        if let Some(tools) = tools {
            resumed.insert("tools".into(), Value::Array(tools));
        }
        return Ok(Cow::Owned(Value::Object(resumed)));
    }

    // A new ordinary user message closes the preceding assistant/tool turn.
    // Its visible history is portable; another provider cannot consume its
    // ciphertext. Keep public summaries and all call/result links. Ciphertext
    // inside the current tool loop is still rejected by bridge validation.
    let Some(input) = request.get("input").and_then(Value::as_array) else {
        return Ok(Cow::Borrowed(request));
    };
    let Some(boundary) = input.iter().rposition(|item| {
        item.get("role").and_then(Value::as_str) == Some("user")
            && matches!(
                item.get("type").and_then(Value::as_str),
                None | Some("message")
            )
    }) else {
        return Ok(Cow::Borrowed(request));
    };
    if !input[..boundary].iter().any(has_ciphertext) {
        return Ok(Cow::Borrowed(request));
    }
    let mut portable = request.clone();
    let history = portable["input"].as_array_mut().expect("input array");
    for item in &mut history[..boundary] {
        if has_ciphertext(item) {
            item.as_object_mut()
                .expect("reasoning item")
                .remove("encrypted_content");
        }
    }
    super::super::translation::validate_responses_history(&history[..boundary])?;
    Ok(Cow::Owned(portable))
}

fn is_assistant_item(item: &Value) -> bool {
    match item
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("message")
    {
        "message" => item["role"] == "assistant",
        "tool_search_call" => item["execution"] == "client",
        "function_call" | "custom_tool_call" | "web_search_call" => true,
        _ => false,
    }
}

fn is_reasoning(item: &Value) -> bool {
    item["type"] == "reasoning"
}

fn has_ciphertext(item: &Value) -> bool {
    is_reasoning(item)
        && item
            .get("encrypted_content")
            .is_some_and(|value| !value.is_null())
}

impl AdapterContinuationState {
    pub(crate) fn history_key(&self) -> Option<&str> {
        self.history_key.as_deref()
    }
}
