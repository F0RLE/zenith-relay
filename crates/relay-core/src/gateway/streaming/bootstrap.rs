use super::super::errors::{
    AttemptFailure, UpstreamEvent, rate_limit_body_hint_value, upstream_failure_status,
};
use super::events::{is_empty_responses_terminal, parse_sse_event};
use super::{TerminalOutcome, UpstreamStream};
use crate::error_codes;
use crate::gateway::response::{
    AccountSseCompletion, PendingUsageObservation, UpstreamBodyFailure,
};
use crate::protocol::completion::{GeminiStreamCompletion, ResponseCompletion};
use crate::protocol::sse::EventCursor;
use crate::usage::UpstreamErrorDetails;
use axum::body::Bytes;
use futures_util::StreamExt;
use serde_json::Value;
use std::time::{Instant, SystemTime};

pub(in crate::gateway) struct BootstrappedStream {
    headers: reqwest::header::HeaderMap,
    pub(in crate::gateway) bytes: Vec<u8>,
    pub(in crate::gateway) frames: EventCursor,
    pub(in crate::gateway) remaining: UpstreamStream,
    pub(in crate::gateway) buffered_end: Option<usize>,
}

impl BootstrappedStream {
    pub(in crate::gateway) fn into_streaming(
        self,
    ) -> (reqwest::header::HeaderMap, Bytes, UpstreamStream) {
        (self.headers, Bytes::from(self.bytes), self.remaining)
    }
}

pub(in crate::gateway) enum StreamBootstrapObservation<'a> {
    Transport {
        started: Instant,
        transport: Option<&'a mut crate::usage::TransportDiagnostics>,
        native_interactions: bool,
    },
    Buffered {
        started: Instant,
        timing: &'a mut crate::gateway::response::BufferedResponseTiming,
        completion: &'a mut AccountSseCompletion,
        buffer: &'a mut crate::gateway::buffers::Charge,
    },
}

impl StreamBootstrapObservation<'_> {
    fn body(&mut self, nonempty: bool) {
        if nonempty
            && let Self::Transport {
                started,
                transport: Some(transport),
                ..
            } = self
        {
            transport
                .stream_response
                .get_or_insert_default()
                .observe_body(true, started.elapsed().as_millis() as u64);
        }
    }

    fn event(&mut self, event: &super::events::TerminalEvent) {
        match self {
            Self::Transport {
                started,
                transport: Some(transport),
                ..
            } if event.event_payload.is_some() => {
                event.observe_sse_timing(transport, started.elapsed().as_millis() as u64);
            }
            Self::Buffered {
                started, timing, ..
            } => {
                timing.observe(event, started.elapsed().as_millis() as u64);
            }
            Self::Transport { .. } => {}
        }
    }
}

#[cfg(test)]
pub(in crate::gateway) async fn bootstrap_stream(
    upstream: reqwest::Response,
    expected_model: Option<&str>,
) -> Result<(reqwest::header::HeaderMap, Bytes, UpstreamStream), Box<UpstreamBodyFailure>> {
    bootstrap_stream_impl(
        upstream,
        expected_model,
        false,
        crate::protocol::sse::MAX_EVENT_BYTES,
        false,
    )
    .await
}

#[cfg(test)]
pub(super) async fn bootstrap_stream_impl(
    upstream: reqwest::Response,
    expected_model: Option<&str>,
    basis_points: bool,
    max_buffered_bytes: usize,
    prewarm: bool,
) -> Result<(reqwest::header::HeaderMap, Bytes, UpstreamStream), Box<UpstreamBodyFailure>> {
    bootstrap_observed_stream(
        upstream,
        expected_model,
        basis_points,
        max_buffered_bytes,
        prewarm,
        None,
        None,
    )
    .await
    .map(BootstrappedStream::into_streaming)
}

pub(in crate::gateway) async fn bootstrap_observed_stream(
    upstream: reqwest::Response,
    expected_model: Option<&str>,
    basis_points: bool,
    max_buffered_bytes: usize,
    prewarm: bool,
    mut observation: Option<StreamBootstrapObservation<'_>>,
    mut pending_usage: Option<&mut PendingUsageObservation<'_>>,
) -> Result<BootstrappedStream, Box<UpstreamBodyFailure>> {
    let http_status = upstream.status().as_u16();
    let headers = upstream.headers().clone();
    // A preserved non-identity encoding means decoding has not been established.
    // Do not label encoded application reads as decoded or raw wire arrivals.
    let decoded = crate::transport::has_identity_content_encoding(&headers);
    let mut stream: UpstreamStream = Box::pin(upstream.bytes_stream());
    if basis_points {
        stream = super::basis_points::guard_progress(
            stream,
            crate::transport::basis_points_progress_timeout(),
        );
    }
    let mut buffered = Vec::new();
    let mut frames = EventCursor::default();
    let mut buffered_end = None;
    let mut saw_output = false;
    let mut saw_generation = false;
    let mut completed_output_items = 0_usize;
    let mut gemini_completion = GeminiStreamCompletion::default();
    let mut native_gemini = false;
    let native_interactions = matches!(
        &observation,
        Some(StreamBootstrapObservation::Transport {
            native_interactions: true,
            ..
        })
    );
    // `response.created` and other setup frames do not make a response safe to
    // commit. Keep them private until the source produces real output or a
    // terminal event, so a pre-output provider failure can use another route.
    // No local generation deadline: quiet reasoning or provider queuing is not
    // a failed attempt. EOF, explicit provider errors and cancellation still end it.
    loop {
        match stream.next().await {
            Some(Ok(chunk)) => {
                if decoded && let Some(observation) = observation.as_mut() {
                    observation.body(!chunk.is_empty());
                }
                let available = max_buffered_bytes.saturating_sub(buffered.len());
                let prefix_len = available.min(chunk.len());
                if let Some(StreamBootstrapObservation::Buffered { buffer, .. }) =
                    observation.as_mut()
                {
                    if buffer
                        .append_reply(&mut buffered, &chunk[..prefix_len], max_buffered_bytes)
                        .is_err()
                    {
                        return Err(Box::new(UpstreamBodyFailure {
                            partial_body: buffered,
                            ..UpstreamBodyFailure::unconfirmed(AttemptFailure::stream(
                                error_codes::UPSTREAM_BODY,
                            ))
                        }));
                    }
                } else {
                    buffered.extend_from_slice(&chunk[..prefix_len]);
                }
                let mut ready_to_forward = false;
                while let Some(frame) = frames.next(&buffered) {
                    let mut event = parse_sse_event(frame);
                    if decoded && let Some(pending) = pending_usage.as_mut() {
                        pending.observe_event(&event, frame.len());
                    }
                    if let Some(observation) = observation.as_mut() {
                        observation.event(&event);
                    }
                    saw_generation = saw_generation || event.has_generation_evidence();
                    if event.rejects_served_model(expected_model) {
                        // The served model is known, and this buffer has not
                        // reached the client. Drop the attempt, including a
                        // later delta that arrived in the same chunk.
                        return Err(Box::new(UpstreamBodyFailure {
                            partial_body: buffered,
                            ..UpstreamBodyFailure::degraded_route(saw_generation)
                        }));
                    }
                    if event.has_data && !event.valid {
                        return Err(Box::new(UpstreamBodyFailure {
                            upstream_error: event.upstream_error,
                            partial_body: buffered,
                            ..AttemptFailure::stream(error_codes::STREAM_INVALID).into()
                        }));
                    }
                    if event.outcome == Some(TerminalOutcome::Failure) {
                        buffered.truncate(frames.consumed());
                        // Deliver output followed by its terminal error even
                        // if both arrived in the same HTTP chunk.
                        if saw_output
                            && matches!(
                                observation,
                                Some(StreamBootstrapObservation::Transport { .. })
                            )
                        {
                            ready_to_forward = true;
                            break;
                        }
                        return Err(Box::new(UpstreamBodyFailure {
                            partial_body: buffered,
                            ..event.into_body_failure(saw_generation)
                        }));
                    }
                    // A resumable checkpoint is useful even before the first
                    // output delta or if the next read ends the stream.
                    if native_interactions
                        && event
                            .event_payload
                            .as_ref()
                            .and_then(crate::protocol::interactions::resumable_checkpoint_id)
                            .is_some()
                    {
                        ready_to_forward = true;
                        break;
                    }
                    if !event.is_compaction && event.completed_output_item().is_some() {
                        completed_output_items = completed_output_items.saturating_add(1);
                    }
                    saw_output |= event.semantic_output();
                    // An empty terminal leaves execution uncertain: fail without retry.
                    // A non-empty incomplete response belongs to the client.
                    if !(prewarm && event.outcome == Some(TerminalOutcome::Success))
                        && event
                            .event_payload
                            .as_ref()
                            .is_some_and(|terminal_payload| {
                                is_empty_responses_terminal(
                                    terminal_payload,
                                    saw_output,
                                    completed_output_items,
                                )
                            })
                    {
                        return Err(Box::new(UpstreamBodyFailure {
                            partial_body: buffered,
                            ..AttemptFailure::stream(error_codes::RESPONSE_INCOMPLETE).into()
                        }));
                    }
                    if let Some(payload) = event.event_payload.as_ref() {
                        native_gemini |= payload.get("candidates").is_some()
                            || payload.get("promptFeedback").is_some()
                            || payload.get("usageMetadata").is_some();
                        if native_gemini && gemini_completion.observe(payload).is_err() {
                            return Err(Box::new(UpstreamBodyFailure {
                                partial_body: buffered,
                                ..AttemptFailure::stream(error_codes::STREAM_INVALID).into()
                            }));
                        }
                    }
                    // A Gemini finish reason closes one candidate, not the
                    // transport. Retain the rest of this chunk and late usage.
                    let terminal = event.outcome.is_some() && !native_gemini;
                    ready_to_forward |= terminal
                        || event.semantic_output()
                        || native_gemini
                            && gemini_completion.outcome() != ResponseCompletion::Invalid;
                    // The buffered Responses boundary must not stop bootstrap inspection.
                    if let Some(StreamBootstrapObservation::Buffered { completion, .. }) =
                        observation.as_mut()
                        && buffered_end.is_none()
                        && completion.observe_validated(&mut event, saw_generation)
                    {
                        buffered_end = Some(frames.consumed());
                    }
                    if terminal {
                        // A transport chunk may also contain later frames. The
                        // first terminal owns the response; never expose its tail.
                        buffered.truncate(frames.consumed());
                        break;
                    }
                }
                if ready_to_forward {
                    if prefix_len < chunk.len() {
                        stream = Box::pin(
                            futures_util::stream::once(
                                async move { Ok(chunk.slice(prefix_len..)) },
                            )
                            .chain(stream),
                        );
                    }
                    return Ok(BootstrappedStream {
                        headers,
                        bytes: buffered,
                        frames,
                        remaining: stream,
                        buffered_end,
                    });
                }
                if prefix_len < chunk.len() {
                    return Err(Box::new(UpstreamBodyFailure {
                        partial_body: buffered,
                        ..AttemptFailure::stream(error_codes::STREAM_EVENT_TOO_LARGE).into()
                    }));
                }
            }
            Some(Err(error)) => {
                let details = super::diagnostics::transport_error(&error);
                let mut failure = AttemptFailure::transport(&error);
                if let Some(message) = super::diagnostics::socket_message(&details) {
                    failure.message = message;
                }
                return Err(Box::new(UpstreamBodyFailure {
                    upstream_error: Some(details),
                    partial_body: buffered,
                    ..UpstreamBodyFailure::unconfirmed(failure)
                }));
            }
            None => {
                let inspected = frames.consumed();
                // Some upstreams return a JSON error even after HTTP 200. Keep its
                // structured refusal instead of reporting only a missing SSE terminal.
                if inspected == 0
                    && buffered.len() <= 64 * 1024
                    && let Some(mut failure) = json_stream_refusal(http_status, &headers, &buffered)
                {
                    failure.partial_body = buffered;
                    return Err(Box::new(failure));
                }
                return Err(Box::new(UpstreamBodyFailure {
                    upstream_error: Some(super::diagnostics::incomplete_stream(
                        http_status,
                        &headers,
                        &buffered,
                        inspected,
                    )),
                    partial_body: buffered,
                    ..AttemptFailure::stream(error_codes::STREAM_INCOMPLETE).into()
                }));
            }
        }
    }
}

fn json_stream_refusal(
    http_status: u16,
    headers: &reqwest::header::HeaderMap,
    body: &[u8],
) -> Option<UpstreamBodyFailure> {
    let payload = crate::strict_json::parse_slice(body).ok()?;
    let event = UpstreamEvent::new(&payload);
    let event_type = payload.get("type").and_then(Value::as_str);
    let category = event.failure_category(event_type)?;
    let details = UpstreamErrorDetails::from_decoded_body(Some(http_status), body, Some(&payload));
    let preserved = event
        .preservation_category(event_type, Some(category))
        .and_then(|category| event.preserve_error(category, &details));
    let failure = AttemptFailure::classified_with_hint(
        preserved
            .as_ref()
            .map_or_else(|| upstream_failure_status(category), |error| error.status),
        category,
        rate_limit_body_hint_value(&payload, SystemTime::now()),
    );
    Some(UpstreamBodyFailure {
        upstream_error: Some(details.with_response_headers(headers)),
        preserved,
        ..UpstreamBodyFailure::unconfirmed(failure).with_tool_rejection(Some(&payload))
    })
}
