use super::now_ms;
use crate::error_codes;
use crate::runtime::{
    AccountTransport, AuthorizedRequestError, ExecutorPrepareError, ExecutorRoute,
};
use crate::scheduler::rotation::ExecutionCertainty;
use crate::scheduler::{CooldownReason, CooldownRequest};
use crate::{GatewayRuntime, UsageEvent};
use axum::Json;
use axum::body::Body;
use axum::http::header::RETRY_AFTER;
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode};
use axum::response::IntoResponse;
use serde_json::{Value, json};
use std::time::SystemTime;

mod classify;
mod cooldown;
mod failure;
mod rejection;
mod response;

const UNSTORED_PREVIOUS_RESPONSE_MESSAGE: &str =
    "previous_response_id is not supported: this service does not retain past responses";

#[cfg(test)]
use classify::is_deactivated_workspace;
pub(crate) use classify::is_deactivated_workspace_value;
pub(super) use classify::{
    classify_rejection, classify_upstream_error, classify_upstream_error_value,
};
use classify::{normalized_error_text, text_has_any, upstream_error_text};
pub(in crate::gateway) use rejection::RejectionBody;

pub(super) use cooldown::{
    CooldownInput, RateLimitBodyHint, apply_failure_state, current_failure_state, failure_cooldown,
    rate_limit_body_hint_value, settle_attempt_failure, settle_classified_failure,
    settle_image_capability_failure, settle_route_failure,
};

pub(crate) use failure::failure_category_affects_account_state;
pub(super) use failure::{
    ResponsesItemId, blocks_rejection_repair, failure_category_is_request_terminal,
    failure_category_requires_cooldown, previous_response_not_found,
    previous_response_not_found_value, previous_response_requires_websocket,
    prompt_cache_write_rejected, recoverable_response_affinity_miss,
    recoverable_response_model_switch, responses_function_call_output_has_invalid_call_id,
    responses_function_call_output_has_invalid_call_id_value,
    responses_tool_call_is_missing_output, responses_tool_call_links_rejected,
    responses_tool_call_links_rejected_value, retryable_failure,
};

#[cfg(test)]
use failure::{responses_call_id_is_missing, retryable_status, zenith_gateway_invalid_request};

pub(super) use response::{
    api_error, api_error_code, api_error_type, api_error_with_origin_and_category,
    api_error_with_parameter, cooldown_error, prefix_error_body, prefix_error_value,
};

pub(super) const TRANSIENT_COOLDOWN_MS: u64 = 60_000;

/// Waiting is only useful for an unavailable route, never for a request or
/// credential that must be changed before another generation is possible.
pub(super) fn retryable_recovery_wait(
    status: StatusCode,
    category: &'static str,
    has_previous_response_id: bool,
) -> bool {
    retryable_failure(status, category, has_previous_response_id)
        && !matches!(
            category,
            error_codes::UPSTREAM_UNAUTHORIZED
                | error_codes::UPSTREAM_ACCOUNT_VERIFICATION_REQUIRED
                | error_codes::UPSTREAM_ACCOUNT_DISABLED
                | error_codes::UPSTREAM_USAGE_NOT_INCLUDED
                | error_codes::UPSTREAM_REGION_UNSUPPORTED
                | error_codes::UPSTREAM_MODEL_NOT_FOUND
                | error_codes::UPSTREAM_MODEL_UNSUPPORTED
                | error_codes::UPSTREAM_FORBIDDEN
                | error_codes::UPSTREAM_CONTENT_POLICY
                | error_codes::UPSTREAM_INVALID_REQUEST
                | error_codes::UPSTREAM_CANDIDATE_REJECTED
        )
}

/// Basis Points returns credential and permission refusals without replaying
/// the generation. Token recovery happens before a subsequent client request.
/// SIWC permits quota fallback only; callers still require proven non-execution.
pub(super) fn transport_forbids_fallback(
    transport: AccountTransport,
    status: StatusCode,
    failure: &AttemptFailure,
) -> bool {
    match transport {
        AccountTransport::NativeResponses => false,
        AccountTransport::Siwc => {
            status != StatusCode::TOO_MANY_REQUESTS
                || failure.category != error_codes::UPSTREAM_QUOTA_EXHAUSTED
                || !failure.cooldown_hint.siwc_usage_limit
        }
        AccountTransport::ExcelBasisPoints => {
            matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
                || failure.category == error_codes::UPSTREAM_MODEL_UNAVAILABLE
        }
    }
}

pub(crate) fn basis_points_transport_rejected(status: u16, category: Option<&str>) -> bool {
    if status == 401 && category == Some(error_codes::UPSTREAM_UNAUTHORIZED) {
        // The token authority expires only the rejected bearer and preserves
        // its refresh token. Generation telemetry must not turn this into a
        // hard reauthentication state that prevents next-request recovery.
        return true;
    }
    // An explicit credential or account failure applies to the connection,
    // even when Basis Points returns it as an access or rate-limit refusal.
    if matches!(
        category,
        Some(
            error_codes::UPSTREAM_UNAUTHORIZED
                | error_codes::UPSTREAM_ACCOUNT_DISABLED
                | error_codes::UPSTREAM_ACCOUNT_VERIFICATION_REQUIRED
                | error_codes::UPSTREAM_REFRESH_TOKEN_REUSED
                | error_codes::UPSTREAM_REGION_UNSUPPORTED
        )
    ) {
        return false;
    }
    matches!(status, 403 | 429) || category == Some(error_codes::UPSTREAM_MODEL_UNAVAILABLE)
}

pub(super) fn retryable_route_failure(
    route: &ExecutorRoute,
    status: StatusCode,
    failure: &AttemptFailure,
    has_previous_response_id: bool,
) -> bool {
    !transport_forbids_fallback(route.account_transport, status, failure)
        && retryable_failure(status, failure.category, has_previous_response_id)
}

/// A cache-write refusal can change selection, but cannot bypass the transport
/// or execution gate. The transport gate uses the provider's actual HTTP status.
pub(super) fn can_retry_http_rejection(
    transport: AccountTransport,
    wire_status: StatusCode,
    failure: &AttemptFailure,
    has_previous_response_id: bool,
    cache_write_rejected: bool,
) -> bool {
    failure.execution.certainty == ExecutionCertainty::NotSent
        && !transport_forbids_fallback(transport, wire_status, failure)
        && (cache_write_rejected
            || retryable_failure(wire_status, failure.category, has_previous_response_id))
}

pub(super) fn retryable_route_status(
    route: &ExecutorRoute,
    status: StatusCode,
    has_previous_response_id: bool,
) -> bool {
    let failure = AttemptFailure::status_with_body(status, None);
    retryable_route_failure(route, status, &failure, has_previous_response_id)
}

pub(super) fn admission_failure(
    reason: crate::scheduler::rotation::AdmissionStopReason,
) -> (&'static str, &'static str) {
    use crate::scheduler::rotation::AdmissionStopReason;
    match reason {
        AdmissionStopReason::QueueFull => (
            error_codes::ADMISSION_QUEUE_FULL,
            "Relay admission queue is full",
        ),
        AdmissionStopReason::WaitExpired => (
            error_codes::ADMISSION_WAIT_EXPIRED,
            "Relay request admission wait expired",
        ),
    }
}

pub(super) fn admission_error(
    budget: &crate::scheduler::rotation::SharedRequestBudget,
) -> Option<Response<Body>> {
    let (code, message) = admission_failure(budget.admission_stop_reason()?);
    Some(api_error(StatusCode::SERVICE_UNAVAILABLE, message, code))
}

const MAX_RATE_LIMIT_COOLDOWN_MS: u64 = 30 * 60_000;

const MAX_RATE_LIMIT_RETRY_HINT_MS: u64 = 7 * 24 * 60 * 60_000;

/// Marks an error body constructed by Relay itself. Native protocol handlers
/// use this marker to normalize only local errors without rewriting an
/// upstream provider's already-native error envelope.
#[derive(Clone, Copy, Debug)]
pub(super) struct LocalGatewayError;

#[derive(Clone, Copy)]
pub(super) struct AttemptFailure {
    pub(super) execution: crate::scheduler::rotation::ExecutionObservation,
    pub(super) status: StatusCode,
    pub(super) category: &'static str,
    pub(super) message: &'static str,
    pub(super) cooldown_hint: RateLimitBodyHint,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PreservedUpstreamError {
    pub(super) status: StatusCode,
    pub(super) category: &'static str,
    pub(super) code: String,
    pub(super) message: String,
    pub(super) error_type: Option<String>,
}

#[cfg(test)]
pub(super) fn preserved_upstream_error(
    failure: &AttemptFailure,
    response_body: &[u8],
) -> Option<PreservedUpstreamError> {
    preserved_error_details(
        failure,
        &crate::usage::UpstreamErrorDetails::from_response_body(None, response_body),
    )
}

pub(super) fn preserved_upstream_error_value(
    failure: &AttemptFailure,
    error_payload: &Value,
) -> Option<PreservedUpstreamError> {
    preserved_error_details(
        failure,
        &crate::usage::UpstreamErrorDetails::from_value(None, error_payload),
    )
}

/// Preserves only the bounded, redacted error envelope across retries and bridges.
pub(super) fn preserved_error_details(
    failure: &AttemptFailure,
    details: &crate::usage::UpstreamErrorDetails,
) -> Option<PreservedUpstreamError> {
    let message = response::message_with_request_id(
        details.message.as_deref()?,
        details.request_id.as_deref(),
    );
    Some(PreservedUpstreamError {
        status: failure.status,
        category: failure.category,
        code: details
            .code
            .clone()
            .unwrap_or_else(|| api_error_code(failure.category).to_string()),
        message,
        error_type: details.error_type.clone(),
    })
}

#[derive(Clone, Debug)]
pub(super) struct FailureState {
    pub(super) cooldown_scope: Option<String>,
    pub(super) retry_at_ms: Option<u64>,
    pub(super) consecutive_failures: u32,
    pub(super) provider_backoff: Option<crate::scheduler::ProviderBackoff>,
}

pub(super) fn upstream_failure_message(category: &str) -> &'static str {
    error_codes::upstream_message(category)
}

pub(super) fn apply_degraded_route_policy(runtime: &GatewayRuntime, failure: &mut AttemptFailure) {
    (failure.status, failure.category, failure.message) =
        effective_upstream_failure(runtime, failure.status, failure.category, failure.message);
}

pub(super) fn classify_route_rejection(
    runtime: &GatewayRuntime,
    status: StatusCode,
    body: &RejectionBody<'_>,
    headers: &HeaderMap,
) -> AttemptFailure {
    let mut failure = AttemptFailure::from_rejection(status, body, Some(headers));
    apply_degraded_route_policy(runtime, &mut failure);
    failure
}

pub(super) fn effective_upstream_failure(
    runtime: &GatewayRuntime,
    status: StatusCode,
    category: &'static str,
    message: &'static str,
) -> (StatusCode, &'static str, &'static str) {
    let effective = runtime.effective_upstream_category(category);
    if effective == category {
        (status, category, message)
    } else {
        (
            canonical_upstream_status(status, effective),
            effective,
            upstream_failure_message(effective),
        )
    }
}

pub(super) fn upstream_failure_status(category: &str) -> StatusCode {
    StatusCode::from_u16(error_codes::upstream_status(category)).unwrap_or(StatusCode::BAD_GATEWAY)
}

pub(super) fn canonical_upstream_status(status: StatusCode, category: &str) -> StatusCode {
    if category == error_codes::UPSTREAM_STATUS
        || status == StatusCode::FORBIDDEN
            && matches!(
                category,
                error_codes::UPSTREAM_CONTENT_POLICY | error_codes::UPSTREAM_MODEL_UNAVAILABLE
            )
    {
        status
    } else {
        upstream_failure_status(category)
    }
}
pub(super) fn upstream_status_from_value(error_payload: &Value) -> Option<StatusCode> {
    [
        "/status",
        "/status_code",
        "/error/status",
        "/error/status_code",
        "/body/status",
        "/body/status_code",
        "/body/error/status",
        "/body/error/status_code",
        "/response/status",
        "/response/status_code",
        "/response/error/status",
        "/response/error/status_code",
    ]
    .into_iter()
    .filter_map(|path| error_payload.pointer(path))
    .find_map(|status_value| {
        status_value
            .as_u64()
            .or_else(|| {
                status_value
                    .as_str()
                    .and_then(|status| status.trim().parse().ok())
            })
            .and_then(|status| u16::try_from(status).ok())
            .filter(|status| *status > 0)
            .and_then(|status| StatusCode::from_u16(status).ok())
    })
    .or_else(|| {
        let error = error_payload.get("error")?;
        let status = if error_payload.get("event_type").and_then(Value::as_str) == Some("error") {
            crate::protocol::interactions::error_status(error.get("code")?.as_str()?)?
        } else {
            // Google RPC REST errors carry the HTTP status as a numeric code.
            let kind = error.get("status")?.as_str()?;
            if kind.is_empty()
                || !kind
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte == b'_')
            {
                return None;
            }
            u16::try_from(error.get("code")?.as_u64()?).ok()?
        };
        StatusCode::from_u16(status).ok()
    })
}

pub(super) fn upstream_event_failure_category(
    event_type: Option<&str>,
    event_payload: &Value,
) -> Option<&'static str> {
    let event_type = if ["/error", "/response/error", "/body/error"]
        .iter()
        .any(|path| {
            event_payload
                .pointer(path)
                .is_some_and(|error| !error.is_null())
        }) {
        Some("error")
    } else {
        event_type
    };
    match event_type {
        Some("response.completed" | "response.done") => {
            match event_payload
                .pointer("/response/status")
                .and_then(Value::as_str)
            {
                Some("failed" | "cancelled" | "canceled") => Some(error_codes::UPSTREAM_TERMINAL),
                Some("incomplete") => Some(error_codes::RESPONSE_INCOMPLETE),
                Some("completed") | None => None,
                Some(_) => Some(error_codes::STREAM_INVALID),
            }
        }
        Some("response.incomplete") => Some(error_codes::RESPONSE_INCOMPLETE),
        Some("response.cancelled" | "response.canceled") => Some(error_codes::UPSTREAM_CANCELLED),
        Some("response.failed" | "error") => {
            if let Some(category) = classify::provider_request_terminal_category(
                upstream_status_from_value(event_payload),
                event_payload,
            ) {
                return Some(category);
            }
            let classification = classify_upstream_error_value(
                upstream_status_from_value(event_payload).unwrap_or_else(|| {
                    if classify::session_budget_exceeded(event_payload) {
                        StatusCode::BAD_REQUEST
                    } else {
                        StatusCode::BAD_GATEWAY
                    }
                }),
                event_payload,
            );
            Some(
                if classification.category == error_codes::UPSTREAM_BAD_GATEWAY
                    && upstream_status_from_value(event_payload).is_none()
                    && classify_upstream_error_value(StatusCode::BAD_REQUEST, event_payload)
                        .category
                        == error_codes::UPSTREAM_CONTEXT_TOO_LARGE
                {
                    error_codes::UPSTREAM_CONTEXT_TOO_LARGE
                } else if classification.category == error_codes::UPSTREAM_BAD_GATEWAY
                    && upstream_status_from_value(event_payload).is_none()
                {
                    error_codes::UPSTREAM_TERMINAL
                } else {
                    classification.category
                },
            )
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
