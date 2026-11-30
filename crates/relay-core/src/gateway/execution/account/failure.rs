use super::super::super::continuation::{
    RESPONSE_CONTINUATION_UNAVAILABLE_CODE, RESPONSE_CONTINUATION_UNAVAILABLE_MESSAGE,
};
use super::super::super::errors::{
    AttemptFailure, RejectionBody, api_error, apply_failure_state, blocks_rejection_repair,
    is_deactivated_workspace_value, previous_response_not_found, prompt_cache_write_rejected,
    recoverable_response_affinity_miss, recoverable_response_model_switch,
    responses_tool_call_links_rejected, retryable_route_failure, route_forbids_fallback,
    settle_route_failure,
};
use super::super::super::now_ms;
use super::super::super::response::{emit_repair, emit_usage, proxy_error_response};
use super::super::super::turn_state::relay_account_response_header;
use super::super::rejection::observe_upstream_rejection;
use super::super::state::{AttemptState, ContinuationState, RetryState};
use super::super::{
    ContinuationReset, HistoryStream, bind_encrypted_context_repair_owner,
    reset_materialized_continuation, reset_materialized_continuation_for_owner_retry,
    settle_repaired_candidate,
};
use super::ReturnedAccountAttempt;
use crate::error_codes;
use crate::gateway::request::AccountEndpoint;
use crate::scheduler::rotation::ExecutionCertainty;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use serde_json::Value;

pub(super) enum AccountStatusFailure {
    Continue,
    Respond(Response<Body>),
}

pub(super) struct AccountStatusFailureInput<'a> {
    pub(super) response: ReturnedAccountAttempt<'a>,
    pub(super) request: &'a mut Value,
    pub(super) resolved_model: &'a str,
    pub(super) response_affinity_hit: bool,
    pub(super) has_previous_response_id: bool,
    pub(super) state: &'a mut AttemptState,
}

struct ClassifiedAccountFailure {
    failure: AttemptFailure,
    cache_write_rejected: bool,
}

/// Classify one unsuccessful account response. Repairs continue the attempt
/// loop; a terminal upstream error leaves it.
pub(super) fn handle_account_status_failure(
    mut input: AccountStatusFailureInput<'_>,
) -> AccountStatusFailure {
    let classified = classify_account_failure(&mut input);
    if blocks_rejection_repair(classified.failure.category) {
        let mut response = input.response;
        let state = settle_route_failure(
            response.runtime,
            response.lease,
            response.route,
            &classified.failure,
            response.response_headers,
        );
        apply_failure_state(&mut response.event, state);
        emit_usage(response.runtime, response.event);
        return AccountStatusFailure::Respond(super::super::attempt_error_response(
            classified.failure,
            input.state.retry.last_preserved_upstream_error.as_ref(),
            response.selected_error_origin,
            response.request_id,
        ));
    }
    if classified.failure.execution.certainty == ExecutionCertainty::NotSent
        && (repair_account_body(&mut input)
            || repair_account_history(&mut input, classified.failure.category))
    {
        let response = input.response;
        emit_repair(response.runtime, response.event);
        input
            .state
            .retry
            .remember_failure(classified.failure, response.selected_error_origin);
        return AccountStatusFailure::Continue;
    }
    settle_account_failure(input, classified)
}

fn repair_account_body(input: &mut AccountStatusFailureInput<'_>) -> bool {
    let ContinuationState {
        repairs,
        has_unpaired_tool_output,
        requires_affinity_owner,
        ..
    } = &mut input.state.continuation;
    if repairs.repair_legacy_tool_links(
        input.request,
        || responses_tool_call_links_rejected(&input.response.bytes),
        has_unpaired_tool_output,
        requires_affinity_owner,
    ) || repairs.repair_item_ids(input.request, &input.response.bytes)
    {
        settle_repaired_candidate(&mut input.state.retry.tried, input.response.lease);
        return true;
    }
    false
}

fn classify_account_failure(input: &mut AccountStatusFailureInput<'_>) -> ClassifiedAccountFailure {
    let response = &mut input.response;
    let body = RejectionBody::new(&response.bytes);
    let mut failure =
        AttemptFailure::from_rejection(response.status, &body, Some(response.response_headers));
    super::super::super::errors::apply_degraded_route_policy(response.runtime, &mut failure);
    if response.status == StatusCode::PAYMENT_REQUIRED
        && response.route.account_id.is_some()
        && body.json().is_some_and(is_deactivated_workspace_value)
    {
        response
            .runtime
            .trip_chatgpt_team_breaker(&response.route.candidate_id, now_ms());
    }
    input.state.retry.last_preserved_upstream_error = observe_upstream_rejection(
        &mut response.event,
        &body,
        &failure,
        response.response_headers,
    );
    ClassifiedAccountFailure {
        cache_write_rejected: prompt_cache_write_rejected(&response.bytes),
        failure,
    }
}

fn repair_account_history(input: &mut AccountStatusFailureInput<'_>, category: &str) -> bool {
    let response = &input.response;
    let supports_responses_history = matches!(
        response.endpoint,
        AccountEndpoint::Compact | AccountEndpoint::Wake
    );
    let continuation = &mut input.state.continuation;
    if supports_responses_history
        && category == error_codes::UPSTREAM_ENCRYPTED_CONTENT_INVALID
        && continuation
            .repairs
            .repair_encrypted_context(input.request, &response.bytes)
    {
        bind_encrypted_context_repair_owner(
            &mut continuation.repairs,
            &mut continuation.response_affinity_key,
            &mut continuation.requires_affinity_owner,
            response.runtime,
            response.request_id,
            &response.route.candidate_id,
        );
        settle_repaired_candidate(&mut input.state.retry.tried, response.lease);
        return true;
    }
    if input.has_previous_response_id
        && continuation.repairs.recover_stale_tool_history(
            response.runtime,
            response.local_key_id,
            input.request,
            input.resolved_model,
            &response.bytes,
            HistoryStream::FromRequest,
        )
    {
        continuation.clear_materialized();
        settle_repaired_candidate(&mut input.state.retry.tried, response.lease);
        return true;
    }
    if !continuation.repairs.model_switch_reset
        && reset_materialized_continuation(
            &mut ContinuationReset {
                attempted: &mut continuation.repairs.model_switch_reset,
                response_affinity_key: &mut continuation.response_affinity_key,
                requires_affinity_owner: &mut continuation.requires_affinity_owner,
            },
            recoverable_response_model_switch(
                response.status,
                category,
                input.has_previous_response_id,
                continuation.has_unpaired_tool_output,
                &response.bytes,
            ),
            response.runtime,
            response.local_key_id,
            input.request,
            input.resolved_model,
        )
    {
        response.lease.settle_rotation_repair(now_ms());
        return true;
    }
    false
}

fn settle_account_failure(
    input: AccountStatusFailureInput<'_>,
    classified: ClassifiedAccountFailure,
) -> AccountStatusFailure {
    let AccountStatusFailureInput {
        response:
            ReturnedAccountAttempt {
                status,
                bytes,
                response_headers,
                runtime,
                lease,
                route,
                request_id,
                local_key_id,
                client_headers,
                selected_error_origin,
                mut event,
                ..
            },
        request,
        resolved_model,
        response_affinity_hit,
        has_previous_response_id,
        state,
        ..
    } = input;
    let AttemptState {
        retry:
            RetryState {
                tried,
                last_failure,
                last_failure_origin,
                ..
            },
        continuation:
            ContinuationState {
                repairs,
                requires_affinity_owner,
                response_affinity_key,
                ..
            },
    } = state;
    let failure = classified.failure;
    let not_sent = failure.execution.certainty == ExecutionCertainty::NotSent;
    let affinity_miss = not_sent
        && recoverable_response_affinity_miss(
            status,
            has_previous_response_id,
            previous_response_not_found(&bytes),
        );
    if affinity_miss {
        event.error_category = Some(error_codes::RESPONSE_AFFINITY_MISS.to_string());
        if reset_materialized_continuation_for_owner_retry(
            &mut repairs.model_switch_reset,
            response_affinity_key,
            requires_affinity_owner,
            runtime,
            local_key_id,
            request,
            resolved_model,
        ) {
            settle_repaired_candidate(tried, lease);
            emit_repair(runtime, event);
            *last_failure = Some(failure);
            *last_failure_origin = selected_error_origin;
            return AccountStatusFailure::Continue;
        }
        emit_usage(runtime, event);
        settle_route_failure(runtime, lease, route, &failure, response_headers);
        return AccountStatusFailure::Respond(api_error(
            StatusCode::CONFLICT,
            RESPONSE_CONTINUATION_UNAVAILABLE_MESSAGE,
            RESPONSE_CONTINUATION_UNAVAILABLE_CODE,
        ));
    }
    let rejection_state = settle_route_failure(runtime, lease, route, &failure, response_headers);
    if classified.cache_write_rejected {
        runtime.reject_prompt_affinity(lease);
    }
    if not_sent
        && (lease.has_transient_retry()
            || (classified.cache_write_rejected
                && !route_forbids_fallback(route, status, &failure))
            || retryable_route_failure(route, status, &failure, has_previous_response_id))
    {
        if response_affinity_hit && !*requires_affinity_owner && !lease.has_transient_retry() {
            *response_affinity_key = None;
        }
        apply_failure_state(&mut event, rejection_state);
        if let Some(routing) = event.routing.as_mut() {
            routing.attempt_outcome = Some(crate::AttemptOutcome::RetrySelection);
        }
        emit_usage(runtime, event);
        *last_failure = Some(failure);
        *last_failure_origin = selected_error_origin;
        return AccountStatusFailure::Continue;
    }
    emit_usage(runtime, event);
    let origin = selected_error_origin.for_category(failure.category);
    let mut error_response = proxy_error_response(
        status,
        response_headers,
        &bytes,
        origin,
        failure.category,
        Some(request_id),
        failure.downstream_retry_advice(),
    );
    if route.account_id.is_some() {
        relay_account_response_header(client_headers, response_headers, &mut error_response);
    }
    AccountStatusFailure::Respond(error_response)
}
