use super::super::super::continuation::{
    RESPONSE_CONTINUATION_UNAVAILABLE_CODE, RESPONSE_CONTINUATION_UNAVAILABLE_MESSAGE,
};
use super::super::super::errors::{
    AttemptFailure, RejectionBody, api_error, apply_failure_state, blocks_rejection_repair,
    can_retry_http_rejection, classify_route_rejection, is_deactivated_workspace_value,
    prompt_cache_write_rejected, recoverable_response_affinity_miss,
    recoverable_response_model_switch, settle_route_failure,
};
use super::super::super::now_ms;
use super::super::super::response::{emit_repair, emit_usage};
use super::super::rejection::{
    observe_upstream_rejection, proxy_route_rejection, record_retry_selection,
};
use super::super::state::{AttemptState, HistoryResetAffinity};
use super::super::{HistoryStream, settle_repaired_candidate};
use super::ReturnedAccountAttempt;
use crate::error_codes;
use crate::gateway::request::AccountEndpoint;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use serde_json::Value;

pub(super) enum AccountStatusFailure {
    Continue,
    Respond(Response<Body>),
}

pub(super) struct AccountStatusFailureInput<'a> {
    pub(super) response: ReturnedAccountAttempt<'a>,
    pub(super) unproven_authorization: bool,
    pub(super) request: &'a mut Value,
    pub(super) resolved_model: &'a str,
    pub(super) response_affinity_hit: bool,
    pub(super) has_previous_response_id: bool,
    pub(super) state: &'a mut AttemptState,
}

/// Classify one unsuccessful account response. Repairs continue the attempt
/// loop; a terminal upstream error leaves it.
pub(super) fn handle_account_status_failure(
    mut input: AccountStatusFailureInput<'_>,
    bytes: &[u8],
) -> AccountStatusFailure {
    let body = RejectionBody::new(bytes);
    let failure = classify_account_failure(&mut input, &body);
    if blocks_rejection_repair(failure.category) {
        let mut response = input.response;
        let state = settle_route_failure(
            response.runtime,
            response.lease,
            response.route,
            &failure,
            response.response_headers,
        );
        apply_failure_state(&mut response.event, state);
        emit_usage(response.runtime, response.event);
        return AccountStatusFailure::Respond(super::super::attempt_error_response(
            failure,
            input.state.retry.last_preserved_upstream_error.as_ref(),
            response.selected_error_origin,
            response.request_id,
        ));
    }
    if failure.execution.is_pre_execution()
        && (repair_account_body(&mut input, &body)
            || repair_account_history(&mut input, failure.category, bytes))
    {
        let response = input.response;
        emit_repair(response.runtime, response.event);
        input
            .state
            .retry
            .remember_failure(failure, response.selected_error_origin);
        return AccountStatusFailure::Continue;
    }
    settle_account_failure(input, failure, &body)
}

fn repair_account_body(
    input: &mut AccountStatusFailureInput<'_>,
    body: &RejectionBody<'_>,
) -> bool {
    if input
        .state
        .continuation
        .repair_http_identifiers(input.request, body, true)
    {
        settle_repaired_candidate(&mut input.state.retry.tried, input.response.lease);
        return true;
    }
    false
}

fn classify_account_failure(
    input: &mut AccountStatusFailureInput<'_>,
    body: &RejectionBody<'_>,
) -> AttemptFailure {
    let response = &mut input.response;
    let failure = classify_route_rejection(
        response.runtime,
        response.status,
        body,
        response.response_headers,
    )
    .with_rejection_veto(input.unproven_authorization);
    if response.status == StatusCode::PAYMENT_REQUIRED
        && response.route.account_id.is_some()
        && body
            .strict_json()
            .is_some_and(is_deactivated_workspace_value)
    {
        response
            .runtime
            .trip_chatgpt_team_breaker(&response.route.candidate_id, now_ms());
    }
    input.state.retry.last_preserved_upstream_error = observe_upstream_rejection(
        &mut response.event,
        body,
        &failure,
        response.response_headers,
    );
    failure
}

fn repair_account_history(
    input: &mut AccountStatusFailureInput<'_>,
    category: &str,
    bytes: &[u8],
) -> bool {
    let response = &input.response;
    let supports_responses_history = matches!(
        response.endpoint,
        AccountEndpoint::Compact | AccountEndpoint::Wake
    );
    let continuation = &mut input.state.continuation;
    if supports_responses_history
        && continuation.repair_encrypted_history(
            response.runtime,
            response.request_id,
            &response.route.candidate_id,
            input.request,
            category,
            bytes,
        )
    {
        settle_repaired_candidate(&mut input.state.retry.tried, response.lease);
        return true;
    }
    if input.has_previous_response_id
        && continuation.repairs.recover_stale_tool_history(
            response.runtime,
            response.local_key_id,
            input.request,
            input.resolved_model,
            bytes,
            HistoryStream::FromRequest,
        )
    {
        continuation.ownership.clear_materialized();
        settle_repaired_candidate(&mut input.state.retry.tried, response.lease);
        return true;
    }
    if !continuation.repairs.model_switch_reset
        && recoverable_response_model_switch(
            response.status,
            category,
            input.has_previous_response_id,
            continuation.ownership.has_unpaired_tool_output,
            bytes,
        )
        && continuation.reset_materialized_history(
            response.runtime,
            response.local_key_id,
            input.request,
            input.resolved_model,
            HistoryResetAffinity::Release,
        )
    {
        response.lease.settle_rotation_repair(now_ms());
        return true;
    }
    false
}

fn settle_account_failure(
    input: AccountStatusFailureInput<'_>,
    failure: AttemptFailure,
    body: &RejectionBody<'_>,
) -> AccountStatusFailure {
    let AccountStatusFailureInput {
        response:
            ReturnedAccountAttempt {
                status,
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
        retry,
        continuation,
    } = state;
    let not_sent = failure.execution.is_pre_execution();
    let bytes = body.bytes();
    let affinity_miss = not_sent
        && recoverable_response_affinity_miss(
            status,
            has_previous_response_id,
            body.previous_response_not_found(),
        );
    if affinity_miss {
        event.error_category = Some(error_codes::RESPONSE_AFFINITY_MISS.to_string());
        if continuation.reset_materialized_history(
            runtime,
            local_key_id,
            request,
            resolved_model,
            HistoryResetAffinity::PreferOwner,
        ) {
            settle_repaired_candidate(&mut retry.tried, lease);
            emit_repair(runtime, event);
            retry.remember_failure(failure, selected_error_origin);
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
    let cache_write_rejected = prompt_cache_write_rejected(bytes);
    if cache_write_rejected {
        runtime.reject_prompt_affinity(lease);
    }
    if (not_sent && lease.has_transient_retry())
        || can_retry_http_rejection(
            route.account_transport,
            status,
            &failure,
            has_previous_response_id,
            cache_write_rejected,
        )
    {
        continuation
            .ownership
            .release_failed_preference(response_affinity_hit, lease);
        apply_failure_state(&mut event, rejection_state);
        record_retry_selection(runtime, retry, event, failure, selected_error_origin);
        return AccountStatusFailure::Continue;
    }
    emit_usage(runtime, event);
    AccountStatusFailure::Respond(proxy_route_rejection(
        route,
        status,
        response_headers,
        bytes,
        &failure,
        request_id,
        client_headers,
    ))
}
