use super::super::rejection::{record_retry_selection, reject_adapter_attempt};
use super::super::state::AttemptState;
use super::prelude::*;
use crate::gateway::errors::current_failure_state;
use crate::gateway::response::{BufferedResponseTiming, UpstreamBodyFailure};
use crate::runtime::ExecutorRoute;

pub(super) enum BodyDelivery<'a> {
    Buffered {
        source_model: &'a str,
        timing: &'a BufferedResponseTiming,
    },
    Streaming {
        adapter_is_passthrough: bool,
        resolved_model: &'a str,
    },
}

pub(super) struct BodyRecovery<'a> {
    pub(super) runtime: &'a GatewayRuntime,
    pub(super) lease: &'a CandidateLease,
    pub(super) route: &'a ExecutorRoute,
    pub(super) response_headers: &'a HeaderMap,
    pub(super) status: StatusCode,
    pub(super) request_id: &'a str,
    pub(super) local_key_id: &'a str,
    pub(super) request: &'a mut Value,
    pub(super) state: &'a mut AttemptState,
    pub(super) client_wire_api: WireApi,
    pub(super) stream: bool,
    pub(super) has_previous_response_id: bool,
    pub(super) response_affinity_hit: bool,
    pub(super) selected_error_origin: ErrorOrigin,
}

impl BodyRecovery<'_> {
    /// Handle an upstream body failure before the client receives output.
    /// `None` continues selection within the same request budget.
    pub(super) fn recover(
        self,
        upstream: UpstreamBodyFailure,
        delivery: BodyDelivery<'_>,
        usage: impl FnOnce(u16, Option<String>) -> UsageEvent,
    ) -> Option<Response<Body>> {
        let Self {
            runtime,
            lease,
            route,
            response_headers,
            status,
            request_id,
            local_key_id,
            request,
            state: AttemptState {
                retry,
                continuation,
            },
            client_wire_api,
            stream,
            has_previous_response_id,
            response_affinity_hit,
            selected_error_origin,
        } = self;
        let failure = upstream
            .attempt_for_transport(route.account_transport)
            .with_retry_headers(response_headers);
        if upstream.clock_refused && failure.execution.certainty == ExecutionCertainty::NotSent {
            route.record_siwc_clock_refusal();
        }
        retry.last_preserved_upstream_error = upstream.preserved;

        // Buffered collection closes the failed attempt before repair; SSE
        // gives a pre-output repair the chance to settle it directly.
        let settle = || settle_route_failure(runtime, lease, route, &failure, response_headers);
        let buffered_state = match delivery {
            BodyDelivery::Buffered { source_model, .. }
                if matches!(
                    failure.category,
                    error_codes::UPSTREAM_BODY | error_codes::STREAM_IDLE_TIMEOUT
                ) =>
            {
                lease.settle_rotation_unknown(now_ms());
                Some(current_failure_state(
                    runtime,
                    &route.candidate_id,
                    source_model,
                ))
            }
            BodyDelivery::Buffered { .. } => Some(settle()),
            BodyDelivery::Streaming { .. } => None,
        };
        let mut event = usage(failure.status.as_u16(), Some(failure.category.to_string()));
        if let BodyDelivery::Buffered { timing, .. } = delivery {
            timing.apply(&mut event);
        }
        populate_tokens(&mut event, &upstream.partial_body);
        event.upstream_error = upstream.upstream_error.map(|mut details| {
            details.http_status = Some(status.as_u16());
            details
        });

        let streaming = matches!(delivery, BodyDelivery::Streaming { .. });
        let safe_to_repair = failure.execution.is_pre_execution()
            && failure.category != error_codes::UPSTREAM_TURN_RATE_LIMITED;
        let responses = client_wire_api == WireApi::Responses;
        let can_replay_native = responses
            && match delivery {
                BodyDelivery::Buffered { .. } => true,
                BodyDelivery::Streaming {
                    adapter_is_passthrough,
                    ..
                } => adapter_is_passthrough,
            };
        if safe_to_repair
            && streaming
            && can_replay_native
            && continuation.repairs.repair_legacy_tool_links(
                request,
                || upstream.tool_rejection.links_rejected,
                &mut continuation.ownership,
            )
        {
            settle_repaired_candidate(&mut retry.tried, lease);
            emit_repair(runtime, event);
            return None;
        }

        let previous_response_missing =
            failure.category == error_codes::UPSTREAM_PREVIOUS_RESPONSE_NOT_FOUND;
        let replayed = if safe_to_repair
            && can_replay_native
            && has_previous_response_id
            && !continuation.repairs.native_replay
            && ((response_affinity_hit && previous_response_missing)
                || (streaming
                    && upstream.tool_rejection.invalid_output_call_id
                    && contains_tool_call_output(request)))
        {
            match replay_native_on_selected_route(
                runtime,
                local_key_id,
                request,
                route,
                stream,
                &mut continuation.repairs,
            ) {
                Ok(replayed) => replayed,
                Err(error) => {
                    return Some(reject_adapter_attempt(
                        runtime,
                        lease,
                        event,
                        error,
                        ErrorOrigin::Relay,
                    ));
                }
            }
        } else {
            false
        };
        let stale_history_repaired = if !replayed
            && safe_to_repair
            && responses
            && has_previous_response_id
            && let BodyDelivery::Streaming { resolved_model, .. } = delivery
        {
            retry
                .last_preserved_upstream_error
                .as_ref()
                .is_some_and(|error| {
                    continuation.repairs.recover_stale_tool_history(
                        runtime,
                        local_key_id,
                        request,
                        resolved_model,
                        error.message.as_bytes(),
                        HistoryStream::FromRequest,
                    )
                })
        } else {
            false
        };
        if replayed || stale_history_repaired {
            if replayed && previous_response_missing {
                continuation.ownership.retain_materialized_owner();
                event.error_category = Some(error_codes::RESPONSE_AFFINITY_MISS.to_string());
            } else {
                continuation.ownership.clear_materialized();
            }
            emit_repair(runtime, event);
            retry.remember_failure(failure, selected_error_origin);
            settle_repaired_candidate(&mut retry.tried, lease);
            return None;
        }

        apply_failure_state(&mut event, buffered_state.unwrap_or_else(settle));
        if failure.execution.is_pre_execution()
            && !failure_category_is_request_terminal(failure.category)
            && (!transport_forbids_fallback(route.account_transport, failure.status, &failure)
                || lease.has_transient_retry())
        {
            record_retry_selection(runtime, retry, event, failure, selected_error_origin);
            return None;
        }
        event.record_returned_failure(failure.execution.certainty);
        emit_usage(runtime, event);
        Some(attempt_error_response(
            failure,
            retry.last_preserved_upstream_error.as_ref(),
            selected_error_origin,
            request_id,
        ))
    }
}

pub(in crate::gateway::execution) fn should_wait_for_candidate_availability(
    enabled: bool,
    last_failure: &Option<AttemptFailure>,
    has_preparation_error: bool,
    has_previous_response_id: bool,
) -> bool {
    enabled
        && !has_preparation_error
        && last_failure.as_ref().is_none_or(|failure| {
            crate::gateway::errors::retryable_recovery_wait(
                failure.status,
                failure.category,
                has_previous_response_id,
            )
        })
}

pub(super) fn request_has_previous_response_id(client_wire_api: WireApi, request: &Value) -> bool {
    client_wire_api == WireApi::Responses && previous_response_id(request).is_some()
}

pub(super) fn replay_native_on_selected_route(
    runtime: &GatewayRuntime,
    local_key_id: &str,
    request: &mut Value,
    route: &crate::runtime::ExecutorRoute,
    stream: bool,
    repairs: &mut super::super::repair::AttemptRepairs,
) -> Result<bool, AdapterError> {
    if previous_response_id(request).is_none() {
        return Ok(false);
    }
    match require_replay_on_selected_route(runtime, local_key_id, request, route, stream, repairs) {
        Ok(()) => Ok(true),
        Err(error) if error.native_replay_miss().is_some() => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) fn require_replay_on_selected_route(
    runtime: &GatewayRuntime,
    local_key_id: &str,
    request: &mut Value,
    route: &crate::runtime::ExecutorRoute,
    stream: bool,
    repairs: &mut super::super::repair::AttemptRepairs,
) -> Result<(), AdapterError> {
    let (materialized, origin) = runtime.require_native_replay(
        local_key_id,
        &route.candidate_id,
        request,
        &route.source_model,
        stream,
        now_ms(),
    )?;
    *request = materialized;
    repairs.native_replay = true;
    repairs.siwc_origin = origin;
    Ok(())
}
