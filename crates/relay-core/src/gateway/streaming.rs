use super::errors::{
    AttemptFailure, CooldownInput, PreservedUpstreamError, RateLimitBodyHint, api_error_type,
    apply_failure_state, canonical_upstream_status, current_failure_state,
    failure_category_requires_cooldown, failure_cooldown, preserved_upstream_error_value,
    rate_limit_body_hint_value, upstream_event_failure_category, upstream_failure_status,
    upstream_status_from_value,
};
use super::now_ms;
use super::request::response_tool_call_ids;
use super::response::{
    CompletionCallback, UsageAttempt, apply_stream_usage, attach_stream_diagnostics, emit_callback,
    emit_usage, find_usage, proxy_sse_response, response_id, response_service_tier,
    route_error_origin, usage_event,
};
use super::terminal::TerminalOutcome;
use crate::error_codes;
use crate::runtime::{CandidateLease, ExecutorRoute};
use crate::usage::ReasoningEffortDiagnostics;
use crate::{GatewayRuntime, PreparedAdapterRequest, ToolUseDiagnostics, UsageEvent, WireApi};
use axum::body::{Body, Bytes};
use axum::http::{Response, StatusCode};
#[cfg(test)]
use futures_util::stream;
use futures_util::{Stream, StreamExt};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime};
use tokio::time::{Instant as TokioInstant, Sleep, sleep};

const SSE_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);

const SSE_HEARTBEAT: &[u8] = b": keep-alive\n\n";

pub(super) type UpstreamStream<T = Bytes> =
    Pin<Box<dyn Stream<Item = Result<T, reqwest::Error>> + Send>>;

mod basis_points;
pub(in crate::gateway) use basis_points::guard_progress;
mod bridge;
mod completion;
mod diagnostics;
mod events;
mod fast_delta;
mod input;
mod replay;
mod upstream_usage;

pub(in crate::gateway) use fast_delta::{
    FastResponseDelta, fast_response_delta, fast_response_delta_json,
};

use bridge::bridge_adapter_stream;
use input::{ResponsesEventStream, StreamChunk, StreamInput};

pub(crate) use replay::NativeReplayCapture;

pub(super) use events::{
    TerminalEvent, has_generation_evidence, has_output_delta, has_semantic_output,
    is_compaction_payload, is_empty_responses_terminal, is_known_non_output_event, parse_sse_event,
    preserved_stream_error, rewrite_bridge_failure, served_model_is_rejected,
};

mod bootstrap;
pub(super) use bootstrap::{
    BootstrappedStream, StreamBootstrapObservation, bootstrap_observed_stream,
};

#[cfg(test)]
use bootstrap::bootstrap_stream;

/// Owns the work after an upstream stream has emitted client-visible output.
/// From this point the response is committed and no fallback is legal.
pub(in crate::gateway) struct StreamExecution {
    pub(in crate::gateway) runtime: Arc<GatewayRuntime>,
    pub(in crate::gateway) route: ExecutorRoute,
    pub(in crate::gateway) lease: CandidateLease,
    pub(in crate::gateway) adapter_request: PreparedAdapterRequest,
    pub(in crate::gateway) request: Value,
    pub(in crate::gateway) request_id: String,
    pub(in crate::gateway) local_key_id: String,
    pub(in crate::gateway) requested_model: String,
    pub(in crate::gateway) source_model: String,
    pub(in crate::gateway) prompt_affinity_key: Option<String>,
    pub(in crate::gateway) client_wire_api: WireApi,
    pub(in crate::gateway) reasoning_effort: ReasoningEffortDiagnostics,
    pub(in crate::gateway) tool_use: ToolUseDiagnostics,
    pub(in crate::gateway) attempt: u16,
    pub(in crate::gateway) started: Instant,
}

impl StreamExecution {
    pub(in crate::gateway) fn into_response(
        self,
        status: StatusCode,
        headers: reqwest::header::HeaderMap,
        first: Bytes,
        remaining: UpstreamStream,
    ) -> Response<Body> {
        self.into_response_with_basis_points(status, headers, first, remaining, None, None)
    }

    pub(in crate::gateway) fn into_response_with_basis_points(
        self,
        status: StatusCode,
        headers: reqwest::header::HeaderMap,
        first: Bytes,
        remaining: UpstreamStream,
        basis_points_request: Option<
            crate::gateway::execution::basis_points::PreparedClientRequest,
        >,
        discovery: Option<
            crate::gateway::execution::basis_points::discovery::execution::DiscoveryRun,
        >,
    ) -> Response<Body> {
        let Self {
            runtime,
            route,
            lease,
            adapter_request,
            request,
            request_id,
            local_key_id,
            requested_model,
            source_model,
            prompt_affinity_key,
            client_wire_api,
            reasoning_effort,
            tool_use,
            attempt,
            started,
        } = self;
        let adapter_is_passthrough = adapter_request.is_passthrough();
        let expected_model = (route.account_id.is_some()
            && runtime.block_degraded_routes_enabled())
        .then_some(source_model.clone());
        let mut initial_event = usage_event(
            UsageAttempt {
                request_id: &request_id,
                attempt,
                local_key_id: &local_key_id,
                route: &route,
                reasoning_effort: Some(&reasoning_effort),
                requested_model: &requested_model,
                tool_use,
            },
            true,
            status.as_u16(),
            None,
            0,
        );
        if initial_event.transport == crate::UsageTransport::Http
            && let Some(transport) = initial_event
                .routing
                .as_mut()
                .and_then(|routing| routing.transport.as_mut())
        {
            transport.downstream_http_status = Some(status.as_u16());
        }
        let mut first = first;
        let native_timing = adapter_is_passthrough
            && route.client_wire_api == WireApi::Responses
            && basis_points_request.is_none()
            && discovery.is_none();
        let upstream_usage = (!adapter_is_passthrough
            || basis_points_request.is_some()
            || discovery.is_some())
        .then(|| {
            let mut capture =
                upstream_usage::UpstreamUsage::new(initial_event.clone(), expected_model.clone())
                    .with_observations(started);
            if basis_points_request.is_some() || discovery.is_some() {
                capture = capture.with_timing(started);
            }
            if discovery.is_none() {
                first = capture.forward(std::mem::take(&mut first));
            }
            Arc::new(Mutex::new(capture))
        });
        let remaining: UpstreamStream = match (&upstream_usage, &discovery) {
            (Some(capture), None) => {
                let capture = capture.clone();
                Box::pin(remaining.map(move |chunk| {
                    chunk.map(|bytes| crate::poison::mutex(&capture).forward(bytes))
                }))
            }
            _ => remaining,
        };
        let completion_runtime = runtime.clone();
        let completion_candidate_id = route.candidate_id.clone();
        let completion_model = source_model.clone();
        let completion_prompt_affinity = prompt_affinity_key.clone();
        let completion_headers = headers.clone();
        let completion_uses_response_affinity = client_wire_api == WireApi::Responses;
        let capture_message_thread = route.message_thread.is_some();
        let native_interactions =
            client_wire_api == WireApi::GeminiInteractions && adapter_is_passthrough;
        let store_native_interaction = native_interactions && request["store"] != false;
        let completion_native_response =
            (matches!(client_wire_api, WireApi::Responses | WireApi::Gemini)
                && adapter_is_passthrough)
                .then(|| Arc::new(Mutex::new(None::<Value>)));
        let completion_native_response_for_callback = completion_native_response.clone();
        let tool_call_capture = (!capture_message_thread).then(|| {
            Arc::new(Mutex::new(
                crate::gateway::request::ToolCallCapture::default(),
            ))
        });
        let completion_native_template = if completion_native_response.is_some() {
            request
        } else {
            Default::default()
        };
        let completion_local_key = local_key_id.clone();
        let discovery_progress = discovery.as_ref().map(|discovery| {
            Arc::new(Mutex::new(basis_points::discovery::DiscoveryProgress {
                upstream_error: None,
                cooldown_hint: Default::default(),
                budget: discovery.budget.clone(),
                tool_use: initial_event.tool_use.clone(),
                request_payload: initial_event
                    .routing
                    .as_ref()
                    .and_then(|routing| routing.transport.as_ref())
                    .and_then(|transport| transport.request_payload.clone()),
                socket: None,
                headers: None,
            }))
        });
        let completion_settlement = Arc::new(completion::StreamCompletionSettlement {
            discovery_progress: discovery_progress.clone(),
            block_degraded_at_open: expected_model.is_some(),
            route: route.clone(),
            _cache_context_observation: route.cache_context_observation.clone(),
            upstream_usage,
            lease,
            runtime: completion_runtime,
            candidate_id: completion_candidate_id,
            model: completion_model,
            headers: completion_headers,
            prompt_affinity: completion_prompt_affinity,
            uses_response_affinity: completion_uses_response_affinity,
            native_response: completion_native_response_for_callback,
            tool_call_capture: tool_call_capture.clone(),
            native_template: completion_native_template,
            local_key: completion_local_key,
            store_native_interaction,
        });
        let discovery_settlement = completion_settlement.clone();
        let interactions_affinity = native_interactions.then(|| completion_settlement.clone());
        let completion: CompletionCallback = Arc::new(move |event, response_id, hint| {
            completion_settlement.settle(event, response_id, hint);
        });
        let input = if let Some(discovery) = discovery {
            StreamInput::Responses(basis_points::discovery::translate_stream(
                first,
                remaining,
                discovery,
                discovery_settlement,
                discovery_progress.expect("discovery progress is configured"),
                initial_event.clone(),
                started,
            ))
        } else {
            StreamInput::wire(first, remaining)
        };
        let input = if let Some(request) = basis_points_request {
            StreamInput::Responses(basis_points::translate_stream(input, request))
        } else {
            input
        };
        let combined: UpstreamStream = match adapter_request.into_stream_bridge() {
            Some(bridge) => {
                let continuation_runtime = runtime.clone();
                let continuation_key = local_key_id.clone();
                let continuation_route = route.clone();
                Box::pin(bridge_adapter_stream(
                    input,
                    bridge,
                    client_wire_api,
                    move |response| {
                        continuation_runtime.save_adapter_response_for_route(
                            &continuation_key,
                            &continuation_route,
                            &response,
                            now_ms(),
                        );
                    },
                ))
            }
            None => input.into_wire(),
        };
        let mut usage_stream = UsageStream::with_runtime(
            combined,
            runtime,
            initial_event,
            started,
            completion,
            completion_native_response,
        );
        usage_stream.tool_call_capture = tool_call_capture;
        usage_stream.interactions_affinity = interactions_affinity;
        usage_stream.message_thread_response = capture_message_thread.then(Default::default);
        usage_stream.native_timing = native_timing;
        usage_stream.expected_model = adapter_is_passthrough.then_some(expected_model).flatten();
        let origin = route_error_origin(&route);
        let mut streamed_response =
            proxy_sse_response(status, &headers, Body::from_stream(usage_stream));
        attach_stream_diagnostics(&mut streamed_response, origin, &request_id);
        streamed_response
    }
}

mod usage_stream;

use usage_stream::UsageStream;

#[cfg(test)]
mod tests;
