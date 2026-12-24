use super::now_ms;
use crate::error_codes;
use crate::failure_policy::limits::MAX_RATE_LIMIT_RETRY_HINT_MS;
use crate::runtime::{
    AccountTransport, AuthorizedRequestError, ExecutorPrepareError, ExecutorRoute,
};
use crate::scheduler::{CooldownReason, CooldownRequest};
pub(super) use crate::transport::read_error_body;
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
mod event;
mod failure;
mod native;
mod rejection;
mod response;

const UNSTORED_PREVIOUS_RESPONSE_MESSAGE: &str =
    "previous_response_id is not supported: this service does not retain past responses";

#[cfg(test)]
use classify::is_deactivated_workspace;
pub(crate) use classify::is_deactivated_workspace_value;
pub(super) use classify::{
    classify_rejection, classify_upstream_error, classify_upstream_error_value,
    event_service_category, google_retry_ms, limit_category,
};
use classify::{normalized_error_text, text_has_any, upstream_error_text};
pub(in crate::gateway) use rejection::RejectionBody;

pub(super) use cooldown::{
    CooldownInput, RateLimitBodyHint, apply_failure_state, current_failure_state, failure_cooldown,
    rate_limit_body_hint_value, settle_attempt_failure, settle_classified_failure,
    settle_image_capability_failure, settle_route_failure,
};
pub(super) use event::{EventEvidence, UpstreamEvent, resolved_event_failure_status};
pub(super) use native::native_request_id;

#[cfg(test)]
use crate::failure_policy::failure_category_affects_account_state;
pub(super) use crate::failure_policy::{
    blocks_rejection_repair, failure_category_is_request_terminal,
    failure_category_requires_cooldown,
};
pub(in crate::gateway) use failure::ResponsesToolRejection;
pub(super) use failure::{
    ResponsesItemId, prompt_cache_write_rejected, recoverable_response_affinity_miss,
    recoverable_response_model_switch, responses_tool_call_is_missing_output, retryable_failure,
};

#[cfg(test)]
use failure::{retryable_status, zenith_gateway_invalid_request};

pub(super) use response::{
    api_error, api_error_code, api_error_type, api_error_with_origin,
    api_error_with_origin_and_category, api_error_with_parameter, cooldown_error,
    prefix_error_body, prefix_error_value,
};

pub(super) const TRANSIENT_COOLDOWN_MS: u64 = 60_000;
/// An unclassified 403 (WAF, edge or transient refusal) benches the account
/// briefly instead of for the full mandatory refusal window.
pub(super) const TRANSIENT_FORBIDDEN_COOLDOWN_MS: u64 = 5 * 60_000;

/// Waiting is only useful for an unavailable route, never for a request or
/// credential that must be changed before another generation is possible.
pub(super) fn retryable_recovery_wait(
    status: StatusCode,
    category: &'static str,
    has_previous_response_id: bool,
) -> bool {
    retryable_failure(status, category, has_previous_response_id)
        && !error_codes::is_billing_or_provider_limit(category)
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

/// A cache-write or image-capability refusal can change selection, but cannot
/// bypass execution evidence or the transport rules for the actual wire status.
pub(super) fn can_retry_http_rejection(
    transport: AccountTransport,
    wire_status: StatusCode,
    failure: &AttemptFailure,
    has_previous_response_id: bool,
    route_feature_rejected: bool,
) -> bool {
    failure.execution.is_pre_execution()
        && !transport_forbids_fallback(transport, wire_status, failure)
        && !blocks_rejection_repair(failure.category)
        && (route_feature_rejected
            || retryable_failure(wire_status, failure.category, has_previous_response_id))
}

pub(super) fn retryable_route_status(
    route: &ExecutorRoute,
    status: StatusCode,
    has_previous_response_id: bool,
) -> bool {
    let failure = AttemptFailure::status_with_body(status, None);
    can_retry_http_rejection(
        route.account_transport,
        status,
        &failure,
        has_previous_response_id,
        false,
    )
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

/// Marks an error body constructed by Relay itself. Native protocol handlers
/// use this marker to normalize only local errors without rewriting an
/// upstream provider's already-native error envelope.
#[derive(Clone, Copy, Debug)]
pub(super) struct LocalGatewayError(pub(super) Option<&'static str>);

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
    pub(super) parameter: Option<String>,
}

#[cfg(test)]
pub(super) fn preserved_upstream_error(
    failure: &AttemptFailure,
    response_body: &[u8],
) -> Option<PreservedUpstreamError> {
    preserved_error_details(
        failure.status,
        failure.category,
        &crate::usage::UpstreamErrorDetails::from_response_body(None, response_body),
    )
}

/// Preserves only the bounded, redacted error envelope across retries and bridges.
pub(super) fn preserved_error_details(
    status: StatusCode,
    category: &'static str,
    details: &crate::usage::UpstreamErrorDetails,
) -> Option<PreservedUpstreamError> {
    if error_codes::ProviderLimit::for_category(category).is_some()
        || matches!(
            category,
            error_codes::RELAY_OUTCOME_PENDING | error_codes::RELAY_UPSTREAM_FAILED
        )
    {
        return Some(PreservedUpstreamError {
            status,
            category,
            code: api_error_code(category).to_owned(),
            message: response::message_with_request_id(
                upstream_failure_message(category),
                details.request_id.as_deref(),
            ),
            error_type: None,
            parameter: None,
        });
    }
    let message = response::message_with_request_id(
        details.message.as_deref()?,
        details.request_id.as_deref(),
    );
    Some(PreservedUpstreamError {
        status,
        category,
        code: details
            .code
            .clone()
            .unwrap_or_else(|| api_error_code(category).to_string()),
        message,
        error_type: details.error_type.clone(),
        parameter: details.parameter.clone(),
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

#[cfg(test)]
mod tests;
