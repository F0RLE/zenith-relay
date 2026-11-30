use super::catalog::client_tool_call_name;
use super::codec::{encode_function_arguments, parse_function_arguments};
use super::{TRANSPORT_TOOL, is_transport_tool};
use crate::gateway::request::responses_item_has_ciphertext as has_item_ciphertext;
use crate::protocol::AdapterError;
use serde_json::{Map, Value};
use std::borrow::Cow;

mod handoff;
mod identifiers;
mod messages;

pub(super) use handoff::is_thread_handoff;
pub(super) use identifiers::{replay_call_id, replay_call_ids};
pub(super) use messages::separate_tool_images;

pub(in crate::gateway::execution::basis_points) use identifiers::fit_responses_id as fit_item_id;
use identifiers::fit_responses_id;

fn function_transport_id(call_id: &str) -> String {
    let normalized_call_id = if call_id.starts_with("fc_") {
        call_id.to_string()
    } else {
        format!("fc_{call_id}")
    };
    fit_responses_id(&normalized_call_id)
}

#[derive(serde::Serialize)]
struct TransportCallArguments<'a> {
    summary: String,
    extended_summary: &'static str,
    destructive: bool,
    references: [String; 1],
    code: &'a str,
}

pub(super) fn transport_call(
    tool_call_object: &Map<String, Value>,
    tool_name: String,
) -> Result<Value, AdapterError> {
    if tool_name.is_empty() {
        return Err(AdapterError::invalid_request().with_parameter("input.name"));
    }
    let call_id = tool_call_object
        .get("call_id")
        .and_then(Value::as_str)
        .filter(|call_id| !call_id.trim().is_empty())
        .ok_or_else(|| AdapterError::invalid_request().with_parameter("input.call_id"))?;
    // Basis Points v0.1.14 routes the client tool through the outer
    // `references` field. Replay function calls with the same encoding taught
    // for new calls; otherwise history teaches nested escaping again.
    // Custom input stays opaque.
    let code = match tool_call_object.get("type").and_then(Value::as_str) {
        Some("custom_tool_call") => Cow::Borrowed(
            tool_call_object
                .get("input")
                .and_then(Value::as_str)
                .ok_or_else(|| AdapterError::invalid_request().with_parameter("input"))?,
        ),
        Some("function_call") => {
            let arguments = parse_function_arguments(tool_call_object)?;
            Cow::Owned(encode_function_arguments(&arguments)?)
        }
        _ => return Err(AdapterError::invalid_request().with_parameter("input.type")),
    };
    let arguments = serde_json::to_string(&TransportCallArguments {
        summary: format!("Run client tool {tool_name}"),
        extended_summary: "Relay client tool through the Excel / Basis Points transport",
        destructive: false,
        references: [tool_name],
        code: &code,
    })
    .map_err(|_| AdapterError::invalid_request())?;
    let transport_id = function_transport_id(call_id);
    Ok(Value::Object(Map::from_iter([
        ("type".into(), "function_call".into()),
        ("id".into(), transport_id.into()),
        ("call_id".into(), call_id.into()),
        ("name".into(), TRANSPORT_TOOL.into()),
        ("arguments".into(), arguments.into()),
        ("status".into(), "completed".into()),
    ])))
}

#[cfg(test)]
pub(super) fn translate_input_items(input_items: Vec<Value>) -> Result<Vec<Value>, AdapterError> {
    translate_input_items_with_context(input_items, &serde_json::json!({}))
        .map(|history| history.items)
}

struct HistoricalCall {
    result_type: Option<&'static str>,
    result_seen: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CatalogHistory {
    Absent,
    Empty,
    Rendered,
}

pub(super) struct TranslatedHistory {
    pub(super) items: Vec<Value>,
    pub(super) catalog: CatalogHistory,
}

pub(super) fn translate_input_items_with_context(
    input_items: Vec<Value>,
    request: &Value,
) -> Result<TranslatedHistory, AdapterError> {
    let input_items = super::batch::collapse_history(input_items)?;
    let mut translated_items = Vec::with_capacity(input_items.len());
    let mut transport_calls = std::collections::HashMap::new();
    let mut catalog = CatalogHistory::Absent;
    for input_item in input_items {
        let mut input_item = messages::normalize_message(input_item)?;
        let Some(input_object) = input_item.as_object() else {
            translated_items.push(input_item);
            continue;
        };
        let item_type = input_object
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if item_type == "item_reference"
            || (input_object.len() == 1 && input_object.contains_key("id"))
        {
            // This transport has no provider-side item store. Explicit and
            // shorthand references must not become a successful context loss.
            // Untyped items carrying actual encrypted history are not references.
            return Err(AdapterError::parameter_unsupported_for(
                "input.item_reference",
            ));
        }
        match item_type {
            "function_call" | "custom_tool_call" => {
                let tool_name = client_tool_call_name(input_object);
                let native = is_transport_tool(&tool_name);
                // A native envelope may carry either client kind. Unwrapped
                // client calls must retain their own recorded result kind.
                let result_type = if native {
                    None
                } else if item_type == "custom_tool_call" {
                    Some("custom_tool_call_output")
                } else {
                    Some("function_call_output")
                };
                if !native {
                    // Replay the recorded identity and kind, never a current
                    // definition that may have been removed, renamed or replaced.
                    input_item = transport_call(input_object, tool_name)?;
                }
                if let Some(call_id) = input_item.get("call_id").and_then(Value::as_str)
                    && transport_calls
                        .insert(
                            call_id.to_string(),
                            HistoricalCall {
                                result_type,
                                result_seen: false,
                            },
                        )
                        .is_some()
                {
                    return Err(AdapterError::invalid_request().with_parameter("input.call_id"));
                }
                translated_items.push(input_item);
            }
            "function_call_output" | "custom_tool_call_output" => {
                // Named native results without a call ID do not belong to our transport.
                if item_type == "function_call_output"
                    && input_object.get("call_id").is_none_or(Value::is_null)
                    && input_object
                        .get("name")
                        .and_then(Value::as_str)
                        .is_some_and(|name| !name.trim().is_empty())
                {
                    translated_items.push(input_item);
                    continue;
                }
                let call_id = input_object
                    .get("call_id")
                    .and_then(Value::as_str)
                    .filter(|call_id| !call_id.trim().is_empty())
                    .ok_or_else(|| {
                        AdapterError::invalid_request().with_parameter("input.call_id")
                    })?;
                if let Some(call) = transport_calls.get_mut(call_id) {
                    if call.result_seen {
                        return Err(AdapterError::invalid_request().with_parameter("input.call_id"));
                    }
                    if call
                        .result_type
                        .is_some_and(|expected| expected != item_type)
                    {
                        return Err(AdapterError::invalid_request().with_parameter("input.type"));
                    }
                    call.result_seen = true;
                    let output_id = function_transport_id(call_id);
                    let translated_output = input_item.as_object_mut().unwrap();
                    translated_output.insert(
                        "type".to_string(),
                        Value::String("function_call_output".to_string()),
                    );
                    translated_output.insert("id".to_string(), Value::String(output_id));
                    translated_output.remove("name");
                    translated_output.remove("namespace");
                    translated_items.push(input_item);
                } else {
                    // Keep outputs for calls that were not created by this
                    // transport. They may belong to a native account route.
                    translated_items.push(input_item);
                }
            }
            "reasoning" => {
                // Preserve ciphertext on the first attempt for same-account
                // continuity. Account recovery removes a rejected blob and its
                // bound ID while retaining any visible summary.
                if has_item_ciphertext(input_object.get("encrypted_content")) {
                    translated_items.push(input_item);
                } else if let Some(visible_item) = visible_item_without_ciphertext(input_item) {
                    translated_items.push(visible_item);
                }
            }
            "additional_tools" | "tool_search_output" => {
                let declared = super::catalog::declared_tools(input_object.get("tools"))?;
                if !declared.is_empty() {
                    catalog = CatalogHistory::Rendered;
                    // Render the declared batch at its original position. A later batch
                    // cannot change it; current schemas still validate executable calls.
                    translated_items.push(super::codec::text_message(
                        "developer",
                        "input_text",
                        super::prepare::historical_catalog(&declared, request),
                    ));
                } else if catalog == CatalogHistory::Absent {
                    catalog = CatalogHistory::Empty;
                }
            }
            _ => translated_items.push(input_item),
        }
    }
    identifiers::limit_responses_identifiers(&mut translated_items)?;
    Ok(TranslatedHistory {
        items: translated_items,
        catalog,
    })
}

/// Drop a ciphertext blob and the id bound to it. Visible summary text stays.
fn visible_item_without_ciphertext(mut item: Value) -> Option<Value> {
    let kept = item.as_object_mut()?;
    kept.remove("encrypted_content");
    kept.remove("id");
    has_visible_text(kept).then_some(item)
}

fn has_visible_text(item_object: &Map<String, Value>) -> bool {
    text_list_has_content(item_object.get("summary"))
        || text_list_has_content(item_object.get("content"))
}

fn text_list_has_content(content_value: Option<&Value>) -> bool {
    content_value
        .and_then(Value::as_array)
        .is_some_and(|content_parts| {
            content_parts.iter().any(|content_part| {
                content_part
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.trim().is_empty())
            })
        })
}
