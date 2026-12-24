use super::failure::zenith_gateway_invalid_request_value;
use super::{RejectionBody, upstream_failure_message};
use crate::error_codes;
use crate::failure_policy::limits::{exhausted_balance, turn_rate_limited};
pub(in crate::gateway) use crate::failure_policy::limits::{google_retry_ms, limit_category};
pub(super) use crate::failure_policy::limits::{
    limit_code, primary_error_envelope, session_budget_exceeded,
};
use axum::http::{HeaderMap, StatusCode};
use serde_json::Value;

mod scoped;
mod service;
mod siwc;
mod terminal;
mod text;
pub(in crate::gateway) use service::event_service_category;
pub(super) use service::{legacy_event_category, relay_outcome};
pub(super) use siwc::error_code as siwc_error_code;
pub(super) use terminal::provider_request_terminal_category;
use text::classify_upstream_error_text;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::gateway) struct UpstreamErrorClassification {
    pub(in crate::gateway) category: &'static str,
    pub(in crate::gateway) message: &'static str,
}

impl UpstreamErrorClassification {
    fn new(category: &'static str) -> Self {
        Self {
            category,
            message: upstream_failure_message(category),
        }
    }
}

pub(super) fn error_envelope(payload: &Value) -> &Value {
    ["/error", "/response/error", "/body/error"]
        .into_iter()
        .find_map(|path| payload.pointer(path).filter(|error| !error.is_null()))
        .unwrap_or(payload)
}

/// Only the error envelope can veto a retry, never arbitrary nested content.
/// A positive suggestion is not evidence that execution was refused.
pub(super) fn retry_veto(payload: &Value) -> bool {
    [Some(payload), payload.get("body"), payload.get("response")]
        .into_iter()
        .flatten()
        .flat_map(|envelope| [Some(envelope), envelope.get("error")])
        .flatten()
        .any(|fields| {
            fields.get("retryable").and_then(Value::as_bool) == Some(false)
                || fields
                    .get("headers")
                    .and_then(Value::as_object)
                    .is_some_and(|headers| {
                        headers.iter().any(|(name, value)| {
                            name.eq_ignore_ascii_case("x-should-retry") && value == "false"
                        })
                    })
        })
}

pub(in crate::gateway) fn classify_upstream_error(
    status: StatusCode,
    response_body: Option<&[u8]>,
) -> UpstreamErrorClassification {
    classify_body(status, &RejectionBody::from_optional(response_body))
}

fn classify_body(status: StatusCode, body: &RejectionBody<'_>) -> UpstreamErrorClassification {
    // Prose, partial JSON and duplicate discriminators cannot prove that a
    // failed service rejected the request before execution.
    match body.strict_json() {
        Some(error_payload) => classify_upstream_error_value(status, error_payload),
        None if body.json().is_some()
            || status == StatusCode::PAYMENT_REQUIRED
            || status == StatusCode::TOO_MANY_REQUESTS
            || status.is_server_error()
            || matches!(status, StatusCode::REQUEST_TIMEOUT | StatusCode::CONFLICT) =>
        {
            classify_upstream_error_text(status, "")
        }
        None => {
            if status == StatusCode::FORBIDDEN
                && let Some(error_payload) = scoped::error_before_sse(body.bytes())
            {
                let classification = classify_upstream_error_value(status, &error_payload);
                if !requires_strict_scope_evidence(classification.category) {
                    return classification;
                }
                return classify_upstream_error_text(status, "");
            }
            classify_upstream_error_text(status, &normalized_error_text(body.bytes()))
        }
    }
}

fn requires_strict_scope_evidence(category: &str) -> bool {
    if error_codes::ProviderLimit::for_category(category).is_some() {
        return true;
    }
    matches!(
        category,
        error_codes::UPSTREAM_INVALID_WORKSPACE
            | error_codes::UPSTREAM_ACCESS_PROGRAM_INVALID
            | error_codes::UPSTREAM_ACCESS_PROGRAM_NOT_ENABLED
    )
}

fn representation_failure(payload: &Value) -> Option<UpstreamErrorClassification> {
    for path in ["", "/error", "/response/error", "/body/error"] {
        let Some(error) = payload.pointer(path) else {
            continue;
        };
        let kind = error.get("type").and_then(Value::as_str);
        let response_error = path == "/response/error"
            && payload["type"] == "response.failed"
            && payload["response"]["status"] == "failed"
            && error.get("type").is_none();
        let stream_error = !path.is_empty() && kind == Some(error_codes::STREAM_ERROR);
        let flat_error = path.is_empty() && kind == Some("error");
        let adapter_error = flat_error || !path.is_empty() && kind == Some("relay_adapter");
        let (category, message) = match error.get("code").and_then(Value::as_str) {
            Some(error_codes::STREAM_INVALID) if response_error || stream_error || flat_error => (
                error_codes::STREAM_INVALID,
                "Upstream stream could not be completed safely",
            ),
            Some(error_codes::STREAM_EVENT_TOO_LARGE) if response_error || stream_error => (
                error_codes::STREAM_EVENT_TOO_LARGE,
                "Upstream streaming event exceeded Relay's size limit",
            ),
            Some(error_codes::STREAM_INCOMPLETE) if response_error => (
                error_codes::STREAM_INCOMPLETE,
                "Upstream stream ended before response.completed",
            ),
            Some(error_codes::ADAPTER_UPSTREAM_RESPONSE_INVALID) if adapter_error => {
                let error = crate::AdapterError::upstream_response_invalid();
                (error.code(), error.message())
            }
            Some(error_codes::ADAPTER_UPSTREAM_STREAM_INVALID)
                if response_error || adapter_error =>
            {
                let error = crate::AdapterError::upstream_stream_invalid();
                (error.code(), error.message())
            }
            _ => continue,
        };
        return Some(UpstreamErrorClassification { category, message });
    }
    None
}

pub(in crate::gateway) fn classify_upstream_error_value(
    status: StatusCode,
    error_payload: &Value,
) -> UpstreamErrorClassification {
    if let Some(category) = relay_outcome(error_payload) {
        return UpstreamErrorClassification::new(category);
    }
    if status == StatusCode::CONFLICT
        && error_envelope(error_payload)["code"] == error_codes::RESPONSE_CONTINUATION_UNAVAILABLE
    {
        return UpstreamErrorClassification::new(error_codes::RESPONSE_AFFINITY_MISS);
    }
    if matches!(
        status,
        StatusCode::REQUEST_TIMEOUT | StatusCode::CONFLICT | StatusCode::GATEWAY_TIMEOUT
    ) {
        return classify_upstream_error_text(status, "");
    }
    if let Some(category) = provider_request_terminal_category(Some(status), error_payload) {
        return UpstreamErrorClassification::new(category);
    }
    if status == StatusCode::FORBIDDEN
        && selected_workspace_error_code(error_payload) == Some("invalid_workspace_selected")
    {
        return UpstreamErrorClassification::new(error_codes::UPSTREAM_INVALID_WORKSPACE);
    }
    if status == StatusCode::BAD_REQUEST && session_budget_exceeded(error_payload) {
        return UpstreamErrorClassification::new(error_codes::UPSTREAM_SESSION_BUDGET_EXCEEDED);
    }
    if let Some(category) = siwc::category(status, error_payload) {
        return UpstreamErrorClassification::new(category);
    }
    if status == StatusCode::TOO_MANY_REQUESTS {
        // A diagnostic or an echoed error cannot suspend a credential or change
        // the scope of an observed throttle.
        return UpstreamErrorClassification::new(
            limit_category(error_payload).unwrap_or(error_codes::UPSTREAM_RATE_LIMITED),
        );
    }
    // Keep known stream failures without letting their body override an HTTP refusal.
    if status == StatusCode::BAD_GATEWAY
        && let Some(classification) = representation_failure(error_payload)
    {
        return classification;
    }
    if status.is_server_error() {
        return service::server_failure(status, error_payload);
    }
    if status == StatusCode::PAYMENT_REQUIRED {
        // A billing refusal is not proof of depleted credit. Keep the more
        // specific balance diagnosis only for a provider discriminator.
        let error = primary_error_envelope(error_payload);
        let code = error
            .get("code")
            .filter(|code| !code.is_null())
            .or_else(|| error.get("type"))
            .and_then(Value::as_str);
        return UpstreamErrorClassification::new(match code {
            Some(code) if exhausted_balance(code) => error_codes::UPSTREAM_INSUFFICIENT_BALANCE,
            Some("account_deactivated" | "account_disabled" | "deactivated_workspace") => {
                error_codes::UPSTREAM_ACCOUNT_DISABLED
            }
            None if is_deactivated_workspace_value(error_payload) => {
                error_codes::UPSTREAM_ACCOUNT_DISABLED
            }
            _ => error_codes::UPSTREAM_BILLING_ERROR,
        });
    }
    if turn_rate_limited(error_payload) {
        return UpstreamErrorClassification::new(error_codes::UPSTREAM_TURN_RATE_LIMITED);
    }
    if zenith_gateway_invalid_request_value(error_payload) {
        return UpstreamErrorClassification::new(error_codes::UPSTREAM_INVALID_REQUEST);
    }
    let classification = classify_upstream_error_text(status, &upstream_error_text(error_payload));
    if let Some(category) =
        scoped::capacity_category(status, error_payload, classification.category)
    {
        return UpstreamErrorClassification::new(category);
    }
    // Narrow compatibility evidence may refine a generic refusal, never hide
    // an explicit account, workspace, quota or policy discriminator.
    if matches!(
        classification.category,
        error_codes::UPSTREAM_STATUS
            | error_codes::UPSTREAM_FORBIDDEN
            | error_codes::UPSTREAM_ERROR
            | error_codes::UPSTREAM_EDGE_CHALLENGE
    ) && let Some(category) = scoped::forbidden_category(status, error_payload)
    {
        return UpstreamErrorClassification::new(category);
    }
    classification
}

pub(in crate::gateway) fn classify_rejection(
    status: StatusCode,
    body: &RejectionBody<'_>,
    headers: Option<&HeaderMap>,
) -> UpstreamErrorClassification {
    use base64::Engine;
    let classification = classify_body(status, body);
    let Some(headers) = headers else {
        return classification;
    };
    if status != StatusCode::FORBIDDEN || headers.get_all("x-error-json").iter().count() != 1 {
        return classification;
    }
    if !body.bytes().is_empty() {
        let Some(value) = body.strict_json() else {
            return classification;
        };
        // An explicit body discriminator owns the refusal, including unknown codes.
        if selected_workspace_error_code(value).is_some() {
            return classification;
        }
    }
    let invalid_workspace = headers
        .get("x-error-json")
        .filter(|value| value.as_bytes().len() <= 8_192)
        .and_then(|value| {
            base64::engine::general_purpose::STANDARD
                .decode(value.as_bytes())
                .ok()
        })
        .and_then(|bytes| {
            std::str::from_utf8(&bytes)
                .ok()
                .and_then(|body| crate::strict_json::parse(body).ok())
        })
        .is_some_and(|value| {
            value.pointer("/error/code").and_then(Value::as_str)
                == Some("invalid_workspace_selected")
        });
    if invalid_workspace {
        UpstreamErrorClassification {
            category: error_codes::UPSTREAM_INVALID_WORKSPACE,
            message: upstream_failure_message(error_codes::UPSTREAM_INVALID_WORKSPACE),
        }
    } else {
        classification
    }
}

pub(super) fn selected_workspace_error_code(error_payload: &Value) -> Option<&str> {
    ["/detail/code", "/error/code"]
        .into_iter()
        .find_map(|path| error_payload.pointer(path).and_then(Value::as_str))
}

pub(crate) fn is_deactivated_workspace_value(error_payload: &Value) -> bool {
    [
        "/detail/code",
        "/error/code",
        "/body/error/code",
        "/response/error/code",
    ]
    .into_iter()
    .filter_map(|path| error_payload.pointer(path).and_then(Value::as_str))
    .any(|code| code.eq_ignore_ascii_case("deactivated_workspace"))
}

#[cfg(test)]
pub(super) fn is_deactivated_workspace(response_body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(response_body)
        .ok()
        .is_some_and(|error_payload| is_deactivated_workspace_value(&error_payload))
}

pub(super) fn upstream_error_text(error_payload: &Value) -> String {
    const PATHS: &[&str] = &[
        "/code",
        "/type",
        "/message",
        "/msg",
        "/err",
        "/error_msg",
        "/detail",
        "/error_code",
        "/error",
        "/error/code",
        "/error/type",
        "/error/message",
        "/error/detail",
        "/error/details/error_code",
        "/error/status",
        "/detail/code",
        "/detail/type",
        "/detail/message",
        "/body/code",
        "/body/type",
        "/body/message",
        "/body/error",
        "/body/error/code",
        "/body/error/type",
        "/body/error/message",
        "/response/code",
        "/response/type",
        "/response/message",
        "/response/error",
        "/response/error/code",
        "/response/error/type",
        "/response/error/message",
        "/response/incomplete_details/reason",
        "/header/message",
    ];
    let mut text = String::new();
    for error_text in PATHS
        .iter()
        .filter_map(|path| error_payload.pointer(path).and_then(Value::as_str))
    {
        if !text.is_empty() {
            text.push(' ');
        }
        text.extend(
            error_text
                .chars()
                .take(4_096)
                .map(|character| character.to_ascii_lowercase()),
        );
    }
    text
}

pub(super) fn normalized_error_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .take(4_096)
        .map(|character| character.to_ascii_lowercase())
        .collect()
}

pub(super) fn text_has_any(text: &str, markers: &[&str]) -> bool {
    markers.iter().any(|marker| text.contains(marker))
}
