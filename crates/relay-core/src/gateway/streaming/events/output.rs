use crate::protocol::response_events::{ResponsesDeltaKind, has_nonempty_string_delta};
use serde_json::Value;

/// Recognizes opaque Responses compaction checkpoints. Forward the item intact;
/// route commitment begins with ordinary generation.
pub(in crate::gateway) fn is_compaction_payload(
    event_payload: &Value,
    event_type: Option<&str>,
) -> bool {
    event_type.is_some_and(crate::protocol::is_compaction_checkpoint_type)
        || event_type.is_some_and(is_opaque_compaction_event)
        || matches!(
            event_type,
            Some("response.output_item.added" | "response.output_item.done")
        ) && event_payload
            .get("item")
            .and_then(|output_item| output_item.get("type"))
            .and_then(Value::as_str)
            .is_some_and(crate::protocol::is_compaction_checkpoint_type)
}

/// Classifies protocol output without guessing about future event names.
/// Callers that have already forwarded a frame should treat an unknown event
/// conservatively; this function is deliberately limited to confirmed output.
pub(in crate::gateway) fn has_semantic_output(
    event_payload: &Value,
    event_type: Option<&str>,
) -> bool {
    !is_compaction_payload(event_payload, event_type)
        && (has_output_delta(event_payload, event_type)
            || event_type == Some("response.output_item.done")
            || [
                event_payload.get("output"),
                event_payload.pointer("/response/output"),
            ]
            .into_iter()
            .filter_map(|output_value| output_value.and_then(Value::as_array))
            .flatten()
            .any(|output_item| {
                !output_item
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(crate::protocol::is_compaction_checkpoint_type)
            }))
}

/// Reported generation also forbids replay, but is not first-token timing evidence.
pub(in crate::gateway) fn has_generation_evidence(
    event_payload: &Value,
    event_type: Option<&str>,
) -> bool {
    has_semantic_output(event_payload, event_type)
        || crate::gateway::response::has_generated_tokens(event_payload)
        || crate::protocol::response_models::has_executed_fallback(event_payload)
        || event_type == Some("content_block_delta")
            && event_payload["delta"]["type"] == "signature_delta"
            && nonempty_string(&event_payload["delta"], "signature")
        || interactions_snapshot_has_output(event_payload)
        || matches!(
            event_payload.get("event_type").and_then(Value::as_str),
            Some("step.delta" | "content.delta")
        ) && matches!(
            event_payload.pointer("/delta/type").and_then(Value::as_str),
            Some("thought_signature")
        ) && nonempty_string(&event_payload["delta"], "signature")
}

pub(super) fn interactions_output_delta(payload: &Value, kind: &str) -> bool {
    match kind {
        "step.start" => interactions_step_has_output(&payload["step"]),
        "content.start" => interactions_step_has_output(&payload["content"]),
        "step.delta" | "content.delta" => {
            let delta = &payload["delta"];
            interactions_content_has_output(delta)
                || nonempty_string(delta, "arguments")
                || (delta["type"] == "function_call"
                    && ["id", "name"]
                        .into_iter()
                        .any(|field| nonempty_string(delta, field)))
                || interactions_content_has_output(&delta["content"])
        }
        _ => false,
    }
}

pub(super) fn interactions_snapshot_has_output(payload: &Value) -> bool {
    use crate::protocol::interactions::{output, resource};
    output(resource(payload))
        .and_then(Value::as_array)
        .is_some_and(|steps| steps.iter().any(interactions_step_has_output))
}

fn interactions_step_has_output(step: &Value) -> bool {
    match step.get("type").and_then(Value::as_str) {
        Some("model_output" | "thought") => ["content", "summary"].into_iter().any(|field| {
            step[field]
                .as_array()
                .is_some_and(|parts| parts.iter().any(interactions_content_has_output))
        }),
        Some("function_call") => nonempty_string(step, "id") && nonempty_string(step, "name"),
        // Any initiated provider tool is execution evidence, even if Relay
        // cannot translate its result to the client.
        Some(kind) if kind.ends_with("_call") => nonempty_string(step, "id"),
        _ => interactions_content_has_output(step),
    }
}

fn interactions_content_has_output(part: &Value) -> bool {
    ["text", "data", "uri"]
        .into_iter()
        .any(|field| nonempty_string(part, field))
}

fn nonempty_string(value: &Value, key: &str) -> bool {
    value
        .get(key)
        .and_then(Value::as_str)
        .is_some_and(|text| !text.is_empty())
}

/// Known lifecycle and compaction frames are safe to buffer while selecting a
/// route. Anything else is left to the caller's conservative fallback.
pub(in crate::gateway) fn is_known_non_output_event(
    event_payload: &Value,
    event_type: Option<&str>,
) -> bool {
    is_compaction_payload(event_payload, event_type)
        || matches!(
            event_type,
            Some(
                "response.created"
                    | "response.in_progress"
                    | "response.queued"
                    | "codex.rate_limits"
                    | "codex.response.metadata"
            )
        )
}

pub(in crate::gateway) fn has_output_delta(
    event_payload: &Value,
    event_type: Option<&str>,
) -> bool {
    if event_type
        .and_then(ResponsesDeltaKind::from_event_type)
        .is_some()
        && has_nonempty_string_delta(event_payload)
    {
        return true;
    }
    if event_type == Some("content_block_delta")
        && event_payload.get("delta").is_some_and(|delta| {
            ["text", "partial_json", "thinking"].into_iter().any(|key| {
                delta
                    .get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.is_empty())
            })
        })
    {
        return true;
    }
    if event_type == Some("content_block_start") {
        let block = &event_payload["content_block"];
        return match block["type"].as_str() {
            Some("text") => nonempty_string(block, "text"),
            Some("thinking") => nonempty_string(block, "thinking"),
            Some("redacted_thinking") => nonempty_string(block, "data"),
            Some("tool_use" | "server_tool_use") => {
                nonempty_string(block, "id") && nonempty_string(block, "name")
            }
            _ => false,
        };
    }
    if event_type == Some("response.output_item.added")
        && event_payload
            .get("item")
            .is_some_and(output_item_has_meaningful_tool_call)
    {
        return true;
    }
    event_payload
        .get("choices")
        .and_then(Value::as_array)
        .is_some_and(|choices| choices.iter().any(chat_choice_has_output_delta))
        || event_payload
            .get("candidates")
            .and_then(Value::as_array)
            .is_some_and(|candidates| candidates.iter().any(gemini_candidate_has_output_delta))
}

/// Detects the upstream's silent pre-output abort precisely enough for a safe
/// candidate retry. A missing or non-numeric token count is intentionally not
/// treated as empty: the response then remains owned by the selected route.
/// Covers both `response.incomplete` and `response.completed` terminals that
/// produced no output items and zero output tokens (e.g. Grok silent failures).
pub(in crate::gateway) fn is_empty_responses_terminal(
    response_payload: &Value,
    saw_output: bool,
    completed_output_items: usize,
) -> bool {
    let event_type = response_payload.get("type").and_then(Value::as_str);
    if !matches!(
        event_type,
        Some("response.incomplete" | "response.completed")
    ) || saw_output
        || completed_output_items > 0
    {
        return false;
    }
    // A documented limit/filter terminal is valid even without visible output.
    if response_payload
        .pointer("/response/status")
        .and_then(Value::as_str)
        == Some("incomplete")
        && matches!(
            response_payload
                .pointer("/response/incomplete_details/reason")
                .and_then(Value::as_str),
            Some("max_output_tokens" | "content_filter")
        )
    {
        return false;
    }
    if response_payload
        .pointer("/response/output")
        .and_then(Value::as_array)
        .is_some_and(|output_items| !output_items.is_empty())
    {
        return false;
    }
    response_payload
        .pointer("/response/usage/output_tokens")
        .and_then(Value::as_number)
        .is_some_and(|tokens| tokens.to_string() == "0")
}

fn output_item_has_meaningful_tool_call(output_item: &Value) -> bool {
    matches!(
        output_item.get("type").and_then(Value::as_str),
        Some("function_call" | "custom_tool_call" | "mcp_call" | "computer_call")
    ) && ["call_id", "id", "name"].into_iter().any(|field| {
        output_item
            .get(field)
            .and_then(Value::as_str)
            .is_some_and(|field_value| !field_value.is_empty())
    })
}

fn chat_choice_has_output_delta(choice: &Value) -> bool {
    let Some(delta) = choice.get("delta") else {
        return false;
    };
    ["content", "refusal"].into_iter().any(|key| {
        delta
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|text| !text.is_empty())
    }) || delta
        .get("function_call")
        .is_some_and(function_delta_has_output)
        || delta
            .get("tool_calls")
            .and_then(Value::as_array)
            .is_some_and(|calls| {
                calls.iter().any(|call| {
                    call.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|call_id| !call_id.is_empty())
                        || call.get("function").is_some_and(function_delta_has_output)
                })
            })
}

fn function_delta_has_output(function_delta: &Value) -> bool {
    ["name", "arguments"].into_iter().any(|key| {
        function_delta
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|text| !text.is_empty())
    })
}

pub(super) fn is_opaque_compaction_event(event_name: &str) -> bool {
    event_name.starts_with("response.compaction.")
}

fn gemini_candidate_has_output_delta(candidate_response: &Value) -> bool {
    candidate_response
        .pointer("/content/parts")
        .and_then(Value::as_array)
        .is_some_and(|parts| {
            parts.iter().any(|part| {
                part.get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.is_empty())
                    || part.get("functionCall").is_some()
                    || part
                        .pointer("/inlineData/data")
                        .and_then(Value::as_str)
                        .is_some_and(|inline_image_data| !inline_image_data.is_empty())
                    || part
                        .pointer("/fileData/fileUri")
                        .and_then(Value::as_str)
                        .is_some_and(|uri| !uri.is_empty())
                    || part
                        .pointer("/executableCode/code")
                        .and_then(Value::as_str)
                        .is_some_and(|code| !code.is_empty())
                    || part
                        .pointer("/codeExecutionResult/output")
                        .and_then(Value::as_str)
                        .is_some_and(|output_text| !output_text.is_empty())
            })
        })
}
