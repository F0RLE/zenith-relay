use super::super::super::errors::{
    AttemptFailure, apply_failure_state, current_failure_state, settle_route_failure,
};
use super::super::super::now_ms;
use super::super::super::request::{
    AccountEndpoint, CODEX_RESPONSES_LITE_HEADER, apply_codex_routing_hint, forwarded_codex_headers,
};
use super::super::super::response::{PendingUsageObservation, emit_usage, populate_tokens};
use super::super::super::streaming::parse_sse_event;
use super::super::super::turn_state::request_scope;
use super::super::basis_points::dispatch::{
    InitialDispatchContext, PreparedDispatch, prepare_initial_dispatch,
};
use super::super::dispatch::{TextDispatch, TextPreparation};
use super::super::state::{ContinuationState, RetryState};
use super::super::{RequestFailureInput, attempt_error_response, finish_request_failure};
use super::prepare::{AccountPayload, PreparedAccountAttempt};
use crate::runtime::{
    AdmissionRoute, AuthenticatedKey, CandidateLease, ExecutorRoute,
    has_unproven_authorization_rejection,
};
use crate::scheduler::rotation::{RotationOperation, SharedRequestBudget};
use crate::usage::{ReasoningEffortDiagnostics, ToolUseDiagnostics, UsageEvent};
use crate::{ErrorOrigin, GatewayRuntime, WireApi};
use axum::body::Body;
use axum::http::header::{ACCEPT, CONTENT_TYPE};
use axum::http::{HeaderMap, Response, StatusCode};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashSet;
use std::time::Instant;

pub(super) enum AccountDispatch {
    Continue,
    Respond(Response<Body>),
    Ready(Box<DispatchedAccountAttempt>),
}

pub(super) struct DispatchedAccountAttempt {
    pub(super) bps_catalog: Option<super::super::basis_points::RequestCatalog>,
    pub(super) route: ExecutorRoute,
    pub(super) status: StatusCode,
    pub(super) unproven_authorization: bool,
    pub(super) response_headers: HeaderMap,
    pub(super) bytes: Vec<u8>,
    pub(super) buffer: crate::gateway::buffers::Charge,
    pub(super) attempt: u16,
    pub(super) started: Instant,
    pub(super) reasoning_effort: ReasoningEffortDiagnostics,
    pub(super) tool_use: ToolUseDiagnostics,
    pub(super) selected_error_origin: ErrorOrigin,
}

pub(super) struct AccountDispatchInput<'a> {
    pub(super) preparation_started: Option<Instant>,
    pub(super) prepared: PreparedAccountAttempt,
    pub(super) runtime: &'a GatewayRuntime,
    pub(super) key: &'a AuthenticatedKey,
    pub(super) lease: &'a CandidateLease,
    pub(super) budget: &'a SharedRequestBudget,
    pub(super) endpoint: AccountEndpoint,
    pub(super) request_id: &'a str,
    pub(super) original_request: &'a Value,
    pub(super) requested_model: &'a str,
    pub(super) resolved_model: &'a str,
    pub(super) client_headers: &'a HeaderMap,
    pub(super) operation: RotationOperation,
    pub(super) account_only_exclusions: &'a HashSet<String>,
    pub(super) continuation: &'a ContinuationState,
    pub(super) retry: &'a mut RetryState,
}

/// Send one prepared account attempt and collect its body. Transport failures
/// stay retryable until the provider may already have accepted the request.
pub(super) async fn dispatch_account_attempt(
    account_attempt_input: AccountDispatchInput<'_>,
) -> AccountDispatch {
    let AccountDispatchInput {
        preparation_started,
        prepared,
        runtime,
        key,
        lease,
        budget,
        endpoint,
        request_id,
        original_request,
        requested_model,
        resolved_model,
        client_headers,
        operation,
        account_only_exclusions,
        continuation,
        retry,
    } = account_attempt_input;
    let PreparedAccountAttempt {
        mut preparation,
        mut route,
        route_responses_lite,
        selected_error_origin,
        upstream_url,
        upstream_body,
        payload,
        reasoning_effort,
        mut tool_use,
    } = prepared;
    let response_affinity_key = continuation.ownership.affinity_key.as_deref();
    let mut body_preparation = TextPreparation::new(preparation_started, &mut preparation);
    let (upstream_body, request_body, discovery_session, attachment_owner, bps_catalog) =
        match payload {
            AccountPayload::Encoded(encoded) => (upstream_body, encoded, None, None, None),
            AccountPayload::BasisPoints(catalog) => {
                match prepare_initial_dispatch(
                    (original_request, catalog.clone()),
                    upstream_body,
                    InitialDispatchContext {
                        runtime,
                        route: &route,
                        budget,
                        local_key_id: &key.id,
                        tool_use: &mut tool_use,
                    },
                    &mut body_preparation,
                )
                .await
                {
                    Ok(PreparedDispatch {
                        body,
                        encoded,
                        session,
                        attachment_owner,
                    }) => (body, encoded, session, attachment_owner, Some(catalog)),
                    Err(error) => {
                        return error
                            .respond_or_retry(retry, selected_error_origin, request_id)
                            .map_or(AccountDispatch::Continue, AccountDispatch::Respond);
                    }
                }
            }
        };
    let basis_points_route = bps_catalog.is_some();
    let started = Instant::now();
    let dispatch = TextDispatch {
        runtime,
        lease,
        budget,
        client_headers,
        request_id,
        key,
        requested_model,
        reasoning_effort: &reasoning_effort,
        selected_error_origin,
        started,
    };
    let failure_tool_use = tool_use.clone();
    let failed_usage = |route: &ExecutorRoute, attempt, failure: AttemptFailure| {
        let mut event = dispatch.failure_usage(route, attempt, &failure_tool_use, failure);
        event.record_returned_failure(failure.execution.certainty);
        event
    };
    let mut request_headers = if basis_points_route {
        route.upstream_headers.clone()
    } else {
        forwarded_codex_headers(client_headers, request_id)
    };
    if !basis_points_route {
        apply_codex_routing_hint(
            &mut request_headers,
            &route.source_model,
            route.service_tier,
        );
    }
    let turn_account = route.account_id.clone();
    let turn_model = route.source_model.clone();
    let turn_endpoint = upstream_url.as_str().to_owned();
    let turn_scope = if basis_points_route {
        None
    } else {
        request_scope(
            &key.id,
            client_headers,
            turn_account.as_deref(),
            &turn_model,
            &turn_endpoint,
        )
    };
    let compaction_headers = request_headers.clone();
    let mut upstream_request = runtime
        .request_client(&route.candidate_id)
        .post(upstream_url)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json")
        .headers(request_headers);
    if endpoint == AccountEndpoint::Compact
        && !basis_points_route
        && let Some(responses_lite_header) = route_responses_lite.as_ref()
    {
        upstream_request =
            upstream_request.header(CODEX_RESPONSES_LITE_HEADER, responses_lite_header.clone());
    }
    route.observe_http_dispatch(None);
    if let Some(preparation_started) = preparation_started {
        route.observe_request_preparation(
            started.duration_since(preparation_started).as_millis() as u64,
            preparation,
        );
    }
    let upstream = dispatch
        .send(
            &route,
            upstream_request.body(request_body),
            &tool_use,
            turn_scope.as_ref(),
            attachment_owner.as_ref(),
            None,
        )
        .await;
    let attempt = u16::from(budget.dispatches());
    route.observe_authorized_dispatch(&upstream, started);
    let upstream = match upstream {
        Ok(upstream) => {
            if basis_points_route {
                match super::super::basis_points::discovery::resolve(
                    upstream,
                    Cow::Borrowed(&upstream_body),
                    dispatch.discovery_execution(
                        discovery_session,
                        false,
                        &mut route,
                        &mut tool_use,
                    ),
                )
                .await
                {
                    Ok(response) => response.response,
                    Err(response) => return AccountDispatch::Respond(response),
                }
            } else {
                upstream.response
            }
        }
        Err(error) => {
            return dispatch
                .respond_or_retry(
                    &route,
                    error,
                    attachment_owner.is_some(),
                    retry,
                    |failure| failed_usage(&route, attempt, failure),
                )
                .map_or(AccountDispatch::Continue, AccountDispatch::Respond);
        }
    };
    let mut status = upstream.status();
    let unproven_authorization = has_unproven_authorization_rejection(&upstream);
    let mut response_headers = upstream.headers().clone();
    let mut pending_usage =
        PendingUsageObservation::new(runtime, request_id, u16::from(budget.dispatches()));
    let expected_model = (basis_points_route && runtime.block_degraded_routes_enabled())
        .then_some(route.source_model.as_str());
    let mut buffer = crate::gateway::buffers::DESKTOP_BUFFERS.charge();
    let mut bytes = match buffer
        .collect(
            upstream,
            if basis_points_route {
                crate::transport::basis_points_progress_timeout()
            } else {
                None
            },
            crate::gateway::buffers::MAX_BUFFERED_REPLY,
            |frame| {
                if basis_points_route {
                    let event = parse_sse_event(frame);
                    pending_usage.observe_event(&event, frame.len());
                    event.ends_buffered_account_stream(expected_model)
                } else {
                    pending_usage.observe_frame(frame);
                    false
                }
            },
        )
        .await
    {
        Ok(bytes) => bytes,
        Err(error) => {
            return reject_unreadable_body(
                runtime,
                lease,
                &route,
                attempt,
                &failed_usage,
                selected_error_origin,
                request_id,
                error,
            );
        }
    };
    if endpoint == AccountEndpoint::Compact
        && route.account_transport != crate::runtime::AccountTransport::Siwc
        && budget.can_dispatch()
        && super::super::super::compaction::missing_legacy_endpoint(status, &bytes)
    {
        drop((bytes, buffer));
        match fallback_missing_compact(
            runtime,
            key,
            lease,
            budget,
            &mut route,
            &upstream_body,
            &compaction_headers,
            turn_scope.as_ref(),
            &failed_usage,
            resolved_model,
            operation,
            account_only_exclusions,
            response_affinity_key,
            selected_error_origin,
            request_id,
        )
        .await
        {
            Ok((fallback_headers, fallback_body, fallback_buffer)) => {
                status = StatusCode::OK;
                response_headers = fallback_headers;
                bytes = fallback_body;
                buffer = fallback_buffer;
            }
            Err(step) => return step,
        }
    }
    AccountDispatch::Ready(Box::new(DispatchedAccountAttempt {
        bps_catalog,
        route,
        status,
        unproven_authorization,
        response_headers,
        bytes,
        buffer,
        attempt: u16::from(budget.dispatches()),
        started,
        reasoning_effort,
        tool_use,
        selected_error_origin,
    }))
}

#[allow(clippy::too_many_arguments)]
fn reject_unreadable_body(
    runtime: &GatewayRuntime,
    lease: &CandidateLease,
    route: &ExecutorRoute,
    attempt: u16,
    failed_usage: &impl Fn(&ExecutorRoute, u16, AttemptFailure) -> UsageEvent,
    selected_error_origin: ErrorOrigin,
    request_id: &str,
    error: crate::transport::BodyReadFailure,
) -> AccountDispatch {
    lease.settle_rotation_unknown(now_ms());
    let failure = AttemptFailure::stream(if error.timed_out {
        crate::error_codes::STREAM_IDLE_TIMEOUT
    } else {
        crate::error_codes::UPSTREAM_BODY
    });
    let failure_state = current_failure_state(runtime, &route.candidate_id, &route.source_model);
    let mut event = failed_usage(route, attempt, failure);
    // Buffered account endpoints lose the stream error chain during collection.
    // Use only the dispatch's own close evidence, not a previous circuit vote.
    if let Some(detail) = lease.siwc_peer_close() {
        event.upstream_error = Some(crate::usage::UpstreamErrorDetails::websocket_close(detail));
    }
    populate_tokens(&mut event, &error.bytes);
    apply_failure_state(&mut event, failure_state);
    if let Some(routing) = event.routing.as_mut() {
        routing.attempt_outcome = Some(crate::AttemptOutcome::ExecutionUncertain);
    }
    emit_usage(runtime, event);
    AccountDispatch::Respond(attempt_error_response(
        failure,
        None,
        selected_error_origin,
        request_id,
    ))
}

#[allow(clippy::too_many_arguments, clippy::result_large_err)]
async fn fallback_missing_compact(
    runtime: &GatewayRuntime,
    key: &AuthenticatedKey,
    lease: &CandidateLease,
    budget: &SharedRequestBudget,
    route: &mut ExecutorRoute,
    upstream_body: &Value,
    compaction_headers: &HeaderMap,
    turn_scope: Option<&crate::runtime::CodexTurnStateScope<'_>>,
    failed_usage: &impl Fn(&ExecutorRoute, u16, AttemptFailure) -> UsageEvent,
    resolved_model: &str,
    operation: RotationOperation,
    account_only_exclusions: &HashSet<String>,
    response_affinity_key: Option<&str>,
    selected_error_origin: ErrorOrigin,
    request_id: &str,
) -> Result<(HeaderMap, Vec<u8>, crate::gateway::buffers::Charge), AccountDispatch> {
    match super::super::super::compaction::execute(
        runtime,
        route,
        upstream_body,
        compaction_headers,
        turn_scope,
        budget,
        lease,
    )
    .await
    {
        Ok(response) => Ok(response),
        Err(error) => {
            let (failure, headers) = *error;
            let mut event = failed_usage(route, u16::from(budget.dispatches()), failure);
            let failure_state = settle_route_failure(runtime, lease, route, &failure, &headers);
            apply_failure_state(&mut event, failure_state);
            emit_usage(runtime, event);
            Err(AccountDispatch::Respond(finish_request_failure(
                RequestFailureInput {
                    runtime,
                    budget,
                    route: AdmissionRoute {
                        key,
                        model: resolved_model,
                        protocols: &[WireApi::Responses],
                        tried: account_only_exclusions,
                        response_affinity: response_affinity_key,
                        operation,
                    },
                    failure,
                    preserved: None,
                    failure_origin: selected_error_origin,
                    request_id,
                },
            )))
        }
    }
}
