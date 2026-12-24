use super::*;
use crate::gateway::response::apply_json_response_usage;

/// Inspect native counters and identity before an adapter changes their representation.
pub(super) struct UpstreamUsage {
    pending: Vec<u8>,
    event: UsageEvent,
    usage_snapshot: Option<Value>,
    expected_model: Option<String>,
    rejection: Option<&'static str>,
    finished: bool,
    timing: Option<super::super::response::BufferedResponseTiming>,
    observed_started: Option<Instant>,
    generation_reset: bool,
    failure: Option<StreamFailureObservation>,
}

struct StreamFailureObservation {
    category: &'static str,
    status: Option<StatusCode>,
    hint: RateLimitBodyHint,
    details: Option<crate::usage::UpstreamErrorDetails>,
}

impl UpstreamUsage {
    pub(super) fn new(event: UsageEvent, expected_model: Option<String>) -> Self {
        Self {
            pending: Vec::new(),
            event,
            usage_snapshot: None,
            expected_model,
            rejection: None,
            finished: false,
            timing: None,
            observed_started: None,
            generation_reset: false,
            failure: None,
        }
    }

    pub(super) fn with_timing(mut self, started: Instant) -> Self {
        self.observed_started = Some(started);
        let mut timing = super::super::response::BufferedResponseTiming::default();
        if let Some(first) = self
            .event
            .routing
            .as_ref()
            .and_then(|routing| routing.transport.as_ref()?.stream_response.as_ref())
            .and_then(|stream| stream.upstream_output_first_ms)
        {
            // Bootstrap already parsed this prefix on the same executor clock.
            timing.observe_first_output(first);
        }
        self.timing = Some(timing);
        self
    }

    pub(super) fn with_observations(mut self, started: Instant) -> Self {
        self.observed_started = Some(started);
        self
    }

    fn elapsed_ms(&self) -> Option<u64> {
        self.observed_started
            .map(|started| started.elapsed().as_millis() as u64)
    }

    pub(super) fn reset_generation(&mut self) {
        self.finished = false;
        self.failure = None;
        self.generation_reset = true;
        if let Some(timing) = &mut self.timing {
            *timing = Default::default();
        }
        self.pending.clear();
        self.usage_snapshot = None;
        self.event.input_tokens = None;
        self.event.output_tokens = None;
        self.event.total_tokens = None;
        self.event.cached_input_tokens = None;
        self.event.cache_write_input_tokens = None;
        self.event.cache_write_ttl = None;
        self.event.reasoning_tokens = None;
        self.event.applied_service_tier = None;
        if let Some(routing) = self.event.routing.as_mut() {
            routing.upstream_response_model = None;
            if let Some(transport) = routing.transport.as_mut() {
                transport.stream_response = Some(Default::default());
                transport.request_preparation_ms = None;
                transport.request_preparation = None;
            }
            if let Some(cache) = routing.cache_context.as_mut() {
                cache.provider = None;
                cache.reasoning_removals = None;
                cache.provider_response_id = None;
            }
        }
        self.event.tool_use.upstream_tool_call_count = None;
        self.event.tool_use.provider_usage = None;
    }

    pub(super) fn finish_json_generation(&mut self, payload: Option<&Value>) {
        if let Some(payload) = payload {
            self.event.tool_use.observe_provider_usage(payload);
            self.observe_completed_output(payload);
            apply_json_response_usage(&mut self.event, payload);
        }
        // JSON gives a real terminal arrival, not an incremental first token.
        if let Some((elapsed, timing)) = self.elapsed_ms().zip(self.timing.as_mut()) {
            timing.finish(elapsed);
        }
    }

    pub(super) fn observe_completed_output(&mut self, response: &Value) {
        self.event.tool_use.observe_upstream_response(response);
    }

    pub(super) fn observe_request_preparation(
        &mut self,
        elapsed_ms: u64,
        preparation: &crate::usage::RequestPreparationDiagnostics,
    ) {
        if let Some(transport) = self
            .event
            .routing
            .as_mut()
            .and_then(|routing| routing.transport.as_mut())
        {
            transport.request_preparation_ms = Some(elapsed_ms);
            transport.request_preparation = Some(preparation.clone());
        }
    }

    pub(super) fn forward(&mut self, bytes: Bytes) -> Bytes {
        if self.expected_model.is_none() {
            if self.observe(&bytes) {
                return bytes;
            }
        } else {
            // Identity validation and forwarding share one incomplete-frame buffer.
            let mut forwarded = Vec::new();
            if self.observe_frames(&bytes, |frame| forwarded.extend_from_slice(frame)) {
                return Bytes::from(forwarded);
            }
        }
        let category = self.rejection.unwrap_or(error_codes::STREAM_INVALID);
        let error = json!({"error": {
            "type": error_codes::STREAM_ERROR,
            "code": category,
            "message": if category == error_codes::UPSTREAM_ROUTE_DEGRADED {
                "Upstream served a different or internally degraded model"
            } else if category == error_codes::STREAM_EVENT_TOO_LARGE {
                "Upstream streaming event exceeded Relay's size limit"
            } else {
                "Upstream stream event is invalid"
            }
        }});
        self.failure = Some(StreamFailureObservation {
            category,
            status: Some(upstream_failure_status(category)),
            hint: RateLimitBodyHint::default(),
            details: Some(crate::usage::UpstreamErrorDetails::from_value(None, &error)),
        });
        Bytes::from(format!("data: {error}\n\n"))
    }

    pub(super) fn observe(&mut self, bytes: &[u8]) -> bool {
        let bytes = if self.pending.is_empty()
            && self.timing.is_none()
            && self.observed_started.is_none()
        {
            skip_aligned_response_deltas(bytes)
        } else {
            bytes
        };
        self.observe_frames(bytes, |_| {})
    }

    fn observe_frames(&mut self, bytes: &[u8], mut forward: impl FnMut(&[u8])) -> bool {
        if self.rejection.is_some() {
            return false;
        }
        if self.finished || bytes.is_empty() {
            return true;
        }
        self.observe_body();
        let pending = crate::protocol::push_pending_sse_frames(
            std::mem::take(&mut self.pending),
            bytes,
            self,
            |capture| capture.rejection.is_some() || capture.finished,
            |capture, frame| {
                capture.observe_frame(frame);
                forward(frame);
            },
        );
        match pending {
            Ok(pending) => self.pending = pending,
            Err(()) => self.rejection = Some(error_codes::STREAM_EVENT_TOO_LARGE),
        }
        self.rejection.is_none()
    }

    pub(super) fn observe_body(&mut self) {
        if let Some(started) = self.observed_started
            && let Some(transport) = self
                .event
                .routing
                .as_mut()
                .and_then(|routing| routing.transport.as_mut())
        {
            transport
                .stream_response
                .get_or_insert_default()
                .observe_body(true, started.elapsed().as_millis() as u64);
        }
    }

    fn observe_frame(&mut self, frame: &[u8]) {
        if self.finished {
            return;
        }
        if let Some(delta) = super::fast_delta::fast_response_delta(frame) {
            let Some(elapsed) = self.elapsed_ms() else {
                return;
            };
            if let Some(transport) = self
                .event
                .routing
                .as_mut()
                .and_then(|routing| routing.transport.as_mut())
            {
                delta.observe_sse_timing(transport, elapsed);
            }
            if delta.nonempty_text
                && let Some(timing) = &mut self.timing
            {
                timing.observe_first_output(elapsed);
            }
            return;
        }
        self.observe_full_frame(frame);
    }

    fn observe_full_frame(&mut self, frame: &[u8]) {
        let parsed = parse_sse_event(frame);
        self.observe_decoded(&parsed);
        if parsed.rejects_served_model(self.expected_model.as_deref()) {
            self.rejection = Some(error_codes::UPSTREAM_ROUTE_DEGRADED);
        }
    }

    pub(super) fn observe_decoded(&mut self, parsed: &TerminalEvent) {
        let elapsed = self.elapsed_ms();
        if parsed.outcome == Some(TerminalOutcome::Failure) {
            self.failure = Some(StreamFailureObservation {
                category: parsed
                    .error_category
                    .unwrap_or(error_codes::UPSTREAM_TERMINAL),
                status: parsed.error_status,
                hint: parsed.cooldown_hint,
                details: parsed.upstream_error.clone(),
            });
        }
        if let Some(payload) = parsed.event_payload.as_ref() {
            self.event.observe_response_metadata(payload);
            self.event.tool_use.observe_provider_usage(payload);
            if let Some(elapsed) = elapsed
                && let Some(transport) = self
                    .event
                    .routing
                    .as_mut()
                    .and_then(|routing| routing.transport.as_mut())
            {
                parsed.observe_sse_timing(transport, elapsed);
            }
        }
        self.finished = parsed.ends_usage_stream();
        if let Some((elapsed, timing)) = elapsed.zip(self.timing.as_mut()) {
            timing.observe(parsed, elapsed);
            if parsed.outcome.is_some() {
                timing.finish(elapsed);
                if let Some(payload) = parsed.event_payload.as_ref() {
                    self.event.tool_use.observe_upstream_response(payload);
                }
            }
        }
        apply_stream_usage(
            &mut self.event,
            &mut self.usage_snapshot,
            parsed.reported_usage(),
        );
        if parsed.applied_service_tier.is_some() {
            self.event
                .applied_service_tier
                .clone_from(&parsed.applied_service_tier);
        }
    }

    pub(super) fn apply_to(&self, event: &mut UsageEvent) {
        event
            .tool_use
            .provider_usage
            .clone_from(&self.event.tool_use.provider_usage);
        if let (Some(source), Some(target)) = (self.event.routing.as_ref(), event.routing.as_mut())
        {
            target
                .upstream_response_model
                .clone_from(&source.upstream_response_model);
            if self.observed_started.is_some()
                && let (Some(source), Some(target)) =
                    (source.transport.as_ref(), target.transport.as_mut())
                && (source.stream_response.is_some() || target.stream_response.is_some())
            {
                let source = source.stream_response.clone().unwrap_or_default();
                let target = target.stream_response.get_or_insert_default();
                target.decoded_body_first_ms = source.decoded_body_first_ms;
                target.sse_json_first_ms = source.sse_json_first_ms;
                target.upstream_reasoning_first_ms = source.upstream_reasoning_first_ms;
                target.upstream_reasoning_text_first_ms = source.upstream_reasoning_text_first_ms;
                target.upstream_output_first_ms = source.upstream_output_first_ms;
                target.upstream_text_first_ms = source.upstream_text_first_ms;
                target.upstream_tool_first_ms = source.upstream_tool_first_ms;
                target.upstream_tool_first_complete_ms = source.upstream_tool_first_complete_ms;
            }
            if self.generation_reset
                && let (Some(source), Some(target)) =
                    (source.transport.as_ref(), target.transport.as_mut())
            {
                target.request_preparation_ms = source.request_preparation_ms;
                target
                    .request_preparation
                    .clone_from(&source.request_preparation);
            }
            if let (Some(source), Some(target)) =
                (source.cache_context.as_ref(), target.cache_context.as_mut())
            {
                target.provider.clone_from(&source.provider);
                target
                    .reasoning_removals
                    .clone_from(&source.reasoning_removals);
                target
                    .provider_response_id
                    .clone_from(&source.provider_response_id);
            }
        }
        if let Some(timing) = &self.timing {
            // This recorder owns the current upstream generation. Client output
            // may belong to an earlier lookup, even if this generation is empty.
            event.ttft_ms = None;
            event.generation_ms = None;
            timing.apply(event);
            event.tool_use.upstream_tool_call_count = self.event.tool_use.upstream_tool_call_count;
        }
        event.input_tokens = self.event.input_tokens;
        event.output_tokens = self.event.output_tokens;
        event.total_tokens = self.event.total_tokens;
        event.cached_input_tokens = self.event.cached_input_tokens;
        event.cache_write_input_tokens = self.event.cache_write_input_tokens;
        event
            .cache_write_ttl
            .clone_from(&self.event.cache_write_ttl);
        event.reasoning_tokens = self.event.reasoning_tokens;
        event
            .applied_service_tier
            .clone_from(&self.event.applied_service_tier);
    }

    pub(super) fn apply_failure(&self, event: &mut UsageEvent, hint: &mut RateLimitBodyHint) {
        if let Some(failure) = &self.failure
            && !event.success
            && event.error_category.as_deref() != Some(error_codes::CLIENT_CANCELLED)
        {
            event.error_category = Some(failure.category.into());
            if let Some(status) = failure.status {
                event.http_status = status.as_u16();
            }
            event.upstream_error = failure.details.clone().map(|mut details| {
                details.http_status.get_or_insert(self.event.http_status);
                details
            });
            *hint = failure.hint;
        }
    }
}

fn skip_aligned_response_deltas(bytes: &[u8]) -> &[u8] {
    let mut offset = 0;
    while offset < bytes.len() {
        let Some(end) = crate::protocol::sse_event_end(&bytes[offset..]) else {
            break;
        };
        if end > crate::protocol::sse::MAX_EVENT_BYTES
            || super::fast_delta::fast_response_delta(&bytes[offset..offset + end]).is_none()
        {
            break;
        }
        offset += end;
    }
    &bytes[offset..]
}

#[cfg(test)]
mod tests;
