mod account;
pub(in crate::gateway) mod basis_points;
mod client;
pub(in crate::gateway) mod compatibility;
mod dispatch;
mod preparation;
pub(in crate::gateway) mod rejection;
mod repair;
mod request;
mod selection;
mod state;
mod transport_policy;

pub(super) use account::{AccountExecution, execute_account_endpoint};
pub(super) use client::execute_reserved_client_request;
pub(super) use client::{RoutedCompactionRequest, RoutedRequestIdentity};
pub(super) use client::{execute_client_request, execute_gemini_client_request};
pub(super) use repair::{AttemptRepairs, HistoryStream, settle_repaired_candidate};
pub(super) use request::ReservedCandidate;
pub(super) use selection::{CandidateRecovery, RecoveryWait};
pub(super) use state::ContinuationRecovery;

use super::errors::{
    AttemptFailure, PreservedUpstreamError, api_error_with_origin_and_category, cooldown_error,
};
use super::now_ms;
use super::request::response_tool_call_ids;
use super::response::response_id;
use crate::ErrorOrigin;
use crate::WireApi;
use crate::error_codes;
use crate::runtime::{AdmissionRoute, GatewayRuntime};
use crate::scheduler::rotation::SharedRequestBudget;
use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode};
use serde_json::Value;
use state::RetryState;

fn finish_exhausted_request(
    runtime: &GatewayRuntime,
    budget: &SharedRequestBudget,
    route: AdmissionRoute<'_>,
    retry: &RetryState,
    request_id: &str,
) -> Response<Body> {
    finish_request_failure(RequestFailureInput {
        runtime,
        budget,
        route,
        failure: AttemptFailure::after_exhausted_attempts(retry.window_expired, retry.last_failure),
        preserved: retry.last_preserved_upstream_error.as_ref(),
        failure_origin: retry.last_failure_origin,
        request_id,
    })
}

/// Apply cooldown and preserved provider-error rules to the selected failure.
pub(super) struct RequestFailureInput<'a> {
    pub(super) runtime: &'a GatewayRuntime,
    pub(super) budget: &'a SharedRequestBudget,
    pub(super) route: AdmissionRoute<'a>,
    pub(super) failure: AttemptFailure,
    pub(super) preserved: Option<&'a PreservedUpstreamError>,
    pub(super) failure_origin: ErrorOrigin,
    pub(super) request_id: &'a str,
}

pub(super) fn finish_request_failure(
    request_failure_input: RequestFailureInput<'_>,
) -> Response<Body> {
    let RequestFailureInput {
        runtime,
        budget,
        route,
        failure,
        preserved,
        failure_origin,
        request_id,
    } = request_failure_input;
    if failure.category == error_codes::UPSTREAM_RATE_LIMITED
        && let Some(due) = budget.repeated_tpm_not_before()
    {
        let mut response = attempt_error_response(failure, preserved, failure_origin, request_id);
        let delay = due.saturating_duration_since(tokio::time::Instant::now());
        let seconds = delay
            .as_secs()
            .saturating_add(u64::from(delay.subsec_nanos() > 0));
        extend_response_retry_after(&mut response, seconds.max(1));
        return response;
    }
    if failure.status == StatusCode::TOO_MANY_REQUESTS
        && super::errors::failure_category_requires_cooldown(failure.category)
        && let Some((retry_at, reason)) = runtime.all_applicable_cooldown(route, now_ms())
    {
        let mut response = cooldown_error(
            retry_at,
            Some(&failure),
            reason.is_rate_limit(),
            failure_origin,
        );
        apply_attempt_retry_headers(&mut response, &failure, failure_origin);
        return response;
    }
    attempt_error_response(failure, preserved, failure_origin, request_id)
}

/// Keep the safe upstream error only when it belongs to this exact failure.
/// Terminal JSON, stream bootstrap and exhausted retries share this policy.
pub(super) fn attempt_error_response(
    failure: AttemptFailure,
    preserved: Option<&PreservedUpstreamError>,
    failure_origin: ErrorOrigin,
    request_id: &str,
) -> Response<Body> {
    let mut response = if let Some(preserved) = preserved.filter(|preserved| {
        preserved.status == failure.status && preserved.category == failure.category
    }) {
        api_error_with_origin_and_category(
            preserved.status,
            &preserved.message,
            &preserved.code,
            preserved.category,
            failure_origin,
            Some(request_id),
        )
    } else {
        let code = match failure.category {
            error_codes::UPSTREAM_BODY => error_codes::UPSTREAM_ERROR,
            category => category,
        };
        api_error_with_origin_and_category(
            failure.status,
            failure.message,
            code,
            failure.category,
            failure_origin,
            Some(request_id),
        )
    };
    apply_attempt_retry_headers(&mut response, &failure, failure_origin);
    response
}

fn apply_attempt_retry_headers(
    response: &mut Response<Body>,
    failure: &AttemptFailure,
    origin: ErrorOrigin,
) {
    let hint = &failure.cooldown_hint;
    if let Some(retry_at_ms) = hint.client_retry_at_ms(
        failure.status == StatusCode::TOO_MANY_REQUESTS,
        origin == ErrorOrigin::Account,
    ) {
        let delay = retry_at_ms.saturating_sub(now_ms());
        extend_response_retry_after(response, delay.div_ceil(1_000));
    }
    super::response::attach_retry_advice(response, failure.downstream_retry_advice());
}

fn extend_response_retry_after(response: &mut Response<Body>, seconds: u64) {
    use axum::http::header::RETRY_AFTER;
    let headers = response.headers_mut();
    if headers
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok())
        .is_none_or(|current| current < seconds)
    {
        headers.insert(RETRY_AFTER, HeaderValue::from(seconds));
    }
}

/// Records affinity for one completed Responses body.
///
/// A native passthrough can keep the materialized turn. An adapted turn still
/// records the response and tool-call owners.
pub(super) fn bind_responses_turn(
    runtime: &GatewayRuntime,
    local_key_id: &str,
    route: &crate::runtime::ExecutorRoute,
    request: &Value,
    source_model: &str,
    response: &Value,
    capture_replay: bool,
) {
    if crate::protocol::completion::ResponseCompletion::for_protocol(WireApi::Responses, response)
        != crate::protocol::completion::ResponseCompletion::Completed
    {
        return;
    }
    let now = now_ms();
    if capture_replay {
        runtime.capture_native_responses_replay(
            local_key_id,
            &route.candidate_id,
            request,
            source_model,
            response,
            now,
        );
    }
    for call_id in response_tool_call_ids(response) {
        runtime.bind_tool_call_route_affinity(local_key_id, call_id, route, now);
    }
    runtime.bind_response_route_affinity(response_id(response), route, now);
}
