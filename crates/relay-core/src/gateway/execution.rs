mod account;
pub(in crate::gateway) mod basis_points;
mod client;
pub(in crate::gateway) mod compatibility;
mod dispatch;
pub(in crate::gateway) mod rejection;
mod repair;
mod request;
mod selection;
mod state;

pub(super) use account::{AccountExecution, execute_account_endpoint};
pub(super) use client::execute_reserved_client_request;
pub(super) use client::{RoutedCompactionRequest, RoutedRequestIdentity};
pub(super) use client::{execute_client_request, execute_gemini_client_request};
pub(super) use repair::{AttemptRepairs, HistoryStream, settle_repaired_candidate};
pub(super) use request::ReservedCandidate;
pub(super) use selection::CandidateRecovery;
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
use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode};
use serde_json::Value;

/// Keep an encrypted-history cleanup retry on the account that rejected the
/// foreign ciphertext. Provider history may not carry a Relay response id, so
/// create a request-scoped volatile binding for the one repair reservation.
pub(super) fn bind_encrypted_context_repair_owner(
    repairs: &mut AttemptRepairs,
    response_affinity_key: &mut Option<String>,
    requires_affinity_owner: &mut bool,
    runtime: &GatewayRuntime,
    request_id: &str,
    candidate_id: &str,
) {
    if response_affinity_key.is_some() || repairs.encrypted_context_repair_key.is_some() {
        return;
    }
    let repair_response_id = format!("relay-repair:{request_id}");
    if let Some(repair_affinity_key) = runtime.bind_volatile_response_affinity(
        Some(&repair_response_id),
        candidate_id,
        request_id,
        now_ms(),
    ) {
        *response_affinity_key = Some(repair_affinity_key.clone());
        *requires_affinity_owner = true;
        repairs.encrypted_context_repair_key = Some(repair_affinity_key);
    }
}

/// Drop the request-scoped encrypted-context binding after its reservation has
/// been selected or when no repair reservation can be made.
pub(super) fn release_encrypted_context_repair_owner(
    repairs: &mut AttemptRepairs,
    response_affinity_key: &mut Option<String>,
    requires_affinity_owner: &mut bool,
    runtime: &GatewayRuntime,
) {
    let Some(repair_affinity_key) = repairs.encrypted_context_repair_key.take() else {
        return;
    };
    if response_affinity_key.as_deref() == Some(repair_affinity_key.as_str()) {
        *response_affinity_key = None;
        *requires_affinity_owner = false;
    }
    runtime.invalidate_response_affinity(Some(&repair_affinity_key));
}

/// Remove the temporary binding from the next attempt's request state while
/// leaving it live long enough for the selected lease to validate ownership.
pub(super) fn detach_encrypted_context_repair_owner(
    repairs: &AttemptRepairs,
    response_affinity_key: &mut Option<String>,
    requires_affinity_owner: &mut bool,
) {
    if repairs
        .encrypted_context_repair_key
        .as_deref()
        .is_some_and(|key| response_affinity_key.as_deref() == Some(key))
    {
        *response_affinity_key = None;
        *requires_affinity_owner = false;
    }
}

/// Records the one allowed model-switch reset and drops the opaque continuation binding.
///
/// Usage, lease, and retry steps stay with the caller: ordinary requests and
/// account-only execution do not share those aftermaths.
pub(super) fn mark_model_switch_reset(
    attempted: &mut bool,
    response_affinity_key: &mut Option<String>,
    requires_affinity_owner: &mut bool,
) {
    *attempted = true;
    *response_affinity_key = None;
    *requires_affinity_owner = false;
}

/// Drops one opaque continuation after the caller has decided the reset is allowed.
///
/// The one-shot flag stays unchanged when the drop does not apply. Usage, lease,
/// and candidate retry remain with the caller.
fn reset_opaque_continuation(
    attempted: &mut bool,
    reset_allowed: bool,
    drop_previous: impl FnOnce() -> bool,
    response_affinity_key: &mut Option<String>,
    requires_affinity_owner: &mut bool,
) -> bool {
    if *attempted || !reset_allowed || !drop_previous() {
        return false;
    }
    mark_model_switch_reset(attempted, response_affinity_key, requires_affinity_owner);
    true
}

/// The one-shot state for dropping an opaque `previous_response_id`.
pub(super) struct ContinuationReset<'a> {
    pub(super) attempted: &'a mut bool,
    pub(super) response_affinity_key: &'a mut Option<String>,
    pub(super) requires_affinity_owner: &'a mut bool,
}

/// Restores a saved turn and forgets its opaque response id.
///
/// The caller decides whether that reset is allowed. Usage, lease, and candidate
/// retry stay with the caller. A failed restore does not consume the one-shot flag.
pub(super) fn reset_materialized_continuation(
    reset: &mut ContinuationReset<'_>,
    eligible: bool,
    runtime: &GatewayRuntime,
    local_key_id: &str,
    request: &mut Value,
    resolved_model: &str,
) -> bool {
    let now = now_ms();
    reset_opaque_continuation(
        reset.attempted,
        eligible,
        || {
            super::continuation::drop_materialized_previous_response_id(
                runtime,
                local_key_id,
                request,
                resolved_model,
                now,
            )
        },
        reset.response_affinity_key,
        reset.requires_affinity_owner,
    )
}

/// Materializes a provider response history after that same owner rejected its
/// opaque response id. Keep the owner binding for the repair retry: Manual
/// rotation must not turn an in-place history repair into an unrelated pool
/// hop. The binding is released normally if the owner is no longer routable.
pub(super) fn reset_materialized_continuation_for_owner_retry(
    attempted: &mut bool,
    _response_affinity_key: &mut Option<String>,
    requires_affinity_owner: &mut bool,
    runtime: &GatewayRuntime,
    local_key_id: &str,
    request: &mut Value,
    resolved_model: &str,
) -> bool {
    if *attempted {
        return false;
    }
    let now = now_ms();
    if !super::continuation::drop_materialized_previous_response_id(
        runtime,
        local_key_id,
        request,
        resolved_model,
        now,
    ) {
        return false;
    }
    *attempted = true;
    *requires_affinity_owner = false;
    // Keep the response-affinity key so the repair reservation remains on the
    // provider that owns the saved native replay. A later admission miss can
    // invalidate it and fall back when that owner is truly unavailable.
    true
}

/// Builds the final response after all pre-output route attempts are exhausted.
/// Account and ordinary client execution use the same cooldown and preserved
/// provider-error policy; keeping it here prevents the two retry loops from
/// drifting apart.
pub(super) struct RequestFailureInput<'a> {
    pub(super) runtime: &'a GatewayRuntime,
    pub(super) budget: &'a crate::scheduler::rotation::SharedRequestBudget,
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
