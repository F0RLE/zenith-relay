use super::super::basis_points::structured_output::requires_buffering;
use super::super::preparation::{PreparationError, invalid_request_response};
use super::super::state::AttemptState;
use super::completion::{BufferedCompletionInput, CompletionStep, complete_buffered_response};
use super::dispatch::{
    DispatchedRequestAttempt, RequestDispatch, RequestDispatchInput, dispatch_request_attempt,
};
use super::failure::{FailureStep, RejectionCarry, UpstreamFailureInput, handle_upstream_failure};
use super::prelude::*;
use super::prepare::{PreparedRequestAttempt, RequestPrepareInput, prepare_request_attempt};
use super::recovery::require_replay_on_selected_route;
use super::stream::{OpenStreamInput, OpenedStream, open_response_stream};
use super::{HttpRequestContext, RequestTurn};
use crate::runtime::RouteAttemptContext;
use std::pin::Pin;
use std::sync::Arc;

pub(super) enum DrivenAttempt {
    Continue(RequestTurn),
    Break(RequestTurn),
    Respond(Response<Body>),
}

pub(super) struct DriveAttemptInput<'a> {
    pub(super) route: crate::runtime::ExecutorRoute,
    pub(super) selected: crate::Selection,
    pub(super) lease: CandidateLease,
    pub(super) turn: RequestTurn,
    pub(super) client: &'a HttpRequestContext<'a>,
    pub(super) runtime: &'a Arc<GatewayRuntime>,
    pub(super) budget: &'a SharedRequestBudget,
    pub(super) transport_fallback: Option<crate::usage::TransportFallbackReason>,
    pub(super) stream: bool,
    pub(super) responses_lite: &'a Option<HeaderValue>,
    pub(super) tool_policy: &'a mut RequestToolPolicy,
    pub(super) forwarded_headers: &'a HeaderMap,
    pub(super) state: &'a mut AttemptState,
    pub(super) has_previous_response_id: bool,
    pub(super) allow_previous_response_reset: bool,
}

/// Keep the per-attempt future off the caller's stack, including its creation
/// when the HTTP executor is nested in a WebSocket recovery.
pub(super) fn drive_selected_attempt(
    drive_input: DriveAttemptInput<'_>,
) -> Pin<Box<impl Future<Output = DrivenAttempt> + '_>> {
    Box::pin(drive_attempt(drive_input))
}

async fn drive_attempt(drive_input: DriveAttemptInput<'_>) -> DrivenAttempt {
    let DriveAttemptInput {
        route,
        selected,
        lease,
        mut turn,
        client,
        runtime,
        budget,
        transport_fallback,
        stream,
        responses_lite,
        tool_policy,
        forwarded_headers,
        state,
        mut has_previous_response_id,
        allow_previous_response_reset,
    } = drive_input;
    let &HttpRequestContext {
        key,
        resolved_model,
        wire_api: client_wire_api,
        transport,
        service_tier_policy,
        client_context_id,
        explicit_dialog,
    } = client;
    let request_id = turn.request_id.as_str();
    let requested_model = turn.requested_model.as_str();
    let grok_cli_proxy = route.upstream_url.host_str() == Some("cli-chat-proxy.grok.com");
    if (matches!(
        route.account_transport,
        AccountTransport::ExcelBasisPoints | AccountTransport::Siwc
    ) || grok_cli_proxy)
        && route.adapter.is_passthrough()
        && client_wire_api == WireApi::Responses
        && has_previous_response_id
    {
        // BPS, SIWC and the Grok CLI chat proxy have no provider-side response
        // store. Admission has already checked this predecessor's exact owner;
        // materialize its bounded history before preparation, including
        // WS-to-HTTP turns.
        let started = Instant::now();
        let replay = require_replay_on_selected_route(
            runtime,
            &key.id,
            &mut turn.request,
            &route,
            stream,
            &mut state.continuation.repairs,
        );
        if let Err(error) = replay {
            return DrivenAttempt::Respond(
                client
                    .rejection(&turn, state.retry.attempt)
                    .respond_adapter(runtime, error, started),
            );
        }
        state.continuation.ownership.clear_materialized();
        has_previous_response_id = false;
    }
    state.retry.tried.insert(selected.candidate_id.clone());
    let response_affinity_hit = selected.response_affinity_hit;
    let preparation_clock = Instant::now();
    let preparation_started = route.diagnostics_enabled.then_some(preparation_clock);
    let mut attempt = RouteAttemptContext::selected(
        selected.half_open_probe,
        selected.diagnostics,
        transport,
        client_context_id.as_deref(),
    );
    attempt.explicit_dialog = explicit_dialog;
    if route.account_transport == AccountTransport::Siwc && route.adapter.is_passthrough() {
        attempt.siwc_origin = state.continuation.repairs.siwc_origin.clone();
    }
    let prepared = match prepare_request_attempt(RequestPrepareInput {
        route,
        runtime,
        key,
        request: &mut turn.request,
        resolved_model,
        request_id,
        client_wire_api,
        stream,
        responses_lite,
        service_tier_policy,
        tool_policy,
        candidate_id: &selected.candidate_id,
        attempt,
        budget,
        retry: &mut state.retry,
    }) {
        Ok(prepared) => *prepared,
        Err(PreparationError::NextCandidate) => {
            state
                .retry
                .preparation_exclusions
                .insert(selected.candidate_id.clone());
            return DrivenAttempt::Continue(turn);
        }
        Err(PreparationError::Reject(error)) => {
            return DrivenAttempt::Respond(
                client
                    .rejection(&turn, state.retry.attempt)
                    .respond_adapter(runtime, error, preparation_clock),
            );
        }
        Err(PreparationError::InvalidRequest(message)) => {
            return DrivenAttempt::Respond(invalid_request_response(message));
        }
    };
    let PreparedRequestAttempt {
        mut preparation,
        mut route,
        source_model,
        selected_error_origin,
        account_route,
        basis_points_route,
        route_responses_lite,
        client_stream,
        stream,
        summarize,
        mut adapter_request,
        basis_points_request,
        siwc_catalog_request,
        reasoning_effort,
        adapter_is_passthrough,
        request_body,
        mut tool_use,
    } = prepared;
    if state.continuation.repairs.native_replay {
        preparation.native_replay = Some(true);
    }
    route.observe_http_dispatch(transport_fallback);
    let dispatches_before = budget.dispatches();
    let dispatched = match dispatch_request_attempt(RequestDispatchInput {
        preparation_started,
        preparation,
        runtime,
        key,
        lease: &lease,
        budget,
        route,
        client_wire_api,
        stream,
        account_route,
        basis_points_route,
        route_responses_lite,
        adapter_request: &mut adapter_request,
        request_body,
        reasoning_effort: &reasoning_effort,
        tool_policy,
        tool_use: &mut tool_use,
        basis_points_request: basis_points_request.as_ref(),
        siwc_catalog_request,
        request_id,
        requested_model,
        forwarded_headers,
        selected_error_origin,
        retry: &mut state.retry,
    })
    .await
    {
        RequestDispatch::Continue => {
            // Uploads and rejected dispatch fences can fail without spending a
            // generation. They must not reopen a ready member on every pass.
            if budget.dispatches() == dispatches_before {
                state
                    .retry
                    .preparation_exclusions
                    .insert(selected.candidate_id.clone());
            }
            return DrivenAttempt::Continue(turn);
        }
        RequestDispatch::Break => {
            return DrivenAttempt::Break(turn);
        }
        RequestDispatch::Respond(response) => return DrivenAttempt::Respond(response),
        RequestDispatch::Ready(dispatched) => *dispatched,
    };
    let DispatchedRequestAttempt {
        discovery,
        route,
        upstream,
        status,
        response_headers,
        started,
    } = dispatched;
    if !status.is_success() {
        match handle_upstream_failure(UpstreamFailureInput {
            upstream,
            status,
            response_headers: &response_headers,
            runtime,
            lease: &lease,
            route: &route,
            request_id,
            local_key_id: &key.id,
            reasoning_effort: &reasoning_effort,
            requested_model,
            tool_use: &tool_use,
            started,
            carry: RejectionCarry {
                client_wire_api,
                request: &mut turn.request,
                adapter_is_passthrough,
                has_previous_response_id,
                state,
                stream,
                resolved_model,
                allow_previous_response_reset,
                response_affinity_hit,
                selected_error_origin,
                forwarded_headers,
            },
        })
        .await
        {
            FailureStep::Continue => return DrivenAttempt::Continue(turn),
            FailureStep::Break => return DrivenAttempt::Break(turn),
            FailureStep::Respond(response) => return DrivenAttempt::Respond(response),
        }
    }

    // Managed ChatGPT accounts request the upstream Responses stream even
    // for a buffered client request.  Buffer based on the client contract,
    // then normalize either a JSON response or the completed SSE stream
    // into the same response path.
    let upstream_sse = crate::transport::has_event_stream_content_type(&response_headers);
    // Local JSON validation withholds the whole answer. It must never
    // expose invalid text through incremental deltas before terminal validation.
    let validate_output = basis_points_request
        .as_ref()
        .is_some_and(|request| requires_buffering(request));
    let siwc_json =
        route.account_transport == crate::runtime::AccountTransport::Siwc && !upstream_sse;
    if !stream || siwc_json || (basis_points_route && (!upstream_sse || validate_output)) {
        match complete_buffered_response(BufferedCompletionInput {
            upstream,
            runtime,
            lease: &lease,
            route: &route,
            source_model: &source_model,
            request_id,
            attempt: state.retry.attempt,
            key,
            reasoning_effort: &reasoning_effort,
            requested_model,
            tool_use: &tool_use,
            started,
            status,
            response_headers: &response_headers,
            account_route,
            client_wire_api,
            request: &mut turn.request,
            adapter_is_passthrough,
            state,
            has_previous_response_id,
            basis_points_request: &basis_points_request,
            stream,
            adapter_request,
            selected_error_origin,
            response_affinity_hit,
            prompt_affinity_key: &turn.prompt_affinity_key,
            summarize,
            client_stream,
            forwarded_headers,
        })
        .await
        {
            CompletionStep::Continue => return DrivenAttempt::Continue(turn),
            CompletionStep::Respond(response) => return DrivenAttempt::Respond(response),
        }
    }

    match open_response_stream(OpenStreamInput {
        discovery,
        upstream,
        status,
        response_headers: &response_headers,
        runtime,
        route,
        lease,
        adapter_request,
        basis_points_request,
        turn,
        key,
        source_model,
        client_wire_api,
        reasoning_effort,
        tool_use,
        attempt: state.retry.attempt,
        started,
        forwarded_headers,
        adapter_is_passthrough,
        has_previous_response_id,
        response_affinity_hit,
        stream,
        resolved_model,
        selected_error_origin,
        state,
    })
    .await
    {
        OpenedStream::Respond(response) => DrivenAttempt::Respond(response),
        OpenedStream::Continue(next) => DrivenAttempt::Continue(next),
    }
}
