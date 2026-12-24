use serde_json::Value;
use std::time::Duration;

pub const RESPONSES_WEBSOCKET_LIFETIME: Duration = Duration::from_secs(3600);

pub fn responses_websocket_limit_event() -> Value {
    serde_json::json!({
        "type": "error",
        "status": 400,
        "error": {
            "type": "invalid_request_error",
            "code": crate::error_codes::WEBSOCKET_CONNECTION_LIMIT,
            "message": "Responses websocket connection limit reached (60 minutes). Create a new websocket connection to continue."
        }
    })
}

fn wire_name(event: &Value) -> Option<&str> {
    let name = event["type"].as_str().unwrap_or("error");
    // A JSON type can contain line breaks; an SSE event name cannot.
    (!name.contains(['\r', '\n'])).then_some(name)
}

pub(crate) fn append_sse(output: &mut Vec<u8>, event: &Value) {
    super::sse::append_json_event(output, wire_name(event), event);
}

pub(crate) enum NormalizedEventError {
    Size,
    Json,
}

/// Preserve the wire reader's limits when a Responses stage receives parsed events.
pub(crate) fn checked_normalized_event(
    event: Value,
    limit: usize,
) -> Result<Value, NormalizedEventError> {
    if !super::sse::json_event_fits(wire_name(&event), &event, limit) {
        return Err(NormalizedEventError::Size);
    }
    if can_use_parsed_event(&event, 64) {
        return Ok(event);
    }
    let wire = serde_json::to_vec(&event).map_err(|_| NormalizedEventError::Json)?;
    serde_json::from_slice(&wire).map_err(|_| NormalizedEventError::Json)
}

// This is a fast-path cutoff, not a second JSON nesting limit. A leading
// serde_json marker can also make an object decode as a different value.
fn can_use_parsed_event(value: &Value, remaining: u8) -> bool {
    if remaining == 0 {
        return false;
    }
    match value {
        Value::Array(items) => items
            .iter()
            .all(|item| can_use_parsed_event(item, remaining - 1)),
        Value::Object(fields) => {
            fields
                .keys()
                .next()
                .is_none_or(|key| !key.starts_with("$serde_json::private::"))
                && fields
                    .values()
                    .all(|item| can_use_parsed_event(item, remaining - 1))
        }
        _ => true,
    }
}

/// Responses string deltas that carry generation, including hosted tool output.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ResponsesDeltaKind {
    Text,
    Reasoning,
    ClientToolArguments,
    Other,
}

impl ResponsesDeltaKind {
    pub(crate) fn from_event_type(event_type: &str) -> Option<Self> {
        Some(match event_type {
            "response.output_text.delta" => Self::Text,
            "response.reasoning_text.delta" | "response.reasoning_summary_text.delta" => {
                Self::Reasoning
            }
            "response.function_call_arguments.delta" | "response.custom_tool_call_input.delta" => {
                Self::ClientToolArguments
            }
            "response.refusal.delta"
            | "response.mcp_call_arguments.delta"
            | "response.code_interpreter_call_code.delta" => Self::Other,
            _ => return None,
        })
    }
}

pub(crate) fn has_nonempty_string_delta(payload: &Value) -> bool {
    payload
        .get("delta")
        .and_then(Value::as_str)
        .is_some_and(|delta| !delta.is_empty())
}
