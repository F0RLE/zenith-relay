use super::super::rejection::{
    adapter_error_response_for_origin, mark_adapter_failure, reject_adapter_attempt,
};
use super::super::state::AttemptState;
use super::prelude::*;
use super::recovery::{BodyDelivery, BodyRecovery};
use super::translate::{ClientRendering, ClientWireBody, translate_completed_response};
use crate::gateway::response::{CompletedResponseBody, populate_decoded_tokens};
use crate::gateway::terminal::settle_successful_attempt;
use crate::protocol::completion::ResponseCompletion;

pub(super) enum CompletionStep {
    Continue,
    Respond(Response<Body>),
}

pub(super) struct BufferedCompletionInput<'a> {
    pub(super) upstream: reqwest::Response,
    pub(super) runtime: &'a GatewayRuntime,
    pub(super) lease: &'a CandidateLease,
    pub(super) route: &'a crate::runtime::ExecutorRoute,
    pub(super) source_model: &'a str,
    pub(super) request_id: &'a str,
    pub(super) attempt: u16,
    pub(super) key: &'a AuthenticatedKey,
    pub(super) reasoning_effort: &'a ReasoningEffortDiagnostics,
    pub(super) requested_model: &'a str,
    pub(super) tool_use: &'a crate::usage::ToolUseDiagnostics,
    pub(super) started: Instant,
    pub(super) status: StatusCode,
    pub(super) response_headers: &'a HeaderMap,
    pub(super) account_route: bool,
    pub(super) client_wire_api: WireApi,
    pub(super) request: &'a mut Value,
    pub(super) adapter_is_passthrough: bool,
    pub(super) state: &'a mut AttemptState,
    pub(super) has_previous_response_id: bool,
    pub(super) basis_points_request: &'a Option<super::super::basis_points::PreparedClientRequest>,
    pub(super) stream: bool,
    pub(super) adapter_request: PreparedAdapterRequest,
    pub(super) selected_error_origin: ErrorOrigin,
    pub(super) response_affinity_hit: bool,
    pub(super) prompt_affinity_key: &'a Option<String>,
    pub(super) summarize: bool,
    pub(super) client_stream: bool,
    pub(super) forwarded_headers: &'a HeaderMap,
}

/// Buffer one successful upstream body and translate it for the client.
/// A recoverable rejection continues the attempt loop instead of responding.
pub(super) async fn complete_buffered_response(
    input: BufferedCompletionInput<'_>,
) -> CompletionStep {
    let BufferedCompletionInput {
        upstream,
        runtime,
        lease,
        route,
        source_model,
        request_id,
        attempt,
        key,
        reasoning_effort,
        requested_model,
        tool_use,
        started,
        status,
        response_headers,
        account_route,
        client_wire_api,
        request,
        adapter_is_passthrough,
        state,
        has_previous_response_id,
        basis_points_request,
        stream,
        adapter_request,
        selected_error_origin,
        response_affinity_hit,
        prompt_affinity_key,
        summarize,
        client_stream,
        forwarded_headers,
    } = input;
    let usage = |success, http_status, error_category| {
        usage_event(
            UsageAttempt {
                request_id,
                attempt,
                local_key_id: &key.id,
                route,
                reasoning_effort: Some(reasoning_effort),
                requested_model,
                tool_use: tool_use.clone(),
            },
            success,
            http_status,
            error_category,
            started.elapsed().as_millis() as u64,
        )
    };
    let mut timing = crate::gateway::response::BufferedResponseTiming::default();
    let CompletedResponseBody {
        original,
        json: completion_body,
        buffer,
    } = match read_completed_body(
        upstream,
        CompletedBodyRead {
            recovery: BodyRecovery {
                runtime,
                lease,
                route,
                response_headers,
                status,
                request_id,
                local_key_id: &key.id,
                request,
                state,
                client_wire_api,
                stream,
                has_previous_response_id,
                response_affinity_hit,
                selected_error_origin,
            },
            source_model,
            account_route,
            started,
            attempt,
        },
        &usage,
        &mut timing,
    )
    .await
    {
        Ok(body) => body,
        Err(step) => return step,
    };
    let completion = completion_body
        .as_ref()
        .map(|body| {
            ResponseCompletion::for_protocol(
                if account_route {
                    WireApi::Responses
                } else {
                    route.adapter.upstream_protocol(client_wire_api).wire_api()
                },
                body,
            )
        })
        .unwrap_or(ResponseCompletion::Invalid);
    let completed = completion == ResponseCompletion::Completed;
    let mut event = usage(
        completed,
        status.as_u16(),
        (!completed).then(|| error_codes::RESPONSE_INCOMPLETE.to_string()),
    );
    if let Some(body) = completion_body.as_ref()
        && basis_points_request.is_some()
        && event.tool_use.upstream_tool_call_count.is_none()
    {
        event.tool_use.observe_upstream_response(body);
    }
    timing.apply(&mut event);
    // Accounting reads the actual upstream counters before translation.
    populate_decoded_tokens(
        &mut event,
        original.as_deref().unwrap_or_default(),
        completion_body.as_ref(),
    );
    if basis_points_request.is_some() {
        // Raw provider calls are not executable client output before validation.
        event.tool_use.tool_call_count = 0;
        event.tool_use.text_output = false;
        event.tool_use.finish();
    }
    let Some(upstream_json) = completion_body.filter(|_| completion.is_terminal()) else {
        let error = AdapterError::upstream_response_invalid();
        emit_usage(runtime, mark_adapter_failure(event, &error));
        lease.settle_rotation_unknown(now_ms());
        return CompletionStep::Respond(adapter_error_response_for_origin(
            error,
            selected_error_origin,
            Some(request_id),
        ));
    };
    let upstream_thread_id = route
        .message_thread
        .as_ref()
        .and_then(|_| crate::protocol::message_threads::response_id(&upstream_json))
        .map(str::to_owned);
    let rendering = if summarize {
        ClientRendering::Compact {
            stream: client_stream && (account_route || !adapter_is_passthrough),
        }
    } else if stream
        && (basis_points_request.is_some() || route.account_transport == AccountTransport::Siwc)
    {
        ClientRendering::ResponsesStream
    } else {
        ClientRendering::Json
    };
    let translated = match translate_completed_response(
        adapter_request,
        upstream_json,
        original,
        basis_points_request.as_ref(),
        rendering,
    ) {
        Ok(response) => response,
        Err(error) => {
            return CompletionStep::Respond(reject_adapter_attempt(
                runtime,
                lease,
                event,
                error,
                selected_error_origin,
            ));
        }
    };
    let client_json = translated.json();
    if basis_points_request.is_some() {
        event.tool_use.set_terminal_response(client_json);
        event
            .tool_use
            .observe_tool_calls_ready(started.elapsed().as_millis() as u64);
    }
    if completed
        && let Some(transport) = event
            .routing
            .as_mut()
            .and_then(|routing| routing.transport.as_mut())
    {
        transport.client_response_ready_ms = Some(started.elapsed().as_millis() as u64);
    }
    if completed {
        settle_successful_attempt(lease, &mut event);
        runtime.bind_prompt_affinity_for_lease(prompt_affinity_key.as_deref(), lease, now_ms());
    } else {
        lease.settle_rotation_terminal(now_ms());
    }
    emit_usage(runtime, event);
    if completed && let Some(response) = translated.translation() {
        runtime.save_adapter_response_for_route(&key.id, route, response, now_ms());
    }
    if adapter_is_passthrough && client_wire_api == WireApi::Gemini {
        crate::gateway::continuation::gemini::bind_response(
            runtime,
            &key.id,
            route,
            request,
            client_json,
            now_ms(),
        );
    }
    if adapter_is_passthrough && client_wire_api == WireApi::GeminiInteractions {
        crate::gateway::continuation::interactions::bind_response(
            runtime,
            &key.id,
            route,
            request["store"] != false,
            client_json,
            now_ms(),
        );
    }
    if route.message_thread.is_some() {
        if let Some(id) = upstream_thread_id.as_deref() {
            runtime.bind_message_thread_response(route, id, now_ms());
        }
    } else if completed && client_wire_api == WireApi::Responses {
        bind_responses_turn(
            runtime,
            &key.id,
            route,
            request,
            source_model,
            client_json,
            adapter_is_passthrough,
        );
    } else if completed {
        let mut calls = crate::gateway::request::ToolCallCapture::default();
        calls.observe(client_json, client_wire_api);
        calls.bind(runtime, &key.id, route, now_ms());
    }
    CompletionStep::Respond(buffered_client_response(
        status,
        response_headers,
        forwarded_headers,
        translated.wire,
        buffer,
        account_route,
        adapter_is_passthrough,
    ))
}

fn buffered_client_response(
    status: StatusCode,
    response_headers: &HeaderMap,
    forwarded_headers: &HeaderMap,
    wire: ClientWireBody,
    buffer: crate::gateway::buffers::Charge,
    account_route: bool,
    adapter_is_passthrough: bool,
) -> Response<Body> {
    let account_headers = matches!(&wire, ClientWireBody::ResponsesStream(_))
        || (account_route && adapter_is_passthrough);
    let stream = !matches!(&wire, ClientWireBody::Json(_));
    let bytes = match wire {
        ClientWireBody::ResponsesStream(bytes)
        | ClientWireBody::CompactStream(bytes)
        | ClientWireBody::Json(bytes) => bytes,
    };
    let Ok(body) = buffer.into_body(bytes) else {
        return crate::gateway::buffers::undeliverable();
    };
    let mut response = if stream {
        proxy_sse_response(status, response_headers, body)
    } else if account_route || !adapter_is_passthrough {
        proxy_json_response(status, response_headers, body)
    } else {
        proxy_response(status, response_headers, body)
    };
    if account_headers {
        relay_account_response_header(forwarded_headers, response_headers, &mut response);
    }
    response
}

struct CompletedBodyRead<'a> {
    recovery: BodyRecovery<'a>,
    source_model: &'a str,
    account_route: bool,
    started: Instant,
    attempt: u16,
}

#[allow(clippy::result_large_err)]
async fn read_completed_body(
    upstream: reqwest::Response,
    read: CompletedBodyRead<'_>,
    usage: &impl Fn(bool, u16, Option<String>) -> UsageEvent,
    timing: &mut crate::gateway::response::BufferedResponseTiming,
) -> Result<CompletedResponseBody, CompletionStep> {
    let CompletedBodyRead {
        recovery,
        source_model,
        account_route,
        started,
        attempt,
    } = read;
    let observed_timing = upstream
        .extensions()
        .get::<crate::gateway::response::BufferedResponseTiming>()
        .copied();
    let expected_model = (account_route && recovery.runtime.block_degraded_routes_enabled())
        .then_some(recovery.route.source_model.as_str());
    let pending_usage = Some(crate::gateway::response::PendingUsageObservation::new(
        recovery.runtime,
        recovery.request_id,
        attempt,
    ));
    let collected = if recovery.route.account_transport == AccountTransport::ExcelBasisPoints {
        super::super::super::response::collect_basis_points_response(
            upstream,
            expected_model,
            started,
            timing,
            pending_usage,
        )
        .await
    } else {
        let prewarm = recovery.route.account_transport == AccountTransport::Siwc
            && (recovery.request.get("generate") == Some(&Value::Bool(false))
                || recovery.request.pointer("/prompt_cache_options/prewarm")
                    == Some(&Value::Bool(true)));
        collect_upstream_response(
            upstream,
            account_route,
            expected_model,
            prewarm,
            started,
            timing,
            pending_usage,
        )
        .await
    };
    if let Some(observed) = observed_timing {
        // Discovery already consumed the live stream; synthetic-body collection
        // must not replace its timestamps, including on later validation errors.
        *timing = observed;
    }
    match collected {
        Ok(body) => Ok(body),
        Err(failure) => Err(recovery
            .recover(
                *failure,
                BodyDelivery::Buffered {
                    source_model,
                    timing,
                },
                |status, category| usage(false, status, category),
            )
            .map_or(CompletionStep::Continue, CompletionStep::Respond)),
    }
}
