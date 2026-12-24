use axum::http::StatusCode;
use serde_json::{Value, json};

pub(crate) fn messages_error(status: u16, message: &str, code: Option<&str>) -> Value {
    let kind = match status {
        401 => "authentication_error",
        402 => "billing_error",
        403 => "permission_error",
        404 => "not_found_error",
        409 => "conflict_error",
        413 => "request_too_large",
        429 => "rate_limit_error",
        408 | 504 => "timeout_error",
        529 => "overloaded_error",
        500..=599 => "api_error",
        _ => "invalid_request_error",
    };
    let mut error = json!({"type":kind,"message":message});
    if let Some(code) = code {
        error["details"] = json!({"error_code":code});
    }
    json!({"type":"error","error":error})
}

pub fn messages_http_error(
    status: u16,
    message: &str,
    code: Option<&str>,
    request_id: &str,
) -> Value {
    let mut body = messages_error(status, message, code);
    body["request_id"] = request_id.into();
    body
}

pub fn gemini_error(status: u16, message: &str) -> Value {
    let kind = match status {
        401 => "UNAUTHENTICATED",
        402 | 429 => "RESOURCE_EXHAUSTED",
        403 => "PERMISSION_DENIED",
        404 => "NOT_FOUND",
        409 => "ABORTED",
        408 | 504 => "DEADLINE_EXCEEDED",
        400..=498 => "INVALID_ARGUMENT",
        499 => "CANCELLED",
        501 => "UNIMPLEMENTED",
        502 | 503 | 529 => "UNAVAILABLE",
        _ => "INTERNAL",
    };
    json!({"error":{"code":status,"message":message,"status":kind}})
}

pub(crate) fn interactions_error(status: StatusCode, code: Option<&str>, message: &str) -> Value {
    let code = match (status.as_u16(), code) {
        (400, Some(code @ ("failed_precondition" | "parameter_unknown"))) => code,
        (400, _) => "invalid_request",
        (401, _) => "authentication",
        (402, _) => "payment_required",
        (403, _) => "permission_denied",
        (404, Some("model_not_found")) => "model_not_found",
        (404, _) => "not_found",
        (409, Some("already_exists")) => "already_exists",
        (409, _) => "aborted",
        (416, _) => "out_of_range",
        (429, Some("insufficient_quota")) => "quota_exceeded",
        (429, Some(code)) if crate::error_codes::ProviderLimit::from_code(code).is_some() => {
            "quota_exceeded"
        }
        (429, Some("rate_limit_exceeded")) => "rate_limit_exceeded",
        (429, _) => "too_many_requests",
        (499, _) => "cancelled",
        (500, _) => "api_error",
        (501, _) => "unimplemented",
        (503, _) => "service_unavailable",
        (408 | 504, _) => "deadline_exceeded",
        _ => {
            let code = status.canonical_reason().map_or_else(
                || "api_error".into(),
                |reason| reason.to_ascii_lowercase().replace([' ', '-'], "_"),
            );
            return json!({"error":{"code":code,"message":message}});
        }
    };
    json!({"error":{"code":code,"message":message}})
}

pub(crate) fn interactions_stream_error(
    status: StatusCode,
    code: Option<&str>,
    message: &str,
) -> Value {
    let mut payload = interactions_error(status, code, message);
    payload["event_type"] = "error".into();
    payload
}
