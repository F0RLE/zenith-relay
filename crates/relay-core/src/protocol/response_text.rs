//! Detects nonblank answer text in native replies and Gemini chunks.

use serde_json::Value;

pub(crate) fn nonblank_text(value: &Value) -> bool {
    value.as_str().is_some_and(|text| !text.trim().is_empty())
}

pub(crate) fn any_typed_text(blocks: &Value, kind: &str) -> bool {
    blocks.as_array().is_some_and(|blocks| {
        blocks
            .iter()
            .any(|block| block["type"] == kind && nonblank_text(&block["text"]))
    })
}

pub(crate) fn responses_has_text(response: &Value, required_role: Option<&str>) -> bool {
    response["output"].as_array().is_some_and(|items| {
        items.iter().any(|item| {
            item["type"] == "message"
                && required_role.is_none_or(|role| item["role"] == role)
                && any_typed_text(&item["content"], "output_text")
        })
    })
}

pub(crate) fn messages_has_text(response: &Value) -> bool {
    any_typed_text(&response["content"], "text")
}

pub(crate) fn chat_has_text(response: &Value) -> bool {
    response
        .pointer("/choices/0/message/content")
        .is_some_and(nonblank_text)
}

pub(crate) fn interaction_step_has_text(step: &Value) -> bool {
    match step["type"].as_str() {
        Some("text") => nonblank_text(&step["text"]),
        Some("model_output") => any_typed_text(&step["content"], "text"),
        _ => false,
    }
}

pub(crate) fn interactions_has_text(response: &Value) -> bool {
    use super::interactions::{output, resource};
    output(resource(response))
        .and_then(Value::as_array)
        .is_some_and(|steps| steps.iter().any(interaction_step_has_text))
}

pub(crate) fn gemini_has_text(response: &Value) -> bool {
    response
        .pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)
        .is_some_and(|parts| {
            parts
                .iter()
                .any(|part| part["thought"] != true && nonblank_text(&part["text"]))
        })
}
