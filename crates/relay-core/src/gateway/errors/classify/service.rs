use super::*;
use crate::failure_policy::limits::admission_category;

/// Hosted keeps the service code in `message` only on the two native wires
/// whose code field is absent (Messages) or numeric (GenerateContent).
pub(in crate::gateway::errors) fn relay_outcome(payload: &Value) -> Option<&'static str> {
    let error = error_envelope(payload);
    let code = match error.get("code") {
        None if error["type"] == "api_error" => error["message"].as_str(),
        Some(code) if code == 503 && error["status"] == "UNAVAILABLE" => error["message"].as_str(),
        Some(code) => code.as_str(),
        None => None,
    };
    match code? {
        error_codes::RELAY_OUTCOME_PENDING => Some(error_codes::RELAY_OUTCOME_PENDING),
        error_codes::RELAY_UPSTREAM_FAILED => Some(error_codes::RELAY_UPSTREAM_FAILED),
        _ => None,
    }
}

/// A stream may report a failure without a separate HTTP status.
pub(in crate::gateway) fn event_service_category(payload: &Value) -> Option<&'static str> {
    if let Some(category) = relay_outcome(payload) {
        return Some(category);
    }
    let error = error_envelope(payload);
    let code = error.get("code").filter(|code| !code.is_null());
    match code.or_else(|| error.get("type"))?.as_str()? {
        "billing_error" | "payment_required" => Some(error_codes::UPSTREAM_BILLING_ERROR),
        code if exhausted_balance(code) => Some(error_codes::UPSTREAM_INSUFFICIENT_BALANCE),
        "timeout_error" | "gateway_timeout" | "deadline_exceeded" => {
            Some(error_codes::UPSTREAM_GATEWAY_TIMEOUT)
        }
        "request_timeout" => Some(error_codes::UPSTREAM_REQUEST_TIMEOUT),
        "conflict_error" | "conflict" => Some(error_codes::UPSTREAM_CONFLICT),
        "service_unavailable" => Some(error_codes::UPSTREAM_UNAVAILABLE),
        "bad_gateway" => Some(error_codes::UPSTREAM_BAD_GATEWAY),
        "api_error" | "server_error" | "internal_server_error" => {
            Some(error_codes::UPSTREAM_SERVER_ERROR)
        }
        "usage_not_included" => Some(error_codes::UPSTREAM_USAGE_NOT_INCLUDED),
        "invalid_api_key" | "authentication_error" | "token_invalidated" | "token_expired" => {
            Some(error_codes::UPSTREAM_UNAUTHORIZED)
        }
        "permission_error" | "permission_denied" => Some(error_codes::UPSTREAM_FORBIDDEN),
        "tool_call_not_found" => Some(error_codes::UPSTREAM_TOOL_CALL_MISMATCH),
        _ => None,
    }
}

/// Only for events without a failure status or a more specific discriminator.
/// A real 5xx must never inherit permission to repair history from its prose.
pub(in crate::gateway::errors) fn legacy_event_category(payload: &Value) -> &'static str {
    let error = error_envelope(payload);
    let code = error.get("code").filter(|code| !code.is_null());
    let kind = error.get("type").and_then(Value::as_str);
    match code.or_else(|| error.get("type")).and_then(Value::as_str) {
        Some(
            "session_blocked_by_cyber_policy"
            | "session_blocked_by_bio_policy"
            | "content_policy_violation"
            | "content_filter"
            | "policy_violation"
            | "safety_violation"
            | "content_moderation_failed",
        ) => return error_codes::UPSTREAM_CONTENT_POLICY,
        Some("invalid_request_error" | "invalid_request") => {
            if super::super::failure::previous_response_not_found_value(error) {
                return error_codes::UPSTREAM_PREVIOUS_RESPONSE_NOT_FOUND;
            }
            let text = upstream_error_text(error);
            return match classify_upstream_error_text(StatusCode::BAD_REQUEST, &text).category {
                category @ (error_codes::UPSTREAM_TOOL_CALL_MISMATCH
                | error_codes::UPSTREAM_CONTEXT_TOO_LARGE
                | error_codes::UPSTREAM_UNSUPPORTED_REQUEST
                | error_codes::UPSTREAM_ENCRYPTED_CONTENT_INVALID
                | error_codes::UPSTREAM_INSTRUCTIONS_REQUIRED) => category,
                _ => error_codes::UPSTREAM_INVALID_REQUEST,
            };
        }
        Some("validation_error" | "invalid_argument" | "INVALID_ARGUMENT" | "invalid_prompt") => {
            return error_codes::UPSTREAM_INVALID_REQUEST;
        }
        _ if matches!(kind, Some("invalid_request_error" | "invalid_request")) => {
            return error_codes::UPSTREAM_INVALID_REQUEST;
        }
        _ if code.is_some() || !matches!(kind, None | Some("error")) => {
            return error_codes::UPSTREAM_TERMINAL;
        }
        _ => {}
    }
    let message = error["message"]
        .as_str()
        .filter(|text| text.len() <= 4096)
        .unwrap_or_default()
        .trim();
    if message.eq_ignore_ascii_case("Too many requests") {
        return error_codes::UPSTREAM_RATE_LIMITED;
    }
    text::legacy_input_category(&message.to_ascii_lowercase())
        .unwrap_or(error_codes::UPSTREAM_TERMINAL)
}

/// Only a primary admission discriminator can turn a 5xx into a rejection.
/// Never scan its explanation for a reason to replay or penalize a credential.
pub(super) fn server_failure(status: StatusCode, payload: &Value) -> UpstreamErrorClassification {
    let code = super::limit_code(error_envelope(payload));
    if let Some(category) = code.and_then(admission_category) {
        return UpstreamErrorClassification::new(category);
    }
    let category = match code {
        // Messages can report its processing timeout as a 500 before
        // streaming starts. Native passthrough still keeps the HTTP status.
        Some("timeout_error" | "gateway_timeout" | "deadline_exceeded")
            if status == StatusCode::INTERNAL_SERVER_ERROR =>
        {
            error_codes::UPSTREAM_GATEWAY_TIMEOUT
        }
        Some("model_disabled") => error_codes::UPSTREAM_CANDIDATE_REJECTED,
        Some(error_codes::UPSTREAM_ROUTE_DEGRADED) if status == StatusCode::BAD_GATEWAY => {
            error_codes::UPSTREAM_ROUTE_DEGRADED
        }
        Some("model_not_available") => error_codes::UPSTREAM_MODEL_UNAVAILABLE,
        Some("model_not_found") => error_codes::UPSTREAM_MODEL_NOT_FOUND,
        Some("previous_response_not_found" | "invalid_previous_response_id") => {
            error_codes::UPSTREAM_PREVIOUS_RESPONSE_NOT_FOUND
        }
        _ if zenith_gateway_invalid_request_value(payload) => error_codes::UPSTREAM_INVALID_REQUEST,
        _ => return classify_upstream_error_text(status, ""),
    };
    UpstreamErrorClassification::new(category)
}
