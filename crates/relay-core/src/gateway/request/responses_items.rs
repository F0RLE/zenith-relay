use serde_json::{Map, Value};
use std::collections::HashSet;
use std::ops::ControlFlow;

mod legacy;
pub(in crate::gateway) use legacy::{
    remove_unpaired_responses_tool_call, repair_legacy_responses_call_ids,
};

pub(in crate::gateway) fn contains_tool_call_output(response_payload: &Value) -> bool {
    visit_tool_links(response_payload, &mut |link| match link {
        ToolLink::Call(_) => ControlFlow::Continue(()),
        ToolLink::Output(_) => ControlFlow::Break(()),
    })
    .is_break()
}

/// Whether a Responses item contains a non-empty encrypted payload.
pub(in crate::gateway) fn responses_item_has_ciphertext(item_value: Option<&Value>) -> bool {
    match item_value {
        Some(Value::String(text)) => !text.trim().is_empty(),
        None | Some(Value::Null) => false,
        Some(_) => true,
    }
}

/// Remove the ciphertext and its bound Responses item ID together.
pub(in crate::gateway) fn remove_reasoning_ciphertext(item: &mut Map<String, Value>) {
    item.remove("encrypted_content");
    item.remove("id");
}

/// Keep visible history without its ciphertext-bound identity. The caller
/// decides when it is safe to discard the ciphertext.
pub(in crate::gateway) fn keep_visible_reasoning(item: &mut Value) -> bool {
    let Some(item) = item.as_object_mut() else {
        return false;
    };
    let visible = ["summary", "content"].into_iter().any(|field| {
        item.get(field)
            .and_then(Value::as_array)
            .is_some_and(|parts| {
                parts.iter().any(|part| {
                    part.get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|text| !text.trim().is_empty())
                })
            })
    });
    if visible {
        remove_reasoning_ciphertext(item);
    }
    visible
}

/// Borrow the call and result IDs from one walk of the Responses envelopes.
/// Outputs stay in encounter order for affinity selection.
#[derive(Default)]
pub(in crate::gateway) struct ResponsesToolHistory<'a> {
    calls: HashSet<&'a str>,
    outputs: Vec<&'a str>,
}

impl<'a> ResponsesToolHistory<'a> {
    pub(in crate::gateway) fn inspect(request: &'a Value) -> Self {
        let mut history = Self::default();
        let mut seen_outputs = HashSet::new();
        let _ = visit_tool_links(request, &mut |link| {
            match link {
                ToolLink::Call(id) => {
                    history.calls.insert(id);
                }
                ToolLink::Output(Some(id)) if seen_outputs.insert(id) => history.outputs.push(id),
                ToolLink::Output(_) => {}
            }
            ControlFlow::Continue(())
        });
        history
    }

    pub(in crate::gateway) fn output_ids(&self) -> impl Iterator<Item = &'a str> {
        self.outputs.iter().copied()
    }

    pub(in crate::gateway) fn unpaired_output_ids(&self) -> impl Iterator<Item = &'a str> {
        self.output_ids().filter(|id| !self.calls.contains(id))
    }
}

pub(in crate::gateway) fn has_unpaired_responses_output(request: &Value) -> bool {
    ResponsesToolHistory::inspect(request)
        .unpaired_output_ids()
        .next()
        .is_some()
}

/// Returns tool-call ids from a successful Responses response. Binding these
/// ids lets the next request remain on the candidate that created the call,
/// even when a client changes the selected model between turns.
pub(in crate::gateway) fn response_tool_call_ids(response_payload: &Value) -> Vec<&str> {
    let mut tool_call_ids = Vec::new();
    let mut seen = HashSet::new();
    let _ = visit_tool_links(response_payload, &mut |link| {
        if let ToolLink::Call(id) = link
            && seen.insert(id)
        {
            tool_call_ids.push(id);
        }
        ControlFlow::Continue(())
    });
    tool_call_ids
}

enum ToolLink<'a> {
    Call(&'a str),
    // Presence is significant even without a usable ID.
    Output(Option<&'a str>),
}

fn visit_tool_links<'a>(
    response_value: &'a Value,
    inspect: &mut impl FnMut(ToolLink<'a>) -> ControlFlow<()>,
) -> ControlFlow<()> {
    match response_value {
        Value::Array(response_items) => response_items
            .iter()
            .try_for_each(|item_value| visit_tool_links(item_value, inspect)),
        Value::Object(response_object) => {
            let item_type = response_object.get("type").and_then(Value::as_str);
            if !response_object.contains_key("role")
                && item_type.is_none_or(|item_type| {
                    item_type == "response" || item_type.starts_with("response.")
                })
            {
                // Only protocol envelopes contain history. Tool schemas,
                // arguments and result content are data, even with call IDs.
                for field in ["input", "output", "response", "item"] {
                    if let Some(nested_value) = response_object.get(field) {
                        visit_tool_links(nested_value, inspect)?;
                    }
                }
            } else if let Some(kind) = item_type {
                if kind == "tool_search_output" || kind.ends_with("_call_output") {
                    return inspect(ToolLink::Output(bounded_tool_call_id(
                        response_object.get("call_id"),
                    )));
                }
                if kind.ends_with("_call") {
                    // This broad native-history check still accepts older
                    // clients that linked results to item IDs.
                    for field in ["call_id", "id"] {
                        if let Some(id) = bounded_tool_call_id(response_object.get(field)) {
                            inspect(ToolLink::Call(id))?;
                        }
                    }
                }
            }
            ControlFlow::Continue(())
        }
        _ => ControlFlow::Continue(()),
    }
}

fn bounded_tool_call_id(candidate_value: Option<&Value>) -> Option<&str> {
    let call_id_text = candidate_value?.as_str()?.trim();
    (!call_id_text.is_empty() && call_id_text.len() <= 256).then_some(call_id_text)
}
