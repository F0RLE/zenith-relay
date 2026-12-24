use super::super::errors::{
    AttemptFailure, EventEvidence, RejectionBody, UpstreamEvent, preserved_error_details,
};
use super::super::served_model::served_model_is_rejected;
use super::super::streaming::{TerminalEvent, has_response_generation_evidence, parse_sse_event};
use super::super::terminal::TerminalOutcome;
use super::failure::UpstreamBodyFailure;
use crate::error_codes;
use crate::gateway::buffers::{Charge, DESKTOP_BUFFERS, MAX_BUFFERED_REPLY};
use crate::protocol::completion::ResponseCompletion;
use crate::protocol::sse::EventCursor;
use crate::transport::BodyReadFailure;
use futures_util::StreamExt;
use serde_json::Value;
use std::time::{Duration, Instant};

mod sse;
pub(in crate::gateway) use sse::AccountSseCompletion;

pub(in crate::gateway) fn has_generation_evidence_body(body: &RejectionBody<'_>) -> bool {
    if let Some(payload) = body.json() {
        return has_response_generation_evidence(payload);
    }
    let bytes = body.bytes();
    let mut frames = EventCursor::default();
    while let Some(frame) = frames.next(bytes) {
        if parse_sse_event(frame).has_generation_evidence() {
            return true;
        }
    }
    false
}

/// An interrupted transport cannot prove rejection while its body is unparsed.
pub(in crate::gateway) fn has_complete_rejection_body(body: &RejectionBody<'_>) -> bool {
    if body.json().is_some() {
        return body.strict_json().is_some_and(is_json_rejection);
    }
    let bytes = body.bytes();
    let mut frames = EventCursor::default();
    while let Some(frame) = frames.next(bytes) {
        let event = parse_sse_event(frame);
        if event.has_data
            && (!event.valid
                || crate::strict_json::validate_slice(&crate::protocol::sse_data(frame)).is_err())
        {
            return false;
        }
        match event.outcome {
            Some(TerminalOutcome::Failure) => {
                return event.event_payload.as_ref().is_some_and(is_json_rejection)
                    && bytes[frames.consumed()..].trim_ascii().is_empty();
            }
            Some(_) => return false,
            None => {}
        }
    }
    false
}

/// A non-success status is not permission to renew a credential and resend
/// output-bearing or ambiguous generation responses.
pub(crate) fn proves_text_authorization_rejection(bytes: &[u8]) -> bool {
    let body = RejectionBody::new(bytes);
    body.strict_json().is_some_and(|payload| {
        is_json_rejection(payload) && !has_response_generation_evidence(payload)
    })
}

fn is_json_rejection(payload: &Value) -> bool {
    let nonempty_text = |value: &Value| value.as_str().is_some_and(|text| !text.trim().is_empty());
    let rejection_fields = |value: &Value| {
        ["code", "type", "message"]
            .into_iter()
            .filter_map(|field| value.get(field))
            .any(nonempty_text)
    };
    if ["/status", "/response/status"].iter().any(|path| {
        matches!(
            payload.pointer(path).and_then(Value::as_str),
            Some("queued" | "in_progress" | "completed" | "incomplete")
        )
    }) {
        return false;
    }
    ["/error", "/detail", "/body/error", "/response/error"]
        .into_iter()
        .filter_map(|path| payload.pointer(path))
        .any(|error| nonempty_text(error) || rejection_fields(error))
        || payload.get("code").is_some_and(nonempty_text)
        || payload.get("error_code").is_some_and(nonempty_text)
        || payload["type"] == "error" && payload.get("message").is_some_and(nonempty_text)
}

#[derive(Clone, Copy, Default)]
pub(in crate::gateway) struct BufferedResponseTiming {
    first_output_ms: Option<u64>,
    first_reasoning_ms: Option<u64>,
    finished_ms: Option<u64>,
}

impl BufferedResponseTiming {
    pub(in crate::gateway) fn observe(&mut self, event: &TerminalEvent, elapsed_ms: u64) {
        if event.valid
            && self.first_reasoning_ms.is_none()
            && let Some(payload) = &event.event_payload
        {
            let mut observation = crate::usage::StreamResponseDiagnostics::default();
            observation.observe_reasoning(payload, elapsed_ms);
            self.first_reasoning_ms = observation.upstream_reasoning_first_ms;
        }
        // Record first-token timing from live output events.
        if event.valid && event.has_output_delta() && !event.is_compaction {
            self.observe_first_output(elapsed_ms);
        }
    }

    /// Records output already validated by the full or typed delta parser.
    pub(in crate::gateway) fn observe_first_output(&mut self, elapsed_ms: u64) {
        self.first_output_ms.get_or_insert(elapsed_ms);
    }

    pub(in crate::gateway) fn finish(&mut self, elapsed_ms: u64) {
        self.finished_ms = Some(elapsed_ms);
    }

    pub(in crate::gateway) fn apply(&self, event: &mut crate::usage::UsageEvent) {
        if (self.first_reasoning_ms.is_some() || self.first_output_ms.is_some())
            && let Some(transport) = event
                .routing
                .as_mut()
                .and_then(|routing| routing.transport.as_mut())
        {
            let timing = transport.stream_response.get_or_insert_default();
            if let Some(reasoning) = self.first_reasoning_ms {
                timing.upstream_reasoning_first_ms.get_or_insert(reasoning);
            }
            if let Some(output) = self.first_output_ms {
                timing.upstream_output_first_ms.get_or_insert(output);
            }
        }
        if self.finished_ms.is_none() && self.first_output_ms.is_none() {
            // A default recorder is also used by transports it does not observe.
            // Do not erase those transports' own timing evidence.
            return;
        }
        if let Some(finished_ms) = self.finished_ms
            && let Some(transport) = event
                .routing
                .as_mut()
                .and_then(|routing| routing.transport.as_mut())
        {
            transport.upstream_response_ms = Some(finished_ms);
        }
        // On disconnect or malformed EOF, retain the raw first-output evidence
        // and use the stream settlement's elapsed time for the partial attempt.
        event.ttft_ms = self.first_output_ms;
        event.record_text_stream_timing(self.finished_ms.unwrap_or(event.latency_ms));
    }
}

pub(in crate::gateway) fn stop_basis_points_event(
    event: &[u8],
    expected_model: Option<&str>,
) -> bool {
    parse_sse_event(event).ends_buffered_account_stream(expected_model)
}

pub(in crate::gateway) struct CollectedResponse {
    bytes: Vec<u8>,
    sse: Option<AccountSseCompletion>,
    buffer: Charge,
}

#[derive(Debug)]
pub(in crate::gateway) struct CompletedResponseBody {
    /// Present only when the payload did not need SSE assembly.
    pub original: Option<Vec<u8>>,
    pub json: Option<Value>,
    pub buffer: Charge,
}

impl CollectedResponse {
    pub(in crate::gateway) fn from_bytes(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            sse: None,
            buffer: DESKTOP_BUFFERS.charge(),
        }
    }

    pub(in crate::gateway) fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Give accounting the original reply before validating the terminal.
    pub(in crate::gateway) fn complete_account_json(
        self,
        expected_model: Option<&str>,
        observe: impl FnOnce(&[u8], Option<&Value>),
    ) -> Result<(Value, Charge), Box<UpstreamBodyFailure>> {
        let json = complete_buffered_payload(&self.bytes, self.sse, true, expected_model, observe)?
            .into_json()
            .ok_or_else(|| invalid_buffered_response("response.json"))?;
        Ok((json, self.buffer))
    }

    fn complete(
        self,
        account_stream: bool,
        expected_model: Option<&str>,
    ) -> Result<CompletedResponseBody, Box<UpstreamBodyFailure>> {
        let Self { bytes, sse, buffer } = self;
        match complete_buffered_payload(&bytes, sse, account_stream, expected_model, |_, _| {}) {
            Ok(CompletedPayload::Original(json)) => Ok(CompletedResponseBody {
                original: Some(bytes),
                json,
                buffer,
            }),
            Ok(CompletedPayload::AssembledSse(json)) => Ok(CompletedResponseBody {
                original: None,
                json: Some(json),
                buffer,
            }),
            Err(mut failure) => {
                failure.partial_body = bytes;
                failure._buffer = Some(buffer);
                Err(failure)
            }
        }
    }
}

fn observe_buffered_account_frame(
    sse: &mut AccountSseCompletion,
    frame: &[u8],
    expected_model: Option<&str>,
    started: Instant,
    timing: &mut BufferedResponseTiming,
    pending: Option<&mut super::PendingUsageObservation<'_>>,
) -> bool {
    let mut event = parse_sse_event(frame);
    if let Some(pending) = pending {
        pending.observe_event(&event, frame.len());
    }
    timing.observe(&event, started.elapsed().as_millis() as u64);
    sse.observe(&mut event, expected_model)
}

pub(in crate::gateway) async fn collect_observed_account_body(
    upstream: reqwest::Response,
    idle_timeout: Option<Duration>,
    max_bytes: usize,
    expected_model: Option<&str>,
    started: Instant,
    timing: &mut BufferedResponseTiming,
    mut pending_usage: Option<&mut super::PendingUsageObservation<'_>>,
) -> Result<CollectedResponse, (BodyReadFailure, Charge)> {
    let mut sse = AccountSseCompletion::default();
    let mut buffer = DESKTOP_BUFFERS.charge();
    let bytes = buffer
        .collect(upstream, idle_timeout, max_bytes, |frame| {
            observe_buffered_account_frame(
                &mut sse,
                frame,
                expected_model,
                started,
                timing,
                pending_usage.as_deref_mut(),
            )
        })
        .await;
    timing.finish(started.elapsed().as_millis() as u64);
    match bytes {
        Ok(bytes) => Ok(CollectedResponse {
            bytes,
            sse: Some(sse),
            buffer,
        }),
        Err(error) => Err((error, buffer)),
    }
}

pub(in crate::gateway) async fn collect_basis_points_response(
    upstream: reqwest::Response,
    expected_model: Option<&str>,
    started: Instant,
    timing: &mut BufferedResponseTiming,
    mut pending_usage: Option<super::PendingUsageObservation<'_>>,
) -> Result<CompletedResponseBody, Box<UpstreamBodyFailure>> {
    let observed = collect_observed_account_body(
        upstream,
        crate::transport::basis_points_progress_timeout(),
        MAX_BUFFERED_REPLY,
        expected_model,
        started,
        timing,
        pending_usage.as_mut(),
    )
    .await;
    observed
        .map_err(|(error, buffer)| {
            if error.limited {
                return buffer_failure(error.bytes, buffer);
            }
            let category = if error.timed_out {
                error_codes::STREAM_IDLE_TIMEOUT
            } else {
                error_codes::UPSTREAM_BODY
            };
            Box::new(UpstreamBodyFailure {
                partial_body: error.bytes,
                _buffer: Some(buffer),
                ..AttemptFailure::stream(category).into()
            })
        })?
        .complete(true, expected_model)
}

/// Inspect account SSE before buffering, retaining arrival timing independently
/// of client delivery and preserving bootstrap rejection/ownership semantics.
pub(in crate::gateway) async fn collect_upstream_response(
    upstream: reqwest::Response,
    account_stream: bool,
    expected_model: Option<&str>,
    prewarm: bool,
    started: Instant,
    timing: &mut BufferedResponseTiming,
    pending_usage: Option<super::PendingUsageObservation<'_>>,
) -> Result<CompletedResponseBody, Box<UpstreamBodyFailure>> {
    let body = read_upstream_body(
        upstream,
        account_stream,
        expected_model,
        prewarm,
        started,
        timing,
        pending_usage,
    )
    .await;
    // Finish at the upstream boundary, before validation or synthetic client SSE.
    timing.finish(started.elapsed().as_millis() as u64);
    body?.complete(account_stream, expected_model)
}

async fn read_upstream_body(
    upstream: reqwest::Response,
    account_stream: bool,
    expected_model: Option<&str>,
    prewarm: bool,
    started: Instant,
    timing: &mut BufferedResponseTiming,
    mut pending_usage: Option<super::PendingUsageObservation<'_>>,
) -> Result<CollectedResponse, Box<UpstreamBodyFailure>> {
    let is_sse = crate::transport::has_event_stream_content_type(upstream.headers());
    let mut buffer = DESKTOP_BUFFERS.charge();
    if is_sse && account_stream {
        let mut sse = AccountSseCompletion::default();
        let opened = super::super::streaming::bootstrap_observed_stream(
            upstream,
            expected_model,
            false,
            crate::protocol::sse::MAX_EVENT_BYTES,
            prewarm,
            Some(
                super::super::streaming::StreamBootstrapObservation::Buffered {
                    started,
                    timing,
                    completion: &mut sse,
                    buffer: &mut buffer,
                },
            ),
            pending_usage.as_mut(),
        )
        .await;
        let opened = match opened {
            Ok(opened) => opened,
            Err(mut failure) => {
                failure._buffer = Some(buffer);
                return Err(failure);
            }
        };
        let super::super::streaming::BootstrappedStream {
            mut bytes,
            mut frames,
            mut remaining,
            buffered_end,
            ..
        } = opened;
        if let Some(end) = buffered_end {
            bytes.truncate(end);
        } else {
            'read: while let Some(chunk) = remaining.next().await {
                let chunk = match chunk {
                    Ok(chunk) => chunk,
                    Err(error) => {
                        return Err(Box::new(UpstreamBodyFailure {
                            partial_body: bytes,
                            _buffer: Some(buffer),
                            ..UpstreamBodyFailure::unconfirmed(AttemptFailure::transport(&error))
                        }));
                    }
                };
                let take = chunk
                    .len()
                    .min(MAX_BUFFERED_REPLY.saturating_sub(bytes.len()));
                if buffer
                    .append_reply(&mut bytes, &chunk[..take], MAX_BUFFERED_REPLY)
                    .is_err()
                {
                    return Err(buffer_failure(bytes, buffer));
                }
                while let Some(frame) = frames.next(&bytes) {
                    if observe_buffered_account_frame(
                        &mut sse,
                        frame,
                        expected_model,
                        started,
                        timing,
                        pending_usage.as_mut(),
                    ) {
                        bytes.truncate(frames.consumed());
                        break 'read;
                    }
                }
                if take < chunk.len() {
                    return Err(buffer_failure(bytes, buffer));
                }
            }
        }
        Ok(CollectedResponse {
            bytes,
            sse: Some(sse),
            buffer,
        })
    } else {
        match buffer
            .collect(upstream, None, MAX_BUFFERED_REPLY, |frame| {
                if let Some(pending) = pending_usage.as_mut() {
                    pending.observe_frame(frame);
                }
                false
            })
            .await
        {
            Ok(bytes) => Ok(CollectedResponse {
                bytes,
                sse: None,
                buffer,
            }),
            Err(error) if error.limited => Err(buffer_failure(error.bytes, buffer)),
            Err(error) => {
                let generated = has_generation_evidence_body(&RejectionBody::new(&error.bytes));
                Err(Box::new(UpstreamBodyFailure {
                    partial_body: error.bytes,
                    _buffer: Some(buffer),
                    ..UpstreamBodyFailure::from(AttemptFailure::stream(error_codes::UPSTREAM_BODY))
                        .with_generation_evidence(generated)
                }))
            }
        }
    }
}

fn buffer_failure(partial_body: Vec<u8>, buffer: Charge) -> Box<UpstreamBodyFailure> {
    Box::new(UpstreamBodyFailure {
        partial_body,
        _buffer: Some(buffer),
        ..UpstreamBodyFailure::unconfirmed(AttemptFailure::stream(error_codes::UPSTREAM_BODY))
    })
}

#[cfg(test)]
pub(in crate::gateway) fn completed_upstream_response(
    bytes: &[u8],
    account_stream: bool,
    expected_model: Option<&str>,
) -> Result<Vec<u8>, Box<UpstreamBodyFailure>> {
    match complete_buffered_payload(bytes, None, account_stream, expected_model, |_, _| {})? {
        CompletedPayload::Original(_) => Ok(bytes.to_vec()),
        CompletedPayload::AssembledSse(json) => serde_json::to_vec(&json)
            .map_err(|_| invalid_buffered_response("response.serialization")),
    }
}

enum CompletedPayload {
    Original(Option<Value>),
    AssembledSse(Value),
}

impl CompletedPayload {
    fn into_json(self) -> Option<Value> {
        match self {
            Self::Original(json) => json,
            Self::AssembledSse(json) => Some(json),
        }
    }
}

fn complete_buffered_payload(
    bytes: &[u8],
    observed: Option<AccountSseCompletion>,
    account_stream: bool,
    expected_model: Option<&str>,
    observe: impl FnOnce(&[u8], Option<&Value>),
) -> Result<CompletedPayload, Box<UpstreamBodyFailure>> {
    if let Some(sse) = observed.filter(AccountSseCompletion::saw_data) {
        observe(bytes, None);
        return sse.finish().map(CompletedPayload::AssembledSse);
    }
    // A missing or incorrect Content-Type can leave the live observer empty.
    let upstream_json = serde_json::from_slice::<Value>(bytes).ok();
    observe(bytes, upstream_json.as_ref());
    if let Some(upstream_json) = upstream_json.as_ref() {
        validate_upstream_response(upstream_json, bytes, expected_model)?;
        // Buffered account traffic uses Responses. Generic API traffic is
        // validated against its selected protocol by the request executor.
        if account_stream {
            validate_responses_terminal(upstream_json)?;
        }
    }
    if upstream_json.is_some() || !account_stream {
        return Ok(CompletedPayload::Original(upstream_json));
    }
    assemble_account_sse(bytes, expected_model).map(CompletedPayload::AssembledSse)
}

pub(in crate::gateway) fn assemble_account_sse(
    bytes: &[u8],
    expected_model: Option<&str>,
) -> Result<Value, Box<UpstreamBodyFailure>> {
    let mut response = AccountSseCompletion::default();
    let mut frames = EventCursor::default();
    while let Some(frame) = frames.next(bytes) {
        response.observe(&mut parse_sse_event(frame), expected_model);
        // A fully collected body can contain a response after a bare marker.
        if response.has_result() {
            break;
        }
    }
    response.finish()
}

pub(in crate::gateway) fn validate_responses_terminal(
    payload: &Value,
) -> Result<ResponseCompletion, Box<UpstreamBodyFailure>> {
    let completion = ResponseCompletion::for_protocol(crate::WireApi::Responses, payload);
    if completion.is_terminal() {
        Ok(completion)
    } else {
        Err(invalid_buffered_response("response.terminal"))
    }
}

/// Check error and served-model evidence for account endpoints with their own schema.
pub(in crate::gateway) fn validate_upstream_response(
    upstream_json: &Value,
    original_bytes: &[u8],
    expected_model: Option<&str>,
) -> Result<(), Box<UpstreamBodyFailure>> {
    if !upstream_json.is_object() {
        return Err(invalid_buffered_response("response.json"));
    }
    let response_payload = upstream_json.get("response").unwrap_or(upstream_json);
    if response_payload
        .get("error")
        .is_some_and(|error| !error.is_null())
        || upstream_json.get("type").and_then(Value::as_str) == Some("error")
        || matches!(
            response_payload.get("status").and_then(Value::as_str),
            Some("failed" | "cancelled" | "canceled")
        )
    {
        let body = RejectionBody::from_json(original_bytes, upstream_json);
        // A JSON error inside HTTP 200 has the same embedded status and
        // service codes as its streaming counterpart, not an observed 502.
        let event = UpstreamEvent::new(upstream_json);
        let strict = body.strict_json().is_some();
        let category = if strict {
            event
                .failure_category(Some("error"))
                .unwrap_or(error_codes::UPSTREAM_TERMINAL)
        } else {
            event.ambiguous_failure_category()
        };
        let failure = AttemptFailure::classified_with_hint(
            event.canonical_failure_status(category),
            category,
            body.retry_hint(),
        );
        let failed = if strict && event.evidence(Some(category)) == EventEvidence::Normal {
            UpstreamBodyFailure::from(failure)
        } else {
            UpstreamBodyFailure::unconfirmed(failure)
        };
        let details = crate::usage::UpstreamErrorDetails::from_value(None, upstream_json);
        return Err(Box::new(UpstreamBodyFailure {
            preserved: strict
                .then(|| preserved_error_details(failure.status, failure.category, &details))
                .flatten(),
            upstream_error: Some(details),
            ..failed.with_generation_evidence(has_response_generation_evidence(upstream_json))
        }));
    }
    if expected_model.is_some_and(|expected| served_model_is_rejected(upstream_json, expected)) {
        return Err(Box::new(UpstreamBodyFailure::degraded_route(
            has_response_generation_evidence(upstream_json),
        )));
    }
    Ok(())
}

fn snapshot_failure(error: crate::AdapterError) -> Box<UpstreamBodyFailure> {
    invalid_buffered_response_detail(
        error.parameter().unwrap_or("response.output_item.changed"),
        Some(error),
    )
}

fn invalid_buffered_response(parameter: &'static str) -> Box<UpstreamBodyFailure> {
    invalid_buffered_response_detail(parameter, None)
}

fn invalid_buffered_response_detail(
    parameter: &'static str,
    detail: Option<crate::AdapterError>,
) -> Box<UpstreamBodyFailure> {
    let mut failure: UpstreamBodyFailure =
        AttemptFailure::stream(error_codes::STREAM_INVALID).into();
    failure.validation_parameter = Some(parameter);
    let error = serde_json::json!({"error": {
        "type": error_codes::STREAM_ERROR,
        "code": error_codes::STREAM_INVALID,
        "param": parameter,
        "message": match detail {
            Some(detail) => format!("{detail} (parameter: {parameter})"),
            None => format!("{} (parameter: {parameter})", failure.failure.message),
        },
    }});
    let details = crate::usage::UpstreamErrorDetails::from_value(None, &error);
    failure.preserved =
        preserved_error_details(failure.failure.status, failure.failure.category, &details);
    failure.upstream_error = Some(details);
    Box::new(failure)
}
