mod chat;
mod content;
mod gemini;
mod interactions;
mod messages;
mod responses;

use super::*;
use crate::protocol::adapter::contracts::ResponsesInput;
pub(crate) use messages::validate_message_controls;
use std::collections::BTreeMap;

/// Keep Responses custom/function result identity outside provider tool names.
pub(super) fn responses_tool_results(
    request: &Value,
    previous: Option<&AdapterContinuationState>,
) -> AdapterResult<BTreeMap<String, ClientToolTarget>> {
    let mut targets = previous
        .map(|state| state.response_call_targets.clone())
        .unwrap_or_default();
    for item in request
        .get("input")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let kind = item.get("type").and_then(Value::as_str);
        if matches!(kind, Some("function_call" | "custom_tool_call"))
            || (kind == Some("tool_search_call")
                && item.get("execution").and_then(Value::as_str) == Some("client"))
        {
            let fields = item.as_object().ok_or_else(AdapterError::invalid_request)?;
            let target = ClientToolTarget::from_call(fields)?;
            let id = required_text(item, "call_id")?;
            if targets.get(id).is_some_and(|expected| expected != &target) {
                return Err(AdapterError::continuation_mismatch());
            }
            targets.insert(id.into(), target);
        } else if matches!(
            kind,
            Some("function_call_output" | "custom_tool_call_output")
        ) || (kind == Some("tool_search_output")
            && item.get("execution").and_then(Value::as_str) == Some("client"))
        {
            let fields = item.as_object().ok_or_else(AdapterError::invalid_request)?;
            let target = targets
                .get(responses::tool_result_id(item)?)
                .ok_or_else(AdapterError::continuation_mismatch)?;
            if super::super::contracts::ResponsesToolKind::from_output_item(fields)? != target.kind
                || fields
                    .get("name")
                    .filter(|value| !value.is_null())
                    .is_some_and(|value| value.as_str() != Some(target.name.as_str()))
                || fields
                    .get("namespace")
                    .filter(|value| !value.is_null())
                    .is_some_and(|value| value.as_str() != target.namespace.as_deref())
            {
                return Err(AdapterError::continuation_mismatch());
            }
        }
    }
    Ok(targets)
}

pub(super) fn responses_history<'a>(
    input: impl Into<ResponsesInput<'a>>,
) -> AdapterResult<Vec<Message>> {
    responses::decode_with_input(&serde_json::json!({}), input.into())
        .map(|request| request.messages)
}

pub(super) fn responses_lookup(input: ResponsesInput<'_>) -> AdapterResult<Vec<Message>> {
    let request = responses::decode_with_input(&serde_json::json!({}), input.without_reasoning())?;
    validate_request(WireApi::Responses, request).map(|request| request.messages)
}

pub(super) fn request(protocol: WireApi, request_body: &Value) -> AdapterResult<Request> {
    let decoded_request = match protocol {
        WireApi::GeminiInteractions => interactions::decode(request_body)?,
        WireApi::Responses => responses::decode(request_body)?,
        WireApi::ChatCompletions => chat::decode(request_body)?,
        WireApi::Messages => messages::decode(request_body)?,
        WireApi::Gemini => gemini::decode(request_body)?,
    };
    validate_request(protocol, decoded_request)
}

fn validate_request(protocol: WireApi, mut decoded_request: Request) -> AdapterResult<Request> {
    decoded_request.origin = Some(protocol);
    if decoded_request.messages.iter().any(|message| {
        message.role != Role::Assistant
            && message
                .blocks
                .iter()
                .any(|block| matches!(block, Block::Refusal(_)))
    }) {
        return Err(
            AdapterError::invalid_request().with_parameter(match protocol {
                WireApi::Responses => "input[].content",
                _ => "messages[].content",
            }),
        );
    }
    if let Some(Reasoning::Effort(effort)) = &mut decoded_request.reasoning {
        *effort = crate::catalog::canonical_reasoning_level(effort);
        if effort.is_empty() {
            return Err(AdapterError::invalid_request().with_parameter("reasoning"));
        }
    }
    if decoded_request
        .messages
        .iter()
        .all(|message| matches!(message.role, Role::System | Role::Developer))
    {
        return Err(AdapterError::invalid_request());
    }
    if let Some(ToolChoice::Function(name)) = &decoded_request.tool_choice
        && !decoded_request.tools.iter().any(|tool| tool.name == *name)
    {
        return Err(AdapterError::unsupported_tool());
    }
    if matches!(decoded_request.tool_choice, Some(ToolChoice::Required))
        && decoded_request.tools.is_empty()
        && decoded_request.web_search.is_none()
    {
        return Err(AdapterError::unsupported_tool());
    }
    Ok(decoded_request)
}

pub(super) fn resolve_tool_history(messages: &mut [Message]) -> AdapterResult<()> {
    // Gemini function results are linked by name; assign their original call
    // identifiers when the history supplies them, without dropping any result.
    let mut pending = Vec::<(String, String)>::new();
    let mut known_call_ids = messages
        .iter()
        .flat_map(|message| &message.blocks)
        .filter_map(|block| {
            if let Block::ToolCall { id, .. } = block {
                Some(id.clone())
            } else {
                None
            }
        })
        .collect::<std::collections::HashSet<_>>();
    let mut generated = 0;
    for message in messages.iter_mut() {
        for block in &mut message.blocks {
            match block {
                Block::ToolCall { id, name, .. } => {
                    if id.is_empty() {
                        loop {
                            *id = format!("call_relay_{generated}");
                            generated += 1;
                            if known_call_ids.insert(id.clone()) {
                                break;
                            }
                        }
                    }
                    pending.push((id.clone(), name.clone()));
                }
                Block::ToolResult { id, name, .. } => {
                    let index = pending
                        .iter()
                        .position(|(call_id, call_name)| {
                            if id.is_empty() {
                                call_name == name
                            } else {
                                call_id == id
                            }
                        })
                        .ok_or_else(AdapterError::invalid_request)?;
                    let (call_id, call_name) = pending.remove(index);
                    if !name.is_empty() && *name != call_name {
                        return Err(AdapterError::invalid_request());
                    }
                    *id = call_id;
                    *name = call_name;
                }
                _ => {}
            }
        }
    }
    validate_tool_history(messages)
}

fn validate_tool_history(messages: &[Message]) -> AdapterResult<()> {
    let mut pending = BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    for message in messages {
        if message.role == Role::Assistant && !pending.is_empty() {
            return Err(AdapterError::invalid_request());
        }
        for block in &message.blocks {
            match block {
                Block::ToolCall {
                    id,
                    name,
                    arguments,
                } => {
                    if message.role != Role::Assistant
                        || id.trim().is_empty()
                        || !seen.insert(id)
                        || serde_json::from_str::<Value>(arguments)
                            .ok()
                            .is_none_or(|value| !value.is_object())
                        || pending.insert(id, name).is_some()
                    {
                        return Err(AdapterError::invalid_request());
                    }
                }
                Block::ToolResult { id, name, .. } => {
                    if message.role != Role::User
                        || pending
                            .remove(id)
                            .is_none_or(|call_name| !name.is_empty() && call_name != name)
                    {
                        return Err(AdapterError::invalid_request());
                    }
                }
                _ if message.role != Role::Assistant && !pending.is_empty() => {
                    return Err(AdapterError::invalid_request());
                }
                _ => {}
            }
        }
    }
    if !pending.is_empty() {
        return Err(AdapterError::invalid_request());
    }
    Ok(())
}
