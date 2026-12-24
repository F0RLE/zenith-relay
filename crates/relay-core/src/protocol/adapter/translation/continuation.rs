use super::*;
use crate::protocol::adapter::contracts::ResponsesInput;
use serde_json::json;

/// Stateless clients replay portable history. Its last assistant turn identifies
/// the bounded local state; signatures are never embedded in portable text.
pub(super) fn request_key(
    client: WireApi,
    request: &Value,
    model: &str,
) -> AdapterResult<Option<String>> {
    // Lookup and request preparation must hash the same portable view of a
    // Relay-owned checkpoint. Compaction control items are not provider turns.
    let mut messages = if client == WireApi::Responses {
        let compaction = super::super::compaction::prepare_bridged_compaction(request)?;
        decode::responses_lookup(ResponsesInput::from_request(compaction.request(request)))?
    } else {
        decode::request(client, request)?.messages
    };
    decode::resolve_tool_history(&mut messages)?;
    let Some(end) = messages
        .iter()
        .rposition(|message| message.role == Role::Assistant)
    else {
        return Ok(None);
    };
    history_key(client, model, &messages[..=end]).map(Some)
}

pub(super) fn history_key(
    client: WireApi,
    model: &str,
    history: &[Message],
) -> AdapterResult<String> {
    let mut messages = Vec::<Value>::new();
    for message in history {
        let mut blocks = Vec::new();
        for block in &message.blocks {
            let value = match block {
                Block::Reasoning(_) => continue,
                Block::WebSearch(search) => json!({"web_search": search}),
                Block::CitedText { text, citations } => {
                    json!({"cited_text": text, "citations": citations})
                }
                Block::Text(text) | Block::Refusal(text) if text.is_empty() => continue,
                Block::Text(text) | Block::Refusal(text) => json!({"text": text}),
                Block::Image { url, detail } => {
                    let mut image = json!({"image": url});
                    if let Some(detail) = detail.as_deref().filter(|detail| *detail != "auto") {
                        image["detail"] = detail.into();
                    }
                    image
                }
                Block::Document {
                    url,
                    filename,
                    detail,
                } => {
                    let mut document = json!({"document":url,"filename":filename});
                    if let Some(detail) = detail.as_deref().filter(|detail| *detail != "auto") {
                        document["detail"] = detail.into();
                    }
                    document
                }
                Block::ToolCall {
                    id,
                    name,
                    arguments,
                } => {
                    let normalized = tool_arguments::normalize(arguments, true);
                    let mut arguments = serde_json::from_str::<Value>(&normalized)
                        .map_err(|_| AdapterError::invalid_request())?;
                    // Clients may serialize tool input fields in schema order.
                    // Object order and exact integral numeric spelling are not
                    // call identity. Normalize only this comparison copy, never
                    // native replay blocks, signatures or the outgoing payload.
                    arguments.sort_all_objects();
                    json!({"call": id, "name": name, "arguments": arguments})
                }
                Block::ToolResult {
                    id,
                    content,
                    is_error,
                    format,
                    ..
                } => {
                    json!({"result": id, "content": content, "is_error": is_error, "format":format})
                }
            };
            append_history_block(&mut blocks, value);
        }
        if blocks.is_empty() {
            continue;
        }
        let role =
            serde_json::to_value(message.role).map_err(|_| AdapterError::invalid_request())?;
        if let Some(previous) = messages
            .last_mut()
            .filter(|previous| previous["role"] == role)
        {
            let previous_blocks = previous["blocks"].as_array_mut().expect("history blocks");
            for block in blocks {
                append_history_block(previous_blocks, block);
            }
        } else {
            messages.push(json!({"role": role, "blocks": blocks}));
        }
    }
    let digest = crate::json_fingerprint::sha256(&(client, model, messages))
        .map_err(|_| AdapterError::invalid_request())?;
    Ok(format!("adapter-history:{}", hex::encode(digest)))
}

/// Message splitting does not distinguish adjacent same-role text. Apply the
/// same comparison normalization within a message and across its boundaries;
/// the retained portable history and native blocks remain untouched.
fn append_history_block(blocks: &mut Vec<Value>, value: Value) {
    if let Some(previous) = blocks.last_mut().and_then(Value::as_object_mut)
        && let (Some(Value::String(previous_text)), Some(text)) = (
            previous.get_mut("text"),
            value.get("text").and_then(Value::as_str),
        )
    {
        previous_text.push_str(text);
        return;
    }
    blocks.push(value);
}

fn tool_calls(message: &Message) -> impl Iterator<Item = (&str, &str)> {
    message.blocks.iter().filter_map(|block| match block {
        Block::ToolCall { id, name, .. } => Some((id.as_str(), name.as_str())),
        _ => None,
    })
}

fn tool_turn(message: &Message) -> bool {
    message.role == Role::Assistant && tool_calls(message).next().is_some()
}

impl AdapterContinuationState {
    /// A stateless interaction has no reusable response ID. Only a complete,
    /// matching transcript can reattach native tool blocks on the same grant.
    /// Drop the client's portable inputs before entering the bounded RAM store.
    pub(crate) fn interaction_tool_replay(&self) -> Option<Self> {
        let client = WireApi::GeminiInteractions;
        if self.client_wire_api != Some(client) || self.reusable {
            return None;
        }
        let history = self.portable_history.as_deref()?;
        let mut state = Self::new(&self.model, self.reasoning_mode);
        state.reusable = false;
        state.client_wire_api = Some(client);
        state.upstream_protocol = self.upstream_protocol;
        state.history_key = Some(self.history_key.clone()?);
        for (&index, native) in &self.native_turns {
            if history.get(index).is_some_and(tool_turn) {
                state.native_turns.insert(index, native.clone());
            }
        }
        (!state.native_turns.is_empty()).then_some(state)
    }
}

pub(super) fn restore(
    request: &mut Request,
    previous: AdapterContinuationState,
    client: WireApi,
    upstream: WireApi,
    model: &str,
    mode: MessagesReasoningMode,
    explicit_predecessor: bool,
) -> AdapterResult<BTreeMap<usize, Vec<Value>>> {
    if previous.client_wire_api != Some(client)
        || previous.model != model
        || previous.reasoning_mode != mode
        || previous.upstream_protocol != Some(upstream)
    {
        return Err(AdapterError::continuation_mismatch());
    }
    if !previous.reusable {
        if explicit_predecessor
            || client != WireApi::GeminiInteractions
            || previous.portable_history.is_some()
        {
            return Err(AdapterError::continuation_mismatch());
        }
        let end = request
            .messages
            .iter()
            .rposition(|message| message.role == Role::Assistant)
            .ok_or_else(AdapterError::continuation_mismatch)?;
        let key = history_key(client, model, &request.messages[..=end])?;
        if previous.history_key.as_ref() != Some(&key) {
            return Err(AdapterError::continuation_mismatch());
        }
        for (&position, native) in &previous.native_turns {
            let turn = request.messages[..=end]
                .get(position)
                .filter(|m| tool_turn(m))
                .ok_or_else(AdapterError::continuation_mismatch)?;
            if upstream == WireApi::ChatCompletions {
                let [message] = native.as_slice() else {
                    return Err(AdapterError::continuation_mismatch());
                };
                let calls = message["tool_calls"]
                    .as_array()
                    .ok_or_else(AdapterError::continuation_mismatch)?;
                if !tool_calls(turn).eq(calls.iter().map(|call| {
                    (
                        call["id"].as_str().unwrap_or_default(),
                        call["function"]["name"].as_str().unwrap_or_default(),
                    )
                })) {
                    return Err(AdapterError::continuation_mismatch());
                }
            }
        }
        return Ok(previous.native_turns);
    }
    let mut history = previous
        .portable_history
        .ok_or_else(AdapterError::continuation_mismatch)?;
    if !explicit_predecessor {
        let end = request
            .messages
            .iter()
            .rposition(|message| message.role == Role::Assistant)
            .ok_or_else(AdapterError::continuation_mismatch)?;
        if history_key(client, model, &request.messages[..=end])?
            != history_key(client, model, &history)?
        {
            return Err(AdapterError::continuation_mismatch());
        }
        request.messages = request.messages.split_off(end + 1);
    }
    history.append(&mut request.messages);
    request.messages = history;
    Ok(previous.native_turns)
}

pub(super) fn replay_items(protocol: WireApi, native: &[Value]) -> Vec<Value> {
    match protocol {
        WireApi::Responses | WireApi::GeminiInteractions | WireApi::ChatCompletions => {
            native.to_vec()
        }
        WireApi::Messages => vec![json!({"role":"assistant", "content":native})],
        WireApi::Gemini => vec![json!({"role":"model", "parts":native})],
    }
}
