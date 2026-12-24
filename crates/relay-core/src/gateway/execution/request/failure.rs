use super::super::rejection::{
    observe_upstream_rejection, record_retry_selection, reject_adapter_attempt,
};
use super::super::state::AttemptState;
use super::prelude::*;
use crate::gateway::response::{has_complete_rejection_body, populate_decoded_tokens};
use crate::runtime::has_unproven_authorization_rejection;
mod repair;
mod settle;

pub(super) enum FailureStep {
    Continue,
    Break,
    Respond(Response<Body>),
}

pub(super) struct UpstreamFailureInput<'a> {
    pub(super) upstream: reqwest::Response,
    pub(super) status: StatusCode,
    pub(super) response_headers: &'a HeaderMap,
    pub(super) runtime: &'a GatewayRuntime,
    pub(super) lease: &'a CandidateLease,
    pub(super) route: &'a crate::runtime::ExecutorRoute,
    pub(super) request_id: &'a str,
    pub(super) local_key_id: &'a str,
    pub(super) reasoning_effort: &'a ReasoningEffortDiagnostics,
    pub(super) requested_model: &'a str,
    pub(super) tool_use: &'a crate::usage::ToolUseDiagnostics,
    pub(super) started: Instant,
    pub(super) carry: RejectionCarry<'a>,
}

/// Fields that survive from the failed attempt into repair and settlement.
pub(super) struct RejectionCarry<'a> {
    pub(super) client_wire_api: WireApi,
    pub(super) request: &'a mut Value,
    pub(super) adapter_is_passthrough: bool,
    pub(super) has_previous_response_id: bool,
    pub(super) state: &'a mut AttemptState,
    pub(super) stream: bool,
    pub(super) resolved_model: &'a str,
    pub(super) allow_previous_response_reset: bool,
    pub(super) response_affinity_hit: bool,
    pub(super) selected_error_origin: ErrorOrigin,
    pub(super) forwarded_headers: &'a HeaderMap,
}

/// Repair borrows this rejection; the selected outcome consumes it once.
struct CollectedRejection<'a> {
    status: StatusCode,
    response_headers: &'a HeaderMap,
    runtime: &'a GatewayRuntime,
    lease: &'a CandidateLease,
    route: &'a crate::runtime::ExecutorRoute,
    request_id: &'a str,
    local_key_id: &'a str,
    carry: RejectionCarry<'a>,
    event: UsageEvent,
    failure: AttemptFailure,
    response_missing: bool,
}

/// Classify one unsuccessful upstream response. Repairs and recoverable route
/// failures continue the attempt loop; a terminal response leaves it.
pub(super) async fn handle_upstream_failure(
    upstream_failure_input: UpstreamFailureInput<'_>,
) -> FailureStep {
    let UpstreamFailureInput {
        upstream,
        status,
        response_headers,
        runtime,
        lease,
        route,
        request_id,
        local_key_id,
        reasoning_effort,
        requested_model,
        tool_use,
        started,
        carry,
    } = upstream_failure_input;
    let origin = carry.selected_error_origin;
    let mut event = usage_event(
        UsageAttempt {
            request_id,
            attempt: carry.state.retry.attempt,
            local_key_id,
            route,
            reasoning_effort: Some(reasoning_effort),
            requested_model,
            tool_use: tool_use.clone(),
        },
        false,
        status.as_u16(),
        None,
        started.elapsed().as_millis() as u64,
    );
    if let Some(routing) = event.routing.as_mut() {
        routing.attempt_outcome = Some(crate::AttemptOutcome::ReturnedFailure);
    }
    let basis_points = route.account_transport == AccountTransport::ExcelBasisPoints;
    let unproven_authorization = has_unproven_authorization_rejection(&upstream);
    let mut buffer = crate::gateway::buffers::DESKTOP_BUFFERS.charge();
    let bytes = match buffer
        .collect(
            upstream,
            if basis_points {
                crate::transport::basis_points_progress_timeout()
            } else {
                None
            },
            crate::gateway::buffers::MAX_BUFFERED_REPLY,
            |event| basis_points && crate::gateway::response::stop_basis_points_event(event, None),
        )
        .await
    {
        Ok(bytes) => bytes,
        Err(error) => {
            let body = RejectionBody::new(&error.bytes);
            let failure = AttemptFailure::from_rejection(status, &body, Some(response_headers));
            populate_decoded_tokens(&mut event, body.bytes(), body.json());
            if !error.limited
                && !unproven_authorization
                && !basis_points
                && retryable_route_status(route, status, carry.has_previous_response_id)
                && has_complete_rejection_body(&body)
                && !super::super::super::errors::failure_category_is_request_terminal(
                    failure.category,
                )
                && failure.execution.is_pre_execution()
            {
                event.error_category = Some(failure.category.to_string());
                let failure_state =
                    settle_route_failure(runtime, lease, route, &failure, response_headers);
                apply_failure_state(&mut event, failure_state);
                record_retry_selection(runtime, &mut carry.state.retry, event, failure, origin);
                return FailureStep::Continue;
            }
            if let Some(routing) = event.routing.as_mut() {
                routing.attempt_outcome = Some(crate::AttemptOutcome::ExecutionUncertain);
            }
            lease.settle_rotation_unknown(now_ms());
            if error.timed_out {
                let failure = AttemptFailure::stream(error_codes::STREAM_IDLE_TIMEOUT);
                event.error_category = Some(failure.category.to_string());
                event.http_status = failure.status.as_u16();
                event.latency_ms = started.elapsed().as_millis() as u64;
                emit_usage(runtime, event);
                return FailureStep::Respond(attempt_error_response(
                    failure, None, origin, request_id,
                ));
            }
            return FailureStep::Respond(upstream_body_error_response(runtime, event, started));
        }
    };

    if route.message_thread.is_some()
        && let Some(code) =
            crate::protocol::message_threads::rejection_code(status.as_u16(), &bytes)
    {
        // These are documented request rejections, not source/model health
        // signals. Keep the native error code for the caller's replay logic.
        lease.settle_rotation_terminal(now_ms());
        event.error_category = Some(code.to_owned());
        emit_usage(runtime, event);
        return FailureStep::Respond(proxy_error_response(
            status,
            response_headers,
            &bytes,
            origin,
            code,
            Some(request_id),
            None,
        ));
    }
    let body = RejectionBody::new(&bytes);
    let failure = classify_route_rejection(runtime, status, &body, response_headers)
        .with_rejection_veto(unproven_authorization);
    if status == StatusCode::BAD_REQUEST
        && failure.execution.certainty == ExecutionCertainty::NotSent
        && route.account_transport == AccountTransport::Siwc
        && body
            .strict_json()
            .is_some_and(crate::gateway::errors::ResponsesToolRejection::rejects_clock)
    {
        route.record_siwc_clock_refusal();
    }
    carry.state.retry.last_preserved_upstream_error =
        observe_upstream_rejection(&mut event, &body, &failure, response_headers);
    let response_missing = body.previous_response_not_found();

    let mut rejection = CollectedRejection {
        status,
        response_headers,
        runtime,
        lease,
        route,
        request_id,
        local_key_id,
        carry,
        event,
        failure,
        response_missing,
    };
    let immediate = settle::requires_immediate_settlement(&rejection);
    if !immediate {
        match repair::try_repair(&mut rejection, &body) {
            Ok(Some(repair)) => return repair::settle_repair(rejection, repair),
            Ok(None) => {}
            Err(error) => {
                return FailureStep::Respond(reject_adapter_attempt(
                    runtime,
                    lease,
                    rejection.event,
                    error,
                    ErrorOrigin::Relay,
                ));
            }
        }
    }
    settle::settle_collected_rejection(rejection, bytes, immediate)
}
