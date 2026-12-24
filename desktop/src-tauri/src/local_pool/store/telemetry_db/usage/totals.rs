use zenith_relay_core::{
    RoutingDiagnostics, TerminalOutputKind, ToolUseDiagnostics, UsageEvent,
    protocol::UsageTotals,
    usage::{TransportResponseFormat, measured_generation_output_tokens},
};

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::local_pool::store::telemetry_db) struct RollupTokenSample {
    pub(in crate::local_pool::store::telemetry_db) input: Option<u64>,
    pub(in crate::local_pool::store::telemetry_db) cached_input: Option<u64>,
    pub(in crate::local_pool::store::telemetry_db) cache_write_input: Option<u64>,
    pub(in crate::local_pool::store::telemetry_db) output: Option<u64>,
    pub(in crate::local_pool::store::telemetry_db) total: Option<u64>,
}

/// The scalar fields that contribute to a totals row for one request.
///
/// Keeping this projection next to the SQL aggregate definition makes the
/// incremental totals cache use the same accounting rules as a full scan.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::local_pool::store::telemetry_db) struct UsageTotalsSample {
    pub(in crate::local_pool::store::telemetry_db) success: bool,
    pub(in crate::local_pool::store::telemetry_db) is_image: bool,
    pub(in crate::local_pool::store::telemetry_db) latency_ms: u64,
    pub(in crate::local_pool::store::telemetry_db) ttft_ms: Option<u64>,
    pub(in crate::local_pool::store::telemetry_db) generation_ms: Option<u64>,
    pub(in crate::local_pool::store::telemetry_db) reasoning_tokens: Option<u64>,
    pub(in crate::local_pool::store::telemetry_db) tokens: RollupTokenSample,
}

impl From<&UsageEvent> for UsageTotalsSample {
    fn from(event: &UsageEvent) -> Self {
        Self {
            success: event.success,
            is_image: event.image_usage.is_some(),
            latency_ms: event.latency_ms,
            ttft_ms: event.ttft_ms,
            generation_ms: event.generation_ms,
            reasoning_tokens: event.reasoning_tokens,
            tokens: RollupTokenSample {
                input: event.input_tokens,
                cached_input: event.cached_input_tokens,
                cache_write_input: event.cache_write_input_tokens,
                output: event.output_tokens,
                total: event.total_tokens,
            },
        }
    }
}

impl UsageTotalsSample {
    /// The logical report can use a narrower output interval. Keep the send's
    /// original first-output-to-terminal timing in attempt history.
    pub(in crate::local_pool::store::telemetry_db) fn for_request(
        self,
        event: &UsageEvent,
    ) -> Self {
        let timing = event
            .routing
            .as_ref()
            .and_then(|r| r.request_timing.as_ref());
        Self {
            latency_ms: timing.map_or(self.latency_ms, |t| t.duration_ms),
            ttft_ms: timing.map_or(self.ttft_ms, |t| t.ttft_ms),
            generation_ms: output_interval_ms(
                event.routing.as_ref(),
                Some(&event.tool_use),
                self.latency_ms,
                self.reasoning_tokens,
                self.generation_ms,
            ),
            ..self
        }
    }

    pub(in crate::local_pool::store::telemetry_db) fn request_totals(self) -> UsageTotals {
        let mut totals = UsageTotals {
            requests: 1,
            successful_requests: u64::from(self.success),
            latency_ms: self.latency_ms,
            ..UsageTotals::default()
        };
        if self.is_image {
            return totals;
        }
        if let Some(ttft_ms) = self.ttft_ms {
            totals.ttft_ms = ttft_ms;
            totals.ttft_samples = 1;
        }
        if !self.success {
            return totals;
        }
        let output_tokens = self.tokens.output.unwrap_or_default();
        if let Some(generation_ms) = self.generation_ms
            && let Some(visible_output) = measured_generation_output_tokens(
                output_tokens,
                self.reasoning_tokens.unwrap_or_default(),
                generation_ms,
            )
        {
            totals.generation_ms = generation_ms;
            totals.generation_samples = 1;
            totals.generation_output_tokens = visible_output;
        }
        if output_tokens > 0 && output_tokens <= self.latency_ms {
            totals.speed_output_tokens = output_tokens;
            totals.speed_duration_ms = self.latency_ms;
        }
        totals
    }

    pub(in crate::local_pool::store::telemetry_db) fn send_totals(self) -> UsageTotals {
        let tokens = self.tokens;
        let mut totals = UsageTotals {
            requests: 1,
            input_tokens: tokens.input.unwrap_or_default(),
            cached_input_tokens: tokens.cached_input.unwrap_or_default(),
            cached_input_samples: u64::from(tokens.cached_input.is_some()),
            cache_write_input_tokens: tokens.cache_write_input.unwrap_or_default(),
            cache_write_input_samples: u64::from(tokens.cache_write_input.is_some()),
            reasoning_tokens: self.reasoning_tokens.unwrap_or_default(),
            output_tokens: tokens.output.unwrap_or_default(),
            total_tokens: tokens.total.unwrap_or_default(),
            ..UsageTotals::default()
        };
        if let (Some(input), Some(cached)) = (tokens.input, tokens.cached_input)
            && input > 0
            && cached <= input
        {
            totals.cache_rate_input_tokens = input;
            totals.cache_rate_cached_input_tokens = cached;
        }
        totals
    }
}

fn has_tool_or_nontext_output(tools: &ToolUseDiagnostics) -> bool {
    tools.tool_call_count > 0
        || tools.upstream_tool_call_count.unwrap_or_default() > 0
        || tools
            .provider_usage
            .as_ref()
            .is_some_and(|usage| usage.server_tool_calls.values().any(|&n| n > 0))
        || matches!(
            tools.terminal_output,
            TerminalOutputKind::Empty | TerminalOutputKind::ToolCall | TerminalOutputKind::Mixed
        )
}

fn output_interval_ms(
    routing: Option<&RoutingDiagnostics>,
    tools: Option<&ToolUseDiagnostics>,
    latency_ms: u64,
    reasoning_tokens: Option<u64>,
    fallback_ms: Option<u64>,
) -> Option<u64> {
    let transport = routing.and_then(|r| r.transport.as_ref());
    if tools.is_some_and(has_tool_or_nontext_output)
        || transport.and_then(|t| t.response_format) == Some(TransportResponseFormat::Json)
        || transport
            .and_then(|t| t.stream_response.as_ref())
            .is_some_and(|stream| stream.upstream_tool_first_ms.is_some())
    {
        return None;
    }
    let Some(reads) = transport.and_then(|t| t.websocket_reads.as_deref()) else {
        return fallback_ms;
    };
    // Never substitute the terminal delay for a missing text interval.
    reasoning_tokens?;
    let span = reads.last_text_ms?.checked_sub(reads.first_text_ms?)?;
    (reads.text_delta_count > 1 && span > 0 && span <= latency_ms).then_some(span)
}

/// Details require observed deltas even when historical totals only have a
/// first-output-to-completion estimate. A delta need not be a single token.
pub(super) fn text_output_speed(row: &super::super::UsageLog) -> Option<f64> {
    if !row.success || row.image_usage.is_some() {
        return None;
    }
    let ms = output_interval_ms(
        row.routing.as_ref(),
        row.tool_use.as_ref(),
        row.latency_ms,
        row.reasoning_tokens,
        None,
    )?;
    let tokens = measured_generation_output_tokens(row.output_tokens?, row.reasoning_tokens?, ms)?;
    Some(tokens as f64 * 1_000.0 / ms as f64)
}

pub(in crate::local_pool::store::telemetry_db) fn apply_usage_totals_delta(
    target: &mut UsageTotals,
    delta: &UsageTotals,
    add: bool,
) {
    macro_rules! adjust {
        ($field:ident) => {
            target.$field = if add {
                target.$field.saturating_add(delta.$field)
            } else {
                target.$field.saturating_sub(delta.$field)
            };
        };
    }
    adjust!(requests);
    adjust!(successful_requests);
    adjust!(latency_ms);
    adjust!(ttft_ms);
    adjust!(ttft_samples);
    adjust!(generation_ms);
    adjust!(generation_samples);
    adjust!(generation_output_tokens);
    adjust!(input_tokens);
    adjust!(cached_input_tokens);
    adjust!(cached_input_samples);
    adjust!(cache_rate_input_tokens);
    adjust!(cache_rate_cached_input_tokens);
    adjust!(cache_write_input_tokens);
    adjust!(cache_write_input_samples);
    adjust!(reasoning_tokens);
    adjust!(output_tokens);
    adjust!(total_tokens);
    adjust!(speed_output_tokens);
    adjust!(speed_duration_ms);
}

/// Join the logical timing and physical consumption projections. The send
/// count is for pagination; it must not contribute to the request count.
pub(in crate::local_pool::store::telemetry_db) fn combine_totals(
    mut requests: UsageTotals,
    mut sends: UsageTotals,
) -> UsageTotals {
    sends.requests = 0;
    apply_usage_totals_delta(&mut requests, &sends, true);
    requests.api_equivalent = sends.api_equivalent;
    requests
}
