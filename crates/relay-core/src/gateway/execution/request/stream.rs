use super::super::basis_points::discovery::execution::DiscoveryRun;
use super::super::state::AttemptState;
use super::RequestTurn;
use super::prelude::*;
use super::recovery::{BodyDelivery, BodyRecovery};
use crate::gateway::streaming::BootstrappedStream;
use crate::runtime::ExecutorRoute;
use crate::usage::ToolUseDiagnostics;
use std::sync::Arc;

pub(super) enum OpenedStream {
    Continue(RequestTurn),
    Respond(Response<Body>),
}

pub(super) struct OpenStreamInput<'a> {
    pub(super) discovery: Option<DiscoveryRun>,
    pub(super) upstream: reqwest::Response,
    pub(super) status: StatusCode,
    pub(super) response_headers: &'a HeaderMap,
    pub(super) runtime: &'a Arc<GatewayRuntime>,
    pub(super) route: ExecutorRoute,
    pub(super) lease: CandidateLease,
    pub(super) adapter_request: PreparedAdapterRequest,
    pub(super) basis_points_request: Option<super::super::basis_points::PreparedClientRequest>,
    pub(super) turn: RequestTurn,
    pub(super) key: &'a AuthenticatedKey,
    pub(super) source_model: String,
    pub(super) client_wire_api: WireApi,
    pub(super) reasoning_effort: ReasoningEffortDiagnostics,
    pub(super) tool_use: ToolUseDiagnostics,
    pub(super) attempt: u16,
    pub(super) started: Instant,
    pub(super) forwarded_headers: &'a HeaderMap,
    pub(super) adapter_is_passthrough: bool,
    pub(super) has_previous_response_id: bool,
    pub(super) response_affinity_hit: bool,
    pub(super) stream: bool,
    pub(super) resolved_model: &'a str,
    pub(super) selected_error_origin: ErrorOrigin,
    pub(super) state: &'a mut AttemptState,
}

/// Open a client SSE response, or repair a bootstrap failure before any output
/// bytes are forwarded.
pub(super) async fn open_response_stream(stream_input: OpenStreamInput<'_>) -> OpenedStream {
    let OpenStreamInput {
        discovery,
        upstream,
        status,
        response_headers,
        runtime,
        mut route,
        lease,
        adapter_request,
        basis_points_request,
        mut turn,
        key,
        source_model,
        client_wire_api,
        reasoning_effort,
        tool_use,
        attempt,
        started,
        forwarded_headers,
        adapter_is_passthrough,
        has_previous_response_id,
        response_affinity_hit,
        stream,
        resolved_model,
        selected_error_origin,
        state,
    } = stream_input;
    let usage = |route: &ExecutorRoute, http_status, error_category| {
        usage_event(
            UsageAttempt {
                request_id: &turn.request_id,
                attempt,
                local_key_id: &key.id,
                route,
                reasoning_effort: Some(&reasoning_effort),
                requested_model: &turn.requested_model,
                tool_use: tool_use.clone(),
            },
            false,
            http_status,
            error_category,
            started.elapsed().as_millis() as u64,
        )
    };
    let mut pending_usage =
        crate::gateway::response::PendingUsageObservation::new(runtime, &turn.request_id, attempt);
    let expected_model = (route.account_id.is_some() && runtime.block_degraded_routes_enabled())
        .then_some(route.source_model.as_str());
    let prewarm = route.account_transport == crate::runtime::AccountTransport::Siwc
        && adapter_request
            .upstream_body()
            .pointer("/prompt_cache_options/prewarm")
            == Some(&Value::Bool(true));
    let observation = Some(
        crate::gateway::streaming::StreamBootstrapObservation::Transport {
            started,
            native_interactions: client_wire_api == WireApi::GeminiInteractions
                && adapter_is_passthrough,
            transport: route
                .routing
                .as_mut()
                .and_then(|routing| routing.transport.as_mut()),
        },
    );
    let opened = crate::gateway::streaming::bootstrap_observed_stream(
        upstream,
        expected_model,
        basis_points_request.is_some(),
        crate::protocol::sse::MAX_EVENT_BYTES,
        prewarm,
        observation,
        Some(&mut pending_usage),
    )
    .await;
    match opened {
        Ok(opened) => respond_opened_stream(
            StreamExecution {
                runtime: runtime.clone(),
                route,
                lease,
                adapter_request,
                request: turn.request,
                request_id: turn.request_id,
                local_key_id: key.id.clone(),
                requested_model: turn.requested_model,
                source_model,
                prompt_affinity_key: turn.prompt_affinity_key,
                client_wire_api,
                reasoning_effort,
                tool_use,
                attempt,
                started,
            },
            status,
            forwarded_headers,
            opened,
            basis_points_request,
            discovery,
        ),
        Err(bootstrap_failure) => {
            let recovery = BodyRecovery {
                runtime,
                lease: &lease,
                route: &route,
                response_headers,
                status,
                request_id: &turn.request_id,
                local_key_id: &key.id,
                request: &mut turn.request,
                state,
                client_wire_api,
                stream,
                has_previous_response_id,
                response_affinity_hit,
                selected_error_origin,
            };
            match recovery.recover(
                *bootstrap_failure,
                BodyDelivery::Streaming {
                    adapter_is_passthrough,
                    resolved_model,
                },
                |status, category| usage(&route, status, category),
            ) {
                Some(response) => OpenedStream::Respond(response),
                None => OpenedStream::Continue(turn),
            }
        }
    }
}

fn respond_opened_stream(
    execution: StreamExecution,
    status: StatusCode,
    forwarded_headers: &HeaderMap,
    opened: BootstrappedStream,
    basis_points_request: Option<super::super::basis_points::PreparedClientRequest>,
    discovery: Option<DiscoveryRun>,
) -> OpenedStream {
    let (headers, first, remaining) = opened.into_streaming();
    let account_route = execution.route.account_id.is_some();
    let mut stream_response = if basis_points_request.is_some() || discovery.is_some() {
        execution.into_response_with_basis_points(
            status,
            headers.clone(),
            first,
            remaining,
            basis_points_request,
            discovery,
        )
    } else {
        execution.into_response(status, headers.clone(), first, remaining)
    };
    if account_route {
        relay_account_response_header(forwarded_headers, &headers, &mut stream_response);
    }
    OpenedStream::Respond(stream_response)
}
