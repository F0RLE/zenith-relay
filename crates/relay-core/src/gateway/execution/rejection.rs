use super::super::continuation::{
    RESPONSE_CONTINUATION_UNAVAILABLE_CODE, RESPONSE_CONTINUATION_UNAVAILABLE_MESSAGE,
};
use super::super::errors::{
    AttemptFailure, PreservedUpstreamError, RejectionBody, api_error, api_error_with_parameter,
    preserved_error_details,
};
use super::super::response::{
    attach_retry_advice, emit_usage, populate_decoded_tokens, proxy_error_response,
    route_error_origin,
};
use super::super::turn_state::relay_account_response_header;
use super::state::RetryState;
use crate::protocol::message_threads::{NOT_FOUND, UNSUPPORTED};
use crate::runtime::{CandidateLease, ExecutorRoute};
use crate::usage::UpstreamErrorDetails;
use crate::{
    AdapterError, DefaultServiceTier, ErrorOrigin, GatewayRuntime, UsageEvent, UsageTransport,
    WireApi,
};
use axum::body::Body;
use axum::http::{HeaderMap, Response, StatusCode};
use serde_json::json;
use std::time::Instant;

#[cfg(test)]
mod tests;

pub(super) fn observe_upstream_rejection(
    event: &mut UsageEvent,
    body: &RejectionBody<'_>,
    failure: &AttemptFailure,
    response_headers: &HeaderMap,
) -> Option<PreservedUpstreamError> {
    populate_decoded_tokens(event, body.bytes(), body.json());
    event.error_category = Some(failure.category.to_owned());
    event.record_returned_failure(failure.execution.certainty);
    let details = body.error_details(Some(event.http_status));
    // Header request IDs belong in telemetry, not the preserved client message.
    let preserved = if body.ambiguous_json() {
        None
    } else {
        preserved_error_details(failure.status, failure.category, &details)
    };
    event.upstream_error = Some(details.with_response_headers(response_headers));
    preserved
}

pub(super) fn record_retry_selection(
    runtime: &GatewayRuntime,
    retry: &mut RetryState,
    mut event: UsageEvent,
    failure: AttemptFailure,
    origin: ErrorOrigin,
) {
    if let Some(routing) = event.routing.as_mut() {
        routing.attempt_outcome = Some(crate::AttemptOutcome::RetrySelection);
    }
    emit_usage(runtime, event);
    retry.remember_failure(failure, origin);
}

pub(super) fn proxy_route_rejection(
    route: &ExecutorRoute,
    wire_status: StatusCode,
    response_headers: &HeaderMap,
    body: &[u8],
    failure: &AttemptFailure,
    request_id: &str,
    client_headers: &HeaderMap,
) -> Response<Body> {
    let mut response = proxy_error_response(
        wire_status,
        response_headers,
        body,
        route_error_origin(route),
        failure.category,
        Some(request_id),
        failure.downstream_retry_advice(),
    );
    if route.account_id.is_some() {
        relay_account_response_header(client_headers, response_headers, &mut response);
    }
    response
}

/// A local rejection has no selected route, physical send, or token usage.
pub(in crate::gateway) struct RejectedRequest<'a> {
    pub request_id: &'a str,
    pub attempt: u16,
    pub local_key_id: &'a str,
    pub requested_model: &'a str,
    pub resolved_model: Option<&'a str>,
    pub client_context_id: Option<&'a str>,
    pub wire_api: WireApi,
    pub transport: UsageTransport,
    pub service_tier: DefaultServiceTier,
}

impl RejectedRequest<'_> {
    pub(super) fn respond_adapter(
        &self,
        runtime: &GatewayRuntime,
        error: AdapterError,
        started: Instant,
    ) -> Response<Body> {
        self.record_adapter(runtime, &error, started);
        adapter_error_response(error, Some(self.request_id))
    }

    pub(in crate::gateway) fn record_adapter(
        &self,
        runtime: &GatewayRuntime,
        error: &AdapterError,
        started: Instant,
    ) {
        let status = adapter_error_status(error).as_u16();
        let mut event = self.event(status, error.code(), started);
        let mut details = adapter_error_details(error, status);
        details.reasoning_rejection = error.reasoning_rejection();
        details.native_replay_miss = error.native_replay_miss();
        details.continuation_mismatch =
            error
                .mismatch_reason()
                .map(|reason| crate::usage::ContinuationRejection {
                    reason,
                    runtime_retired: runtime.is_retired(),
                });
        event.upstream_error = Some(details);
        emit_usage(runtime, event);
    }

    pub(super) fn respond_continuation(
        &self,
        runtime: &GatewayRuntime,
        started: Instant,
    ) -> Response<Body> {
        self.record_continuation(runtime, started);
        api_error(
            StatusCode::CONFLICT,
            RESPONSE_CONTINUATION_UNAVAILABLE_MESSAGE,
            RESPONSE_CONTINUATION_UNAVAILABLE_CODE,
        )
    }

    pub(in crate::gateway) fn record_continuation(
        &self,
        runtime: &GatewayRuntime,
        started: Instant,
    ) {
        let status = StatusCode::CONFLICT.as_u16();
        let mut event = self.event(status, RESPONSE_CONTINUATION_UNAVAILABLE_CODE, started);
        event.upstream_error = Some(UpstreamErrorDetails::from_value(
            Some(status),
            &json!({"error": {
                "code": RESPONSE_CONTINUATION_UNAVAILABLE_CODE,
                "type": "relay_continuation",
                "message": RESPONSE_CONTINUATION_UNAVAILABLE_MESSAGE
            }}),
        ));
        emit_usage(runtime, event);
    }

    fn event(&self, http_status: u16, code: &str, started: Instant) -> UsageEvent {
        UsageEvent {
            request_id: self.request_id.to_owned(),
            attempt: self.attempt,
            local_key_id: self.local_key_id.to_owned(),
            source_id: "relay".to_owned(),
            candidate_id: None,
            account_id: None,
            account_token_generation: None,
            account_token_revision: None,
            client_context_id: self.client_context_id.map(str::to_owned),
            routing: None,
            requested_model: Some(self.requested_model.to_owned()),
            resolved_model: self.resolved_model.map(str::to_owned),
            requested_reasoning_effort: None,
            effective_reasoning_effort: None,
            wire_api: self.wire_api,
            transport: self.transport,
            service_tier: self.service_tier,
            applied_service_tier: None,
            success: false,
            http_status,
            error_category: Some(code.to_owned()),
            tool_use: Default::default(),
            cooldown_scope: None,
            retry_at_ms: None,
            consecutive_failures: None,
            latency_ms: started.elapsed().as_millis() as u64,
            ttft_ms: None,
            generation_ms: None,
            input_tokens: None,
            cached_input_tokens: None,
            cache_write_input_tokens: None,
            cache_write_ttl: None,
            reasoning_tokens: None,
            output_tokens: None,
            total_tokens: None,
            upstream_error: None,
            quota_snapshot: None,
            image_usage: None,
        }
    }
}

fn adapter_error_status(error: &AdapterError) -> StatusCode {
    match error.code() {
        NOT_FOUND => StatusCode::NOT_FOUND,
        RESPONSE_CONTINUATION_UNAVAILABLE_CODE => StatusCode::CONFLICT,
        _ if error.is_upstream_failure() => StatusCode::BAD_GATEWAY,
        _ => StatusCode::BAD_REQUEST,
    }
}

fn adapter_error_message(error: &AdapterError) -> String {
    error
        .parameter()
        .map(|parameter| format!("{error} (parameter: {parameter})"))
        .unwrap_or_else(|| error.to_string())
}

// Only fixed labels and numeric parse coordinates enter this diagnostic.
fn adapter_error_details(error: &AdapterError, status: u16) -> UpstreamErrorDetails {
    UpstreamErrorDetails::from_value(
        Some(status),
        &json!({"error": {
            "code": error.code(), "type": "relay_adapter", "message": adapter_error_message(error),
            "param": error.parameter()
        }}),
    )
}

/// Conversion failed after a send. Preserve observed usage and the provider's
/// original error details rather than turning it into a local rejection.
pub(super) fn mark_adapter_failure(mut event: UsageEvent, error: &AdapterError) -> UsageEvent {
    if error.is_upstream_failure() && event.upstream_error.is_none() {
        event.upstream_error = Some(adapter_error_details(error, event.http_status));
    }
    event.success = false;
    event.http_status = StatusCode::BAD_GATEWAY.as_u16();
    event.error_category = Some(error.code().to_owned());
    if let Some(routing) = event.routing.as_mut() {
        routing.attempt_outcome = Some(crate::AttemptOutcome::ReturnedFailure);
    }
    event
}

/// Finish an attempted request when adaptation cannot continue.
pub(super) fn reject_adapter_attempt(
    runtime: &GatewayRuntime,
    lease: &CandidateLease,
    event: UsageEvent,
    error: AdapterError,
    origin: ErrorOrigin,
) -> Response<Body> {
    let event = mark_adapter_failure(event, &error);
    let response = adapter_error_response_for_origin(error, origin, Some(&event.request_id));
    emit_usage(runtime, event);
    lease.settle_rotation_terminal(super::super::now_ms());
    response
}

pub(in crate::gateway) fn adapter_error_response(
    error: AdapterError,
    request_id: Option<&str>,
) -> Response<Body> {
    adapter_error_response_for_origin(error, ErrorOrigin::Relay, request_id)
}

pub(super) fn adapter_error_response_for_origin(
    error: AdapterError,
    origin: ErrorOrigin,
    request_id: Option<&str>,
) -> Response<Body> {
    let status = adapter_error_status(&error);
    if matches!(
        error.code(),
        NOT_FOUND | UNSUPPORTED | crate::error_codes::THREAD_FINGERPRINT_MISMATCH
    ) {
        return crate::gateway::continuation::messages::error_response(
            status,
            error.message(),
            Some(error.code()),
            request_id,
        );
    }
    let upstream_failure = error.is_upstream_failure();
    let mut response = api_error_with_parameter(
        status,
        &adapter_error_message(&error),
        error.code(),
        error.code(),
        if upstream_failure {
            origin
        } else {
            ErrorOrigin::Relay
        },
        request_id,
        error.parameter(),
    );
    // A retry would repeat a generation or resend history this route cannot use.
    if upstream_failure || error.code() == crate::error_codes::ADAPTER_COMPACTION_UNSUPPORTED {
        attach_retry_advice(&mut response, Some(false));
    }
    if !upstream_failure {
        // Pass the typed error through the internal HTTP-to-WebSocket bridge.
        response.extensions_mut().insert(error);
    }
    response
}
