use super::super::{RejectionBody, normalized_error_text, text_has_any, upstream_error_text};
use crate::error_codes;
use axum::http::StatusCode;
use serde_json::Value;

pub(crate) fn recoverable_response_affinity_miss(
    status: StatusCode,
    has_previous_response_id: bool,
    previous_response_not_found: bool,
) -> bool {
    has_previous_response_id
        && previous_response_not_found
        && matches!(
            status,
            StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND | StatusCode::CONFLICT
        )
}

#[derive(Clone, Copy, Default)]
pub(in crate::gateway) struct ResponsesToolRejection {
    pub(in crate::gateway) links_rejected: bool,
    pub(in crate::gateway) invalid_output_call_id: bool,
}

impl ResponsesToolRejection {
    /// Match a provider validation error, never a mention in input, tool output
    /// or arbitrary diagnostic text. This is not permission to retry.
    pub(in crate::gateway) fn rejects_clock(payload: &Value) -> bool {
        let mut errors = ["/error", "/response/error", "/body/error"]
            .into_iter()
            .filter_map(|path| payload.pointer(path))
            .filter(|item| !item.is_null());
        let Some(error) = errors.next() else {
            return false;
        };
        errors.next().is_none()
            && (error["type"] == "invalid_request_error"
                || error["code"] == "invalid_request_error")
            && error["message"].as_str().is_some_and(|message| {
                let text = message.trim();
                text.strip_suffix('.')
                    .unwrap_or(text)
                    .eq_ignore_ascii_case("Unsupported tool type: clock")
            })
    }

    pub(in crate::gateway::errors) fn from_body(body: &RejectionBody<'_>) -> Self {
        if let Some(payload) = body.json() {
            // Buffered refusals check the bounded wire text for missing output.
            return Self::from_decoded(payload, |_| {
                responses_tool_call_is_missing_output(body.bytes())
            });
        }
        let text = normalized_error_text(body.bytes());
        Self {
            links_rejected: responses_call_id_is_missing_text(&text) || missing_output_text(&text),
            invalid_output_call_id: false,
        }
    }

    pub(in crate::gateway) fn from_event(payload: &Value) -> Self {
        Self::from_decoded(payload, missing_output_text)
    }

    fn from_decoded(payload: &Value, missing_output: impl FnOnce(&str) -> bool) -> Self {
        let text = upstream_error_text(payload);
        let invalid_output_call_id = text_has_any(
            &text,
            &[
                "invalid call_id for function_call_output",
                "invalid call id for function_call_output",
                "invalid_call_id_for_function_call_output",
                "invalid_function_call_output_call_id",
            ],
        );
        Self {
            links_rejected: invalid_output_call_id
                || missing_call_id_code(payload)
                || responses_call_id_is_missing_text(&text)
                || missing_output(&text),
            invalid_output_call_id,
        }
    }
}

fn missing_call_id_code(error_payload: &Value) -> bool {
    [
        "/code",
        "/error/code",
        "/body/error/code",
        "/response/error/code",
    ]
    .into_iter()
    .filter_map(|path| error_payload.pointer(path).and_then(Value::as_str))
    .map(str::trim)
    .any(|code| {
        [
            "missing_call_id",
            "call_id_required",
            "missing_required_call_id",
        ]
        .iter()
        .any(|expected| code.eq_ignore_ascii_case(expected))
    })
}

/// Matches an explicit missing field in normalized error text, not generic
/// invalid-call-id or arbitrary required-field errors.
pub(in crate::gateway::errors) fn responses_call_id_is_missing_text(text: &str) -> bool {
    if (!text.contains("call_id") && !text.contains("call id"))
        || text.contains("invalid call_id")
        || text.contains("invalid call id")
    {
        return false;
    }
    let normalized = text
        .chars()
        .map(|character| match character {
            '`' | '\'' | '"' | ':' | '.' | '-' | '/' => ' ',
            character => character,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    text_has_any(
        &normalized,
        &[
            "missing field call_id",
            "missing required field call_id",
            "missing required parameter call_id",
            "missing parameter call_id",
            "required field call_id",
            "required parameter call_id",
            "field call_id is required",
            "parameter call_id is required",
            "call_id is required",
            "call_id was required",
            "call_id is missing",
            "call_id was missing",
            "missing call_id",
            "call_id missing",
            "call_id must be provided",
            "call_id must be present",
            "call_id was not provided",
            "missing field call id",
            "missing required field call id",
            "missing required parameter call id",
            "missing parameter call id",
            "required field call id",
            "required parameter call id",
            "field call id is required",
            "parameter call id is required",
            "call id is required",
            "call id was required",
            "call id is missing",
            "call id was missing",
            "missing call id",
            "call id missing",
            "call id must be provided",
            "call id must be present",
            "call id was not provided",
        ],
    )
}

/// Detects the specific Responses rejection produced when imported history
/// contains a tool call without its matching output. The caller must still
/// prove that the request contains such an incomplete call before recovery.
pub(crate) fn responses_tool_call_is_missing_output(error_response_body: &[u8]) -> bool {
    missing_output_text(&normalized_error_text(error_response_body))
}

fn missing_output_text(text: &str) -> bool {
    text_has_any(
        text,
        &[
            "no tool output found for function call",
            "no tool output found for custom tool call",
            "no tool output found for apply patch call",
            "unanswered_function_call",
        ],
    )
}

/// Recognize the legacy Gateway invalid-request envelope.
#[cfg(test)]
pub(crate) fn zenith_gateway_invalid_request(error_response_body: &[u8]) -> bool {
    let Ok(error_payload) = serde_json::from_slice::<Value>(error_response_body) else {
        return false;
    };
    zenith_gateway_invalid_request_value(&error_payload)
}

pub(crate) fn zenith_gateway_invalid_request_value(error_payload: &Value) -> bool {
    const MESSAGE: &str =
        "Zenith AI request is invalid. Check the model, messages, tools, and parameters.";

    [
        "/error/message",
        "/response/error/message",
        "/body/error/message",
        "/message",
        "/response/message",
        "/body/message",
    ]
    .into_iter()
    .filter_map(|path| error_payload.pointer(path).and_then(Value::as_str))
    .any(|message| message.trim().eq_ignore_ascii_case(MESSAGE))
}

/// Item-ID validation signals, distinct from tool `call_id` rejections.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ResponsesItemId {
    FunctionCall,
    CustomToolCall,
    ToolSearchCall,
    Message,
}

impl ResponsesItemId {
    pub(crate) fn rejected_in(body: &[u8]) -> impl Iterator<Item = Self> {
        let text = normalized_error_text(body);
        [
            Self::FunctionCall,
            Self::CustomToolCall,
            Self::ToolSearchCall,
            Self::Message,
        ]
        .into_iter()
        .filter(move |item| item.is_rejected(&text))
    }

    fn is_rejected(self, text: &str) -> bool {
        let indexed_input_id = text.contains("input[") && text.contains(".id");
        match self {
            Self::FunctionCall => {
                text.contains("input") && text.contains("expected an id that begins with 'fc'")
            }
            Self::CustomToolCall => {
                text.contains("input")
                    && text.contains(".id")
                    && text_has_any(
                        text,
                        &[
                            "expected an id that begins with 'ctc'",
                            "expected an id that begins with 'ctc_'",
                            "expected an id that starts with 'ctc'",
                        ],
                    )
            }
            Self::ToolSearchCall => {
                indexed_input_id
                    && text_has_any(
                        text,
                        &[
                            "expected an id that begins with 'tsc'",
                            "expected an id that begins with 'tsc_'",
                            "expected an id that starts with 'tsc'",
                        ],
                    )
            }
            Self::Message => {
                (indexed_input_id && text.contains("expected an id that begins with 'msg'"))
                    // Stale message items can also be reported as missing text parts.
                    || (text.contains("text part msg_") && text.contains(" not found"))
            }
        }
    }
}

/// A client can deliberately switch models in a Responses conversation.  The
/// old upstream response is then unusable by the new route, but a normal text
/// continuation is still replayable without `previous_response_id`.  Never
/// apply this escape hatch to an orphaned tool output: without its matching
/// function-call item, sending it to another route would corrupt tool state.
pub(crate) fn recoverable_response_model_switch(
    status: StatusCode,
    category: &str,
    has_previous_response_id: bool,
    has_unpaired_tool_output: bool,
    error_response_body: &[u8],
) -> bool {
    if status != StatusCode::BAD_REQUEST || !has_previous_response_id || has_unpaired_tool_output {
        return false;
    }

    category == error_codes::UPSTREAM_TOOL_CALL_MISMATCH || {
        let text = normalized_error_text(error_response_body);
        (text.contains("previous_response_id")
            && text_has_any(&text, &["model", "mismatch", "switch"]))
            || (text.contains("previous response") && text_has_any(&text, &["model", "mismatch"]))
            || (text.contains("tool") && text_has_any(&text, &["model", "mismatch"]))
    }
}

/// A cache write is a route-local optimization. Providers use several
/// different error envelopes for rejecting cache-control/ephemeral writes;
/// treat only explicit cache-write wording as a retryable route failure.
pub(crate) fn prompt_cache_write_rejected(error_response_body: &[u8]) -> bool {
    let text = normalized_error_text(error_response_body);
    text.contains("cache")
        && text_has_any(
            &text,
            &[
                "write",
                "writ",
                "creation",
                "create",
                "cache_control",
                "cache-control",
                "ephemeral",
                "ttl",
            ],
        )
}

pub(crate) fn previous_response_not_found_value(error_payload: &Value) -> bool {
    [
        error_payload.pointer("/error/code"),
        error_payload.pointer("/error/type"),
        error_payload.pointer("/response/error/code"),
        error_payload.pointer("/response/error/type"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .any(|error_code| {
        error_code
            .trim()
            .eq_ignore_ascii_case("previous_response_not_found")
            || error_code
                .trim()
                .eq_ignore_ascii_case(error_codes::RESPONSE_CONTINUATION_UNAVAILABLE)
    }) || [
        error_payload.pointer("/error/message"),
        error_payload.pointer("/response/error/message"),
        error_payload.get("message"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .any(previous_response_not_found_message)
}

fn previous_response_not_found_message(message: &str) -> bool {
    let message = message.trim().trim_end_matches('.').to_ascii_lowercase();
    message == "previous response not found"
        || message == super::super::UNSTORED_PREVIOUS_RESPONSE_MESSAGE
        || (message.starts_with("previous response with id ") && message.ends_with(" not found"))
        || message.starts_with("no response found for previous_response_id ")
}
