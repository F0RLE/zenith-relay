use super::super::super::errors::{
    AttemptFailure, RejectionBody, TRANSIENT_COOLDOWN_MS, apply_failure_state,
    can_retry_http_rejection, settle_attempt_failure, settle_image_capability_failure,
};
use super::super::super::now_ms;
use super::super::super::response::{
    emit_usage, populate_decoded_tokens, proxy_json_response, route_error_origin,
};
use super::super::super::terminal::settle_successful_attempt;
use super::super::account::{ImageAttempt, image_capability_unavailable};
use super::super::{
    PreparedImageRequest,
    native::{ImageEnvelope, normalize_response},
};
use super::{INCOMPLETE_IMAGE, ImageAttemptStep, attempt_error_response};
use crate::GatewayRuntime;
use crate::error_codes;
use crate::runtime::{CandidateLease, ExecutorRoute};
use axum::body::Body;
use axum::http::{HeaderMap, StatusCode};

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_collected_image(
    runtime: &GatewayRuntime,
    lease: &CandidateLease,
    route: &ExecutorRoute,
    prepared: &PreparedImageRequest,
    observed: ImageAttempt<'_>,
    status: StatusCode,
    unproven_authorization: bool,
    response_headers: HeaderMap,
    bytes: Vec<u8>,
) -> ImageAttemptStep {
    if !status.is_success() {
        let body = RejectionBody::new(&bytes);
        let mut failure = AttemptFailure::from_rejection(status, &body, Some(&response_headers))
            .with_rejection_veto(unproven_authorization);
        let envelope = serde_json::from_slice::<ImageEnvelope<'_>>(&bytes).ok();
        if envelope
            .as_ref()
            .is_some_and(ImageEnvelope::has_generation_evidence)
        {
            failure.execution = crate::scheduler::rotation::ExecutionObservation::accepted();
        } else if envelope.is_none()
            && failure.execution.certainty
                == crate::scheduler::rotation::ExecutionCertainty::NotSent
        {
            // A malformed image envelope cannot prove that no output was produced.
            failure.execution = crate::scheduler::rotation::ExecutionObservation::unknown();
        }
        super::super::super::errors::apply_degraded_route_policy(runtime, &mut failure);
        let capability_failure = body.json().is_some_and(image_capability_unavailable);
        let capability_rejection = capability_failure && failure.execution.is_pre_execution();
        let retry = route.account_transport != crate::runtime::AccountTransport::ExcelBasisPoints
            && can_retry_http_rejection(
                route.account_transport,
                status,
                &failure,
                false,
                capability_failure,
            );
        let failure_state = if capability_rejection {
            settle_image_capability_failure(
                runtime,
                lease,
                &prepared.resolved_model,
                TRANSIENT_COOLDOWN_MS,
            )
        } else {
            settle_attempt_failure(
                runtime,
                lease,
                &prepared.resolved_model,
                &failure,
                &response_headers,
            )
        };
        let mut event = observed.event(
            false,
            status,
            Some(if capability_rejection {
                error_codes::IMAGE_GENERATION_NOT_ENABLED.to_string()
            } else {
                failure.category.to_string()
            }),
        );
        populate_decoded_tokens(&mut event, body.bytes(), body.json());
        super::super::diagnostics::observe_response(runtime, &mut event, &bytes);
        if let Some(envelope) = envelope {
            envelope.observe_usage(&mut event);
            if let Some(image_usage) = event.image_usage.as_mut() {
                image_usage.generated_images = envelope.output_count() as u64;
            }
        }
        event.upstream_error = Some(body.error_details(Some(status.as_u16())));
        apply_failure_state(&mut event, failure_state);
        if !retry {
            event.record_returned_failure(failure.execution.certainty);
            if let Some(transport) = event.routing.as_mut().and_then(|r| r.transport.as_mut()) {
                transport.downstream_http_status = Some(status.as_u16());
            }
        }
        emit_usage(runtime, event);
        if retry {
            return ImageAttemptStep::Retry(failure);
        }
        let origin = route_error_origin(route).for_category(failure.category);
        let error_response = super::super::super::response::proxy_error_response(
            status,
            &response_headers,
            &bytes,
            origin,
            failure.category,
            Some(observed.request_id),
            failure.downstream_retry_advice(),
        );
        return ImageAttemptStep::Respond(error_response);
    }

    let mut event = observed.event(false, status, None);
    super::super::diagnostics::observe_response(runtime, &mut event, &bytes);
    let error = match serde_json::from_slice::<ImageEnvelope<'_>>(&bytes) {
        Ok(envelope) => {
            envelope.observe_usage(&mut event);
            if let Some(image_usage) = event.image_usage.as_mut() {
                image_usage.generated_images = envelope.output_count() as u64;
            }
            if envelope.error.is_some() {
                event.upstream_error =
                    Some(crate::usage::UpstreamErrorDetails::from_response_body(
                        Some(status.as_u16()),
                        &bytes,
                    ));
                Some(error_codes::STREAM_ERROR)
            } else if (envelope.output_count() as u64)
                < prepared
                    .fields
                    .get("n")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(1)
            {
                Some(error_codes::IMAGE_OUTPUT_MISSING)
            } else {
                None
            }
        }
        Err(_) => Some(error_codes::STREAM_INVALID),
    };
    if let Some(category) = error {
        // An accepted but missing/invalid result is never safe to replay.
        lease.settle_rotation_unknown(now_ms());
        event.http_status = 502;
        event.error_category = Some(category.to_owned());
        if let Some(routing) = event.routing.as_mut() {
            routing.attempt_outcome = Some(crate::AttemptOutcome::ExecutionUncertain);
            if let Some(transport) = routing.transport.as_mut() {
                transport.downstream_http_status = Some(502);
            }
        }
        emit_usage(runtime, event);
        return ImageAttemptStep::Respond(attempt_error_response(
            AttemptFailure {
                message: INCOMPLETE_IMAGE,
                ..AttemptFailure::stream(category)
            },
            None,
            route_error_origin(route),
            observed.request_id,
        ));
    }
    event.success = true;
    let response = proxy_json_response(
        status,
        &response_headers,
        Body::from(normalize_response(
            bytes,
            &prepared.response_format,
            prepared
                .fields
                .get("output_format")
                .and_then(serde_json::Value::as_str),
        )),
    );
    if let Some(transport) = event
        .routing
        .as_mut()
        .and_then(|routing| routing.transport.as_mut())
    {
        transport.downstream_http_status = Some(status.as_u16());
        transport.client_response_ready_ms = Some(observed.started.elapsed().as_millis() as u64);
    }
    settle_successful_attempt(lease, &mut event);
    emit_usage(runtime, event);
    ImageAttemptStep::Respond(response)
}
