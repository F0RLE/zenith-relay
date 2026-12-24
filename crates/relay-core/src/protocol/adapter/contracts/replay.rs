//! Replay native Responses history and repair client-visible item ids.

use super::{AdapterError, AdapterResult};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Weak},
};

mod input;
use input::ReplayInput;

#[cfg(test)]
#[path = "replay/performance_tests.rs"]
mod performance;

/// The normalized Responses predecessor reference; absent and blank IDs are not continuations.
pub(crate) fn previous_response_id(request: &Value) -> Option<&str> {
    request
        .get("previous_response_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

/// Local history for native Responses recovery before client-visible output.
///
/// The initial input and completed output are kept in memory so the next
/// request can replay the conversation without pretending that the upstream
/// response id is portable across transports. This is deliberately separate
/// from `ResponsesToMessages`: no protocol conversion happens here.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(transparent)]
pub struct NativeResponsesReplayState {
    // Store lookups share immutable history instead of deep-cloning it while
    // the cache mutex is held. Serialization still counts the complete history.
    history: Arc<NativeResponsesReplayHistory>,
}

#[derive(Debug, PartialEq, Serialize)]
struct NativeResponsesReplayHistory {
    model: String,
    initial_input: ReplayInput,
    completed_output: Vec<Value>,
    /// Positions in the flattened, immutable replay, not client item IDs.
    /// Never serialize origin evidence or retain a chain of parent snapshots.
    #[serde(skip)]
    public_outputs: Box<[u16]>,
}

/// Request-local link to the exact snapshot used for materialization. Eviction
/// can forfeit the optimization; an in-flight turn cannot pin old histories.
#[derive(Clone, Default)]
pub(crate) struct NativeReplayOrigin(Weak<NativeResponsesReplayHistory>);

impl NativeReplayOrigin {
    pub(crate) fn snapshot(&self) -> Option<NativeResponsesReplayState> {
        self.0
            .upgrade()
            .map(|history| NativeResponsesReplayState { history })
    }
}

impl NativeResponsesReplayState {
    pub(crate) fn model(&self) -> &str {
        &self.history.model
    }

    fn input_len(&self) -> usize {
        self.history.initial_input.items()
    }

    pub(in crate::protocol::adapter) fn same_snapshot(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.history, &other.history)
    }

    /// A distinct, immutable representation of this exact turn. Never mutate
    /// an outstanding reader or pin the uncompressed history through a parent.
    pub(in crate::protocol::adapter) fn compact(&self, bytes: usize) -> Option<(Self, usize)> {
        let (initial_input, saved) = self.history.initial_input.compact(bytes)?;
        let history = NativeResponsesReplayHistory {
            model: self.history.model.clone(),
            initial_input,
            completed_output: self.history.completed_output.clone(),
            public_outputs: self.history.public_outputs.clone(),
        };
        Some((
            Self {
                history: Arc::new(history),
            },
            bytes.checked_sub(saved)?,
        ))
    }

    pub(crate) fn origin(&self) -> NativeReplayOrigin {
        NativeReplayOrigin(Arc::downgrade(&self.history))
    }

    pub(crate) fn public_outputs(&self) -> &[u16] {
        &self.history.public_outputs
    }

    /// Charge the nonserialized positions too. An otherwise valid conversation
    /// at the entry limit takes priority over optional replay evidence.
    pub(crate) fn retained_bytes(&mut self, limit: usize) -> Option<usize> {
        let bytes = crate::json_size::serialized_len(self, limit)?;
        let positions = std::mem::size_of_val(self.public_outputs());
        if positions <= limit - bytes {
            return Some(bytes + positions);
        }
        Arc::get_mut(&mut self.history)?.public_outputs = Box::default();
        Some(bytes)
    }

    /// Only completed public output can originate a position. An explicitly
    /// materialized predecessor can contribute its unchanged positions, never
    /// arbitrary lookalikes in the request or in the new client suffix.
    pub(crate) fn record_public_outputs(
        &mut self,
        predecessor: Option<&Self>,
        eligible: fn(&Value) -> bool,
    ) {
        let inherited = predecessor
            .filter(|prior| {
                !prior.public_outputs().is_empty() && prior.is_materialized_predecessor_of(self)
            })
            .map(Self::public_outputs)
            .unwrap_or_default();
        let split = self.input_len();
        let Some(history) = Arc::get_mut(&mut self.history) else {
            return;
        };
        let mut slots = inherited.to_vec();
        for (i, item) in history.completed_output.iter().enumerate() {
            if eligible(item)
                && let Ok(slot) = u16::try_from(split + i)
            {
                slots.push(slot);
            }
        }
        history.public_outputs = slots.into_boxed_slice();
    }

    /// Merge witnessed public positions only after checking the entire
    /// restored input. The stored snapshot retains no proof or parent link.
    pub(crate) fn record_verified_input<'a>(
        &mut self,
        verify: impl FnOnce(&str, &Value) -> Option<&'a [u16]>,
    ) {
        let Some(history) = Arc::get_mut(&mut self.history) else {
            return;
        };
        let ReplayInput::Ready(input) = &history.initial_input else {
            return;
        };
        let Some(slots) = verify(&history.model, input) else {
            return;
        };
        let mut merged = history.public_outputs.to_vec();
        merged.extend_from_slice(slots);
        merged.sort_unstable();
        merged.dedup();
        history.public_outputs = merged.into_boxed_slice();
    }

    /// Normalize the newly constructed snapshot before it is shared. All
    /// replay paths then see canonical arguments, not client-only carriers.
    pub(crate) fn restore_agent_messages(
        &mut self,
        context: &crate::protocol::agent_messages::AgentMessageContext,
    ) -> AdapterResult<()> {
        let history =
            Arc::get_mut(&mut self.history).ok_or_else(AdapterError::continuation_mismatch)?;
        context.restore_input(history.initial_input.before_storage()?)?;
        for item in &mut history.completed_output {
            context.restore_input(item)?;
        }
        Ok(())
    }

    /// Retention hint only: the next snapshot already contains this complete
    /// native turn. Keep older response IDs usable until a store limit needs
    /// room, but prefer evicting them over unrelated conversations' heads.
    pub(crate) fn is_materialized_predecessor_of(&self, next: &Self) -> bool {
        if !self.model().eq_ignore_ascii_case(next.model()) {
            return false;
        }
        let Some(input) = next.history.initial_input.read() else {
            return false;
        };
        let Some(next_input) = input.as_array() else {
            return false;
        };
        // A different output rules out most unrelated cold histories without
        // decoding them. Still verify the entire input on a possible match.
        let split = self.input_len();
        if next_input.get(split..split + self.history.completed_output.len())
            != Some(self.history.completed_output.as_slice())
        {
            return false;
        }
        self.matches_public_prefix(next_input.iter())
    }

    /// Compare the entire materialized prefix, including unmarked items, but
    /// never classify anything in the following client suffix as provider output.
    pub(crate) fn matches_public_prefix<'a>(
        &self,
        mut items: impl Iterator<Item = &'a Value>,
    ) -> bool {
        if items
            .size_hint()
            .1
            .is_some_and(|len| len < self.input_len() + self.history.completed_output.len())
        {
            return false;
        }
        let Some(input) = self.history.initial_input.read() else {
            return false;
        };
        let matches = match input.as_ref() {
            Value::Array(input) => input.iter().all(|item| items.next() == Some(item)),
            item @ Value::Object(_) => items.next() == Some(item),
            Value::String(text) => items
                .next()
                .is_some_and(|item| is_replay_text_message(item, text)),
            _ => false,
        };
        matches
            && self
                .history
                .completed_output
                .iter()
                .all(|item| items.next() == Some(item))
    }

    pub fn from_response(
        initial_request: &Value,
        model: &str,
        upstream_response: &Value,
    ) -> Option<(String, Self)> {
        let response_body = upstream_response
            .pointer("/response/response")
            .or_else(|| upstream_response.get("response"))
            .unwrap_or(upstream_response);
        let response_id = response_body
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|response_id_value| !response_id_value.is_empty())?
            .to_string();
        if native_replay_has_provider_state(initial_request) {
            return None;
        }
        let initial_input = initial_request.as_object()?.get("input")?;
        let input_items = initial_input
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(initial_input));
        if !native_tool_outputs_are_materialized(input_items) {
            return None;
        }
        // The stored request must already be self-contained. If a predecessor
        // was unavailable, retaining this opaque id would create a replay that
        // appears valid while silently losing the earlier conversation.
        if previous_response_id(initial_request).is_some() {
            return None;
        }
        // A native replay is safe only when the completed response contains
        // its output items. Never store a request-only snapshot: replaying it
        // after a quota handoff would silently drop tool/context output.
        let completed_output = response_body
            .get("output")
            .and_then(Value::as_array)?
            .clone();
        Some((
            response_id,
            Self {
                history: Arc::new(NativeResponsesReplayHistory {
                    model: model.to_string(),
                    // Replay uses the current turn's options, never the old tool
                    // catalog or instructions. Retaining those unused fields can
                    // evict otherwise valid history from the bounded store.
                    initial_input: ReplayInput::Ready(initial_input.clone()),
                    completed_output,
                    public_outputs: Box::default(),
                }),
            },
        ))
    }

    /// Builds a new native Responses request with the prior turn materialized
    /// in `input`, so an unavailable owner or rejected response reference can
    /// recover before the stream is committed.
    pub fn replay_request(
        &self,
        continuation: &Value,
        model: &str,
        stream: bool,
    ) -> AdapterResult<Value> {
        use crate::usage::ContinuationMismatch as Mismatch;
        if !self.model().eq_ignore_ascii_case(model) {
            return Err(AdapterError::mismatch(Mismatch::ReplayModel));
        }
        if native_replay_has_provider_state(continuation) {
            return Err(AdapterError::mismatch(Mismatch::ReplayProviderState));
        }
        let continuation_request = continuation
            .as_object()
            .ok_or_else(AdapterError::invalid_request)?;
        let current_input = continuation_request
            .get("input")
            .ok_or_else(AdapterError::invalid_request)?;
        let mut replay_input = Vec::new();
        let input = self
            .history
            .initial_input
            .read()
            .ok_or_else(AdapterError::continuation_missing)?;
        match input {
            std::borrow::Cow::Owned(Value::Array(items)) => replay_input = items,
            other => append_replay_input(&mut replay_input, &other)?,
        }
        replay_input.extend(self.history.completed_output.iter().cloned());
        append_replay_input(&mut replay_input, current_input)?;
        if replay_input.is_empty() {
            return Err(AdapterError::invalid_request());
        }
        if !native_tool_outputs_are_materialized(&replay_input) {
            return Err(AdapterError::mismatch(Mismatch::ReplayToolOutput));
        }

        // Only history crosses turns. Reusing the old request template would
        // revive old instructions, output settings or transport control fields.
        let mut replay_request: Map<_, _> = continuation_request
            .iter()
            .map(|(key, value)| {
                let value = if key == "input" {
                    Value::Array(std::mem::take(&mut replay_input))
                } else {
                    value.clone()
                };
                (key.clone(), value)
            })
            .collect();
        replay_request.remove("previous_response_id");
        replay_request.insert("model".to_string(), Value::String(model.to_string()));
        replay_request.insert("stream".to_string(), Value::Bool(stream));
        Ok(Value::Object(replay_request))
    }
}

// Match the exact message produced by append_replay_input for a string without
// allocating another copy of its text. Extra fields must still prevent a match.
fn is_replay_text_message(input: &Value, text: &str) -> bool {
    let Some(message) = input.as_object() else {
        return false;
    };
    if message.len() != 2 || message.get("role").and_then(Value::as_str) != Some("user") {
        return false;
    }
    let Some([content]) = message
        .get("content")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    else {
        return false;
    };
    let Some(content) = content.as_object() else {
        return false;
    };
    content.len() == 2
        && content.get("type").and_then(Value::as_str) == Some("input_text")
        && content.get("text").and_then(Value::as_str) == Some(text)
}

fn native_tool_outputs_are_materialized(input_items: &[Value]) -> bool {
    let mut calls = BTreeSet::new();
    for input_item in input_items {
        let Some(kind) = input_item.get("type").and_then(Value::as_str) else {
            continue;
        };
        let call_id = input_item
            .get("call_id")
            .and_then(Value::as_str)
            .filter(|call_id_value| !call_id_value.trim().is_empty());
        let output_call_kind = if kind == "tool_search_output" {
            Some("tool_search_call")
        } else if kind.ends_with("_call_output") {
            kind.strip_suffix("_output")
        } else {
            None
        };
        if let Some(call_kind) = output_call_kind {
            let linked =
                call_id.is_some_and(|call_id_value| calls.remove(&(call_kind, call_id_value)));
            if !(linked
                || (kind == "function_call_output" && is_standalone_function_output(input_item)))
            {
                return false;
            }
        } else if kind.ends_with("_call")
            && let Some(call_id_value) = call_id
        {
            calls.insert((kind, call_id_value));
        }
    }
    true
}

fn is_standalone_function_output(item: &Value) -> bool {
    let nonblank = |value: &Value| value.as_str().is_some_and(|text| !text.trim().is_empty());
    // Codex can supply named context as a native item, not as a result of a
    // model call. Its item id does not provide a call link.
    item.get("call_id").is_none_or(Value::is_null)
        && item.get("name").is_some_and(nonblank)
        && item
            .get("namespace")
            .is_none_or(|value| value.is_null() || nonblank(value))
        && item.get("caller").is_none_or(|value| {
            value.is_null()
                || value
                    .as_object()
                    .is_some_and(|caller| caller.len() == 1 && caller["type"] == "direct")
        })
        && item.get("output").is_some_and(|output| {
            output.is_string()
                || output.as_array().is_some_and(|parts| {
                    parts
                        .iter()
                        .all(|part| part.get("type").is_some_and(nonblank))
                })
        })
}

fn native_replay_has_provider_state(request_body: &Value) -> bool {
    if request_body
        .get("conversation")
        .is_some_and(|conversation_value| !conversation_value.is_null())
    {
        return true;
    }
    let is_reference = |input_item: &Value| {
        input_item.get("type").and_then(Value::as_str) == Some("item_reference")
            || (input_item.get("id").is_some()
                && input_item.get("type").is_none()
                && input_item.get("role").is_none())
    };
    match request_body.get("input") {
        Some(Value::Array(input_items)) => input_items.iter().any(is_reference),
        Some(input_item @ Value::Object(_)) => is_reference(input_item),
        _ => false,
    }
}

fn append_replay_input(replay_input: &mut Vec<Value>, input_value: &Value) -> AdapterResult<()> {
    match input_value {
        Value::String(text) => replay_input.push(json!({
            "role": "user",
            "content": [{"type": "input_text", "text": text}],
        })),
        Value::Array(input_items) => replay_input.extend(input_items.iter().cloned()),
        Value::Object(input_item) => replay_input.push(Value::Object(input_item.clone())),
        _ => return Err(AdapterError::invalid_request()),
    }
    Ok(())
}

fn prefixed_id(identifier: &str, prefix: &str) -> String {
    if identifier.starts_with(prefix) {
        identifier.to_string()
    } else {
        format!("{prefix}{identifier}")
    }
}

fn repair_input_item_ids(
    request_body: &mut Value,
    mut repair_input_item: impl FnMut(&mut Map<String, Value>) -> bool,
) -> bool {
    let Some(input_items) = request_body.get_mut("input").and_then(Value::as_array_mut) else {
        return false;
    };
    let mut repaired = false;
    for input_item in input_items {
        let Some(input_item) = input_item.as_object_mut() else {
            continue;
        };
        repaired |= repair_input_item(input_item);
    }
    repaired
}

/// Repairs a historic Responses function item only after a strict upstream has
/// rejected its item-id namespace.
///
/// `call_id` is the stable link used by `function_call_output`; the item `id`
/// is a separate opaque Responses item identifier. Some compatible upstreams
/// emit the call identifier in both fields, but strict Responses endpoints
/// require the function item identifier to use their `fc_` namespace. Keeping
/// this repair narrow lets native routes stay byte-for-byte passthrough until
/// an upstream proves that its stricter item contract is required.
pub(crate) fn repair_call_prefixed_function_item_ids(request_body: &mut Value) -> bool {
    repair_input_item_ids(request_body, |input_item| {
        if input_item.get("type").and_then(Value::as_str) != Some("function_call") {
            return false;
        }
        let Some(item_id) = input_item.get("id").and_then(Value::as_str) else {
            return false;
        };
        if item_id.starts_with("fc_") || item_id.is_empty() {
            return false;
        }
        input_item.insert("id".to_string(), Value::String(prefixed_id(item_id, "fc_")));
        true
    })
}

/// Strict Responses endpoints use a separate `ctc_` namespace for
/// `custom_tool_call.id`. The `call_id` remains the stable link used by the
/// matching `custom_tool_call_output`, so only the item identifier is changed.
pub(in crate::protocol::adapter) fn custom_tool_item_id(call_id: &str) -> String {
    prefixed_id(call_id.trim(), "ctc_")
}

/// Repairs a historic Responses custom-tool item only after a strict upstream
/// has rejected its item-id namespace. This is deliberately separate from the
/// function-call repair because the two item types have different namespaces.
pub(crate) fn repair_custom_tool_item_ids(request_body: &mut Value) -> bool {
    repair_input_item_ids(request_body, |input_item| {
        let Some(item_id) = input_item.get("id").and_then(Value::as_str) else {
            return false;
        };
        if input_item.get("type").and_then(Value::as_str) != Some("custom_tool_call") {
            return false;
        }
        let normalized = custom_tool_item_id(item_id);
        if normalized == item_id {
            return false;
        }
        input_item.insert("id".to_string(), Value::String(normalized));
        true
    })
}

/// Repair legacy client-executed search item IDs only after a strict rejection.
/// Item references follow the mapping; tool-result call IDs and opaque provider
/// state never do. Reserve every existing ID before generating replacements.
pub(crate) fn repair_tool_search_item_ids(request_body: &mut Value) -> bool {
    let Some(items) = request_body.get_mut("input").and_then(Value::as_array_mut) else {
        return false;
    };
    let mut occupied = items
        .iter()
        .filter_map(|item| item.get("id").and_then(Value::as_str))
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    let mut mapping = BTreeMap::<String, String>::new();
    for item in items.iter_mut() {
        if item["type"] != "tool_search_call" {
            continue;
        }
        let Some(original) = item
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && !id.starts_with("tsc_"))
        else {
            continue;
        };
        let replacement = if let Some(existing) = mapping.get(original) {
            existing.clone()
        } else {
            let short = original.strip_prefix("ts_").unwrap_or(original);
            let base = if short.len() <= 96
                && short
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            {
                format!("tsc_{short}")
            } else {
                format!("tsc_{}", hex::encode(Sha256::digest(original.as_bytes())))
            };
            let mut candidate = base.clone();
            let mut suffix = 0_u64;
            while !occupied.insert(candidate.clone()) {
                suffix += 1;
                candidate = format!("{base}_{suffix}");
            }
            mapping.insert(original.to_owned(), candidate.clone());
            candidate
        };
        item["id"] = replacement.into();
    }
    for item in items {
        if item["type"] == "item_reference"
            && let Some(replacement) = item
                .get("id")
                .and_then(Value::as_str)
                .and_then(|id| mapping.get(id))
        {
            item["id"] = replacement.clone().into();
        }
    }
    !mapping.is_empty()
}

/// Drops only foreign `item_` identifiers from message inputs after a strict
/// native Responses endpoint rejects them. Message item IDs are opaque and
/// server-owned, so Relay must not fabricate a `msg_` replacement. Preserve
/// native `msg_` IDs and every non-message item (especially reasoning and
/// tool-call links) exactly as the client supplied them.
pub(crate) fn remove_item_prefixed_message_ids(request_body: &mut Value) -> bool {
    repair_input_item_ids(request_body, |input_item| {
        let is_message = input_item.get("type").and_then(Value::as_str) == Some("message")
            || matches!(
                input_item.get("role").and_then(Value::as_str),
                Some("user" | "assistant" | "developer" | "system")
            );
        if !is_message
            || !input_item
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|item_id| item_id.starts_with("item_"))
        {
            return false;
        }
        input_item.remove("id");
        true
    })
}
