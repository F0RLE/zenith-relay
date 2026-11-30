use super::super::compatibility::{RouteCompatibility, incompatible_routes};
use super::drive::{DriveAttemptInput, DrivenAttempt, drive_selected_attempt};
use super::prelude::*;
use super::recovery::request_has_previous_response_id;
use super::selection::{SelectionMiss, SelectionMissInput, handle_selection_miss};
use super::{HttpRequestContext, RequestExecution, RequestTurn};
use crate::gateway::response::attach_request_id;
use crate::runtime::AdmissionRoute;

pub(in crate::gateway::execution) async fn execute_request(
    context: RequestExecution,
) -> Response<Body> {
    let scope = context.runtime.track_request_usage_from(
        &context.request_id,
        &context.budget,
        context.started,
        context.ingress_timing,
    );
    let request_id = context.request_id.clone();
    let mut response = execute_request_inner(context).await;
    attach_request_id(&mut response, &request_id);
    let streaming = response.status().is_success()
        && crate::transport::has_event_stream_content_type(response.headers());
    scope.finish(response.status().as_u16(), streaming);
    response
}

async fn execute_request_inner(context: RequestExecution) -> Response<Body> {
    let started = Instant::now();
    let RequestExecution {
        started: request_started,
        ingress_timing,
        mut tool_policy,
        runtime,
        key,
        request,
        service_tier_policy,
        requested_model,
        resolved_model,
        stream,
        request_id,
        forwarded_headers,
        client_context_id,
        client_affinity_id,
        siwc_socket_context,
        mut state,
        client_wire_api,
        message_thread,
        responses_lite,
        allow_previous_response_reset,
        budget,
        transport,
        transport_fallback,
        mut reserved_candidate,
    } = context;
    let prompt_affinity_key = message_thread
        .as_ref()
        .is_none_or(|thread| thread.previous().is_none())
        .then(|| {
            runtime.prompt_affinity_key(
                &key.id,
                &resolved_model,
                request.get("prompt_cache_key").and_then(Value::as_str),
                client_affinity_id.as_deref(),
            )
        })
        .flatten();
    let mut turn = RequestTurn {
        request,
        request_id,
        requested_model,
        prompt_affinity_key,
    };
    let client = HttpRequestContext {
        key: &key,
        resolved_model: &resolved_model,
        wire_api: client_wire_api,
        transport,
        service_tier_policy: &service_tier_policy,
        client_context_id: &client_context_id,
    };
    loop {
        budget.retain_input_bytes(crate::gateway::request_body::retained_request_bytes(
            &turn.request,
        ));
        budget.configure_retry_window(
            runtime.route_recovery_window_ms(),
            runtime.route_recovery_enabled(),
        );
        if !budget.can_dispatch() {
            break;
        }
        if !state.continuation.repairs.quota_yield {
            state.continuation.repairs.quota_yield = true;
            if let Some(affinity_key) = state.continuation.response_affinity_key.clone()
                && runtime.automatic_response_owner_should_yield(
                    &key,
                    &affinity_key,
                    &resolved_model,
                    candidate_protocols(client_wire_api),
                    &state.retry.tried,
                    now_ms(),
                )
                && prepare_response_owner_change(
                    &runtime,
                    &key.id,
                    &mut turn.request,
                    &resolved_model,
                    state.continuation.requires_affinity_owner,
                    now_ms(),
                )
            {
                state.continuation.clear_materialized();
            }
        }
        // Recovery can deliberately remove an unusable opaque response id.
        // Derive continuation semantics from the request that will actually be
        // sent on this attempt, rather than from its original payload.
        let has_previous_response_id =
            request_has_previous_response_id(client_wire_api, &turn.request);
        // The gateway setting is live for every text protocol. Turning it off
        // wakes an already-waiting request on its next availability event.
        let retry_until_available = runtime.route_recovery_enabled();
        // Every pre-output retry (including SSE and transport failures) must
        // release a replayable request's optional tool affinity. Otherwise
        // selection stops at its already-tried owner despite healthy routes.
        // Opaque response references and unpaired tool outputs stay pinned.
        if !state.continuation.requires_affinity_owner
            && budget.retry_candidate_deadline().is_none()
            && state
                .retry
                .last_failure
                .as_ref()
                .is_some_and(|failure| failure_category_requires_cooldown(failure.category))
        {
            state.continuation.response_affinity_key = None;
        }
        let selection_started = runtime.diagnostics_enabled().then(Instant::now);
        let (mut incompatible, mut admitted, admission_error) =
            incompatible_routes(RouteCompatibility {
                runtime: &runtime,
                key: &key,
                model: &resolved_model,
                client: client_wire_api,
                request: &turn.request,
                message_thread: message_thread.as_ref(),
                stream,
                tier_policy: &service_tier_policy,
                now_ms: now_ms(),
            });
        if admission_error.is_some() {
            state.retry.last_adapter_error = admission_error;
        }
        if message_thread.is_some() && admitted.is_empty() && state.retry.last_failure.is_none() {
            break;
        }
        incompatible.extend(state.retry.preparation_exclusions.iter().cloned());
        let mut selection_exclusions = state.retry.tried.clone();
        selection_exclusions.extend(incompatible.iter().cloned());
        // Revalidate HTTP compatibility and identity, but keep the existing
        // reservation. Releasing it and selecting again advances rotation twice
        // and can silently move an HTTP-only account to another pool member.
        // The normal dispatch fence still checks live scope and lease revisions.
        let reserved = reserved_candidate.take().filter(|reserved| {
            reserved.local_key_id == key.id
                && reserved.model == resolved_model
                && !selection_exclusions.contains(&reserved.selection.candidate_id)
                && admitted.contains_key(&reserved.selection.candidate_id)
        });
        let selected = if let Some(reserved) = reserved {
            Some((reserved.selection, reserved.lease))
        } else {
            runtime
                .select_and_reserve_with_budget(
                    &key,
                    &resolved_model,
                    candidate_protocols(client_wire_api),
                    &selection_exclusions,
                    (
                        state.continuation.response_affinity_key.as_deref(),
                        turn.prompt_affinity_key.as_deref(),
                    ),
                    now_ms(),
                    &budget,
                )
                .await
        };
        let Some((selected, lease)) = selected else {
            state.continuation.release_repair_owner(&runtime);
            // A rejected alternative must not disable waiting for a compatible
            // owner. Keep permanent preparation exclusions, not tried/cooldown
            // members, out of the set that can recover.
            let has_compatible_route = admitted.keys().any(|id| !incompatible.contains(id));
            match handle_selection_miss(SelectionMissInput {
                recovery: CandidateRecovery {
                    runtime: &runtime,
                    key: &key,
                    resolved_model: &resolved_model,
                    protocols: candidate_protocols(client_wire_api),
                    operation: crate::scheduler::rotation::RotationOperation::Text,
                    exclusions: &incompatible,
                    budget: &budget,
                },
                client_wire_api,
                stream,
                request_json: &mut turn.request,
                state: &mut state,
                allow_previous_response_reset,
                has_previous_response_id,
                retry_until_available,
                has_compatible_route,
            })
            .await
            {
                SelectionMiss::Continue => continue,
                SelectionMiss::Stop {
                    retry_window_expired: expired,
                } => {
                    state.retry.window_expired = expired;
                    break;
                }
                SelectionMiss::AdapterError(error) => {
                    return client
                        .rejection(&turn, state.retry.attempt)
                        .respond_adapter(&runtime, error, started);
                }
                SelectionMiss::Respond(response) => return response,
            }
        };
        state.continuation.detach_repair_owner();
        let Some(mut route) = admitted.remove(&selected.candidate_id) else {
            state
                .retry
                .preparation_exclusions
                .insert(selected.candidate_id.clone());
            state.retry.tried.insert(selected.candidate_id.clone());
            drop(lease);
            continue;
        };
        if route.account_transport == crate::runtime::AccountTransport::Siwc {
            route.siwc_socket_context.clone_from(&siwc_socket_context);
        }
        if let Some(started) = selection_started {
            runtime.record_request_selection(&turn.request_id, started);
        }
        let driven = drive_selected_attempt(DriveAttemptInput {
            route,
            selected,
            lease,
            turn,
            client: &client,
            runtime: &runtime,
            budget: &budget,
            transport_fallback,
            stream,
            responses_lite: &responses_lite,
            tool_policy: &mut tool_policy,
            forwarded_headers: &forwarded_headers,
            state: &mut state,
            has_previous_response_id,
            allow_previous_response_reset,
        })
        .await;
        match driven {
            DrivenAttempt::Respond(response) => {
                state.continuation.release_repair_owner(&runtime);
                return response;
            }
            DrivenAttempt::Continue(next) => turn = next,
            DrivenAttempt::Break(next) => {
                state.continuation.release_repair_owner(&runtime);
                turn = next;
                break;
            }
        }
    }

    state.continuation.release_repair_owner(&runtime);

    if allow_previous_response_reset
        && request_has_previous_response_id(client_wire_api, &turn.request)
        && state.continuation.confirmed_response_missing
    {
        let RequestTurn {
            request: mut reset_request,
            request_id,
            requested_model,
            ..
        } = turn;
        if drop_materialized_previous_response_id(
            &runtime,
            &key.id,
            &mut reset_request,
            &resolved_model,
            now_ms(),
        ) {
            state.continuation.clear_materialized();
            state.continuation.confirmed_response_missing = false;
            state.retry.tried.clear();
            return Box::pin(execute_request(RequestExecution {
                started: request_started,
                ingress_timing,
                tool_policy,
                runtime,
                key,
                request: reset_request,
                service_tier_policy,
                requested_model,
                resolved_model,
                stream,
                request_id,
                forwarded_headers,
                client_context_id,
                client_affinity_id,
                siwc_socket_context,
                state,
                client_wire_api,
                message_thread,
                responses_lite,
                allow_previous_response_reset: false,
                budget,
                transport,
                transport_fallback,
                reserved_candidate: None,
            }))
            .await;
        }
        return api_error(
            StatusCode::CONFLICT,
            RESPONSE_CONTINUATION_UNAVAILABLE_MESSAGE,
            RESPONSE_CONTINUATION_UNAVAILABLE_CODE,
        );
    }

    if state.retry.last_failure.is_none()
        && let Some(error) = state.retry.last_adapter_error
    {
        return client
            .rejection(&turn, state.retry.attempt)
            .respond_adapter(&runtime, error, started);
    }
    if let Some(error) = crate::gateway::errors::admission_error(&budget) {
        return error;
    }
    let failure = AttemptFailure::after_exhausted_attempts(
        state.retry.window_expired,
        state.retry.last_failure,
    );
    finish_request_failure(RequestFailureInput {
        runtime: &runtime,
        budget: &budget,
        route: AdmissionRoute {
            key: &key,
            model: &resolved_model,
            protocols: candidate_protocols(client_wire_api),
            tried: &HashSet::new(),
            response_affinity: state.continuation.response_affinity_key.as_deref(),
            operation: crate::scheduler::rotation::RotationOperation::Text,
        },
        failure,
        preserved: state.retry.last_preserved_upstream_error.as_ref(),
        failure_origin: state.retry.last_failure_origin,
        request_id: &turn.request_id,
    })
}
