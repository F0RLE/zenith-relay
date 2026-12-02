use super::super::super::rejection::{
    adapter_error_response, proxy_route_rejection, record_retry_selection,
};
use super::super::prelude::*;
use super::super::recovery::replay_native_on_selected_route;
use super::{CollectedRejection, FailureStep, RejectionCarry};
use crate::gateway::errors::blocks_rejection_repair;

pub(super) fn requires_immediate_settlement(rejection: &CollectedRejection<'_>) -> bool {
    let route = rejection.route;
    let failure = &rejection.failure;
    (route.account_transport == AccountTransport::Siwc
        && transport_forbids_fallback(route.account_transport, failure.status, failure))
        || blocks_rejection_repair(failure.category)
}

pub(super) fn settle_collected_rejection(
    CollectedRejection {
        status,
        response_headers,
        runtime,
        lease,
        route,
        request_id,
        local_key_id,
        carry:
            RejectionCarry {
                client_wire_api,
                request,
                adapter_is_passthrough,
                has_previous_response_id,
                state,
                stream,
                response_affinity_hit,
                selected_error_origin,
                forwarded_headers,
                ..
            },
        mut event,
        bytes,
        failure,
    }: CollectedRejection<'_>,
    immediate: bool,
) -> FailureStep {
    let retry = &mut state.retry;
    let continuation = &mut state.continuation;
    let rejection_state = settle_route_failure(runtime, lease, route, &failure, response_headers);
    if lease.has_transient_retry() {
        apply_failure_state(&mut event, rejection_state);
        record_retry_selection(runtime, retry, event, failure, selected_error_origin);
        return FailureStep::Continue;
    }
    if immediate {
        apply_failure_state(&mut event, rejection_state);
        emit_usage(runtime, event);
        if route.account_transport == AccountTransport::Siwc {
            // Keep the provider's native direct-admission error envelope.
            let mut response = crate::gateway::response::proxy_response(
                status,
                response_headers,
                Body::from(bytes),
            );
            crate::gateway::response::attach_retry_advice(
                &mut response,
                failure.downstream_retry_advice(),
            );
            return FailureStep::Respond(response);
        }
        return FailureStep::Respond(attempt_error_response(
            failure,
            retry.last_preserved_upstream_error.as_ref(),
            selected_error_origin,
            request_id,
        ));
    }
    let cache_write_rejected = prompt_cache_write_rejected(&bytes);
    let response_missing = previous_response_not_found(&bytes);
    let affinity_miss =
        recoverable_response_affinity_miss(status, has_previous_response_id, response_missing);
    // A Responses continuation normally has to stay on the creator
    // of `previous_response_id`.  When that owner is temporarily
    // unavailable, use the volatile native replay captured from the
    // successful turn before selecting another candidate.  This is
    // the safe hand-off path: the new candidate receives the
    // materialized conversation, never a foreign opaque response id.
    if client_wire_api == WireApi::Responses
        && failure.execution.certainty == ExecutionCertainty::NotSent
        && adapter_is_passthrough
        && has_previous_response_id
        && response_affinity_hit
        && continuation.ownership.requires_owner
        && !continuation.repairs.native_replay
        && (retryable_route_failure(route, status, &failure, has_previous_response_id)
            || affinity_miss)
    {
        match replay_native_on_selected_route(
            runtime,
            local_key_id,
            request,
            route,
            stream,
            &mut continuation.repairs.native_replay,
        ) {
            Ok(true) => {
                continuation.ownership.retain_materialized_owner();
                if response_missing {
                    // The owner is healthy but has lost its opaque
                    // response id. It can safely accept the
                    // materialized conversation on the next attempt.
                    retry.tried.remove(&route.candidate_id);
                    lease.allow_rotation_repair();
                    event.error_category = Some(error_codes::RESPONSE_AFFINITY_MISS.to_string());
                } else {
                    apply_failure_state(&mut event, rejection_state);
                }
                // A retryable transport/availability failure leaves
                // the owner in `tried`: replay has materialized the
                // conversation specifically so the next attempt can
                // be handed to a different slot.
                emit_repair(runtime, event);
                retry.remember_failure(failure, selected_error_origin);
                return FailureStep::Continue;
            }
            Ok(false) => {}
            Err(error) => {
                return FailureStep::Respond(adapter_error_response(error, Some(request_id)));
            }
        }
    }
    if cache_write_rejected {
        runtime.reject_prompt_affinity(lease);
    }
    if (affinity_miss && failure.execution.certainty == ExecutionCertainty::NotSent)
        || can_retry_http_rejection(
            route.account_transport,
            status,
            &failure,
            has_previous_response_id,
            cache_write_rejected,
        )
    {
        if affinity_miss {
            continuation.confirmed_response_missing = true;
            runtime.invalidate_response_affinity(continuation.ownership.affinity_key.as_deref());
            event.error_category = Some(error_codes::RESPONSE_AFFINITY_MISS.to_string());
        } else {
            apply_failure_state(&mut event, rejection_state);
        }
        record_retry_selection(runtime, retry, event, failure, selected_error_origin);
        return if affinity_miss && response_affinity_hit {
            FailureStep::Break
        } else {
            FailureStep::Continue
        };
    }
    emit_usage(runtime, event);
    if !adapter_is_passthrough {
        return FailureStep::Respond(attempt_error_response(
            failure,
            retry.last_preserved_upstream_error.as_ref(),
            selected_error_origin,
            request_id,
        ));
    }
    FailureStep::Respond(proxy_route_rejection(
        route,
        status,
        response_headers,
        &bytes,
        &failure,
        request_id,
        forwarded_headers,
    ))
}
