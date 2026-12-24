//! Request-owned discovery between native SSE and the ordinary BPS translator.
//! BPS envelopes stay buffered. Native SIWC may release a validated call early.

use super::*;
use crate::gateway::errors::{AttemptFailure, RateLimitBodyHint, RejectionBody};
use crate::gateway::execution::basis_points::discovery::{
    MAX_DISCOVERY_RESPONSE_BYTES,
    execution::{DiscoveryRun, discovery_http_rejection},
};
use crate::gateway::execution::basis_points::response::stream::{
    emit_completed_item, emit_unseen_output_except,
};
use crate::gateway::response::{AccountSseCompletion, CollectedResponse, UpstreamBodyFailure};
use crate::gateway::streaming::completion::StreamCompletionSettlement;
use crate::gateway::streaming::upstream_usage::UpstreamUsage;
use crate::usage::SiwcResponseTransport;
use crate::{AdapterError, ToolUseDiagnostics, UsageEvent};
use axum::http::{HeaderMap, StatusCode};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub(in crate::gateway::streaming) struct DiscoveryProgress {
    pub upstream_error: Option<crate::usage::UpstreamErrorDetails>,
    pub cooldown_hint: RateLimitBodyHint,
    pub budget: crate::scheduler::rotation::SharedRequestBudget,
    pub tool_use: ToolUseDiagnostics,
    pub request_payload: Option<crate::usage::RequestPayloadDiagnostics>,
    pub siwc_transport: Option<SiwcResponseTransport>,
    pub headers: Option<HeaderMap>,
}

enum DiscoveryFailure {
    Adapter(AdapterError),
    InvalidStream {
        parameter: &'static str,
        message: String,
    },
    Upstream(Box<AttemptFailure>),
}

impl From<AdapterError> for DiscoveryFailure {
    fn from(error: AdapterError) -> Self {
        Self::Adapter(error)
    }
}

struct DiscoveryStream {
    inner: Option<UpstreamStream>,
    deadline: ProgressDeadline,
    discovery: DiscoveryRun,
    settlement: Arc<StreamCompletionSettlement>,
    progress: Arc<Mutex<DiscoveryProgress>>,
    event: UsageEvent,
    tool_use: ToolUseDiagnostics,
    started: Instant,
    pending: Vec<u8>,
    tools: NativeTools,
    completion: AccountSseCompletion,
    buffered_body: Vec<u8>,
    buffer: crate::gateway::buffers::Charge,
    received_bytes: usize,
    output: VecDeque<Value>,
    response_id: Option<String>,
    round_response_id: Option<String>,
    allow_early_call: bool,
    offset: usize,
    seen: HashSet<usize>,
    completed_prefix: usize,
    tool_barrier: Option<usize>,
    released_call: Option<(usize, [u8; 32])>,
    round_terminal: bool,
    terminal: bool,
    sse: bool,
    status: StatusCode,
    headers: HeaderMap,
    sequence: u64,
}

impl DiscoveryStream {
    fn emit(&mut self, mut event: Value) {
        event["sequence_number"] = json!(self.sequence);
        self.sequence += 1;
        if let Some(index) = event.get_mut("output_index")
            && let Some(local) = index.as_u64()
        {
            *index = json!(local + self.offset as u64);
        }
        if let Some(response) = event.get_mut("response")
            && let Some(id) = &self.response_id
        {
            response["id"] = json!(id);
        }
        if event.get("response_id").is_some()
            && let Some(id) = &self.response_id
        {
            event["response_id"] = json!(id);
        }
        self.output.push_back(event);
    }

    fn ingest(&mut self, bytes: Bytes) -> Result<(), AdapterError> {
        if self.round_terminal {
            return Ok(());
        }
        let count = bytes
            .len()
            .min(MAX_DISCOVERY_RESPONSE_BYTES.saturating_sub(self.received_bytes));
        self.received_bytes += count;
        self.buffer
            .reserve_reply(&bytes[..count], self.received_bytes, self.received_bytes)
            .map_err(|_| {
                AdapterError::upstream_stream_invalid().with_parameter("stream.response_size")
            })?;
        let mut result = Ok(());
        if self.sse {
            let capture = self.settlement.upstream_usage.clone();
            let mut capture = capture.as_deref().map(crate::poison::mutex);
            if let Some(capture) = capture.as_deref_mut()
                && count != 0
            {
                capture.observe_body();
            }
            let mut pending = std::mem::take(&mut self.pending);
            crate::protocol::sse::consume_frames(
                &mut pending,
                &bytes[..count],
                self,
                |state| state.round_terminal,
                |state, frame| {
                    if let Err(error) = state.ingest_frame(frame, capture.as_deref_mut()) {
                        result = Err(error);
                        state.round_terminal = true;
                    }
                },
            );
            self.pending = pending;
        } else {
            self.buffered_body.extend_from_slice(&bytes[..count]);
        }
        if self.round_terminal {
            self.inner = None;
        }
        // Inspect the permitted prefix first: a terminal within the budget
        // ends this round even when the network coalesces excess trailing data.
        // A real overflow still fails, retaining prior usage/error evidence.
        if !self.round_terminal && count < bytes.len() {
            return Err(
                AdapterError::upstream_stream_invalid().with_parameter("stream.response_size")
            );
        }
        result
    }

    fn ingest_frame(
        &mut self,
        frame: &[u8],
        capture: Option<&mut UpstreamUsage>,
    ) -> Result<(), AdapterError> {
        let mut parsed = crate::gateway::streaming::parse_sse_event(frame);
        if !parsed.has_data {
            return Ok(());
        }
        if let Some(capture) = capture {
            capture.observe_decoded(&parsed);
        }
        if !self.status.is_success() {
            self.buffered_body.extend_from_slice(frame);
            self.round_terminal = parsed.ends_buffered_account_stream(None);
            return Ok(());
        }
        let expected_model = self.settlement.discovery_expected_model();
        if self.completion.observe(&mut parsed, expected_model) {
            self.round_terminal = true;
            return Ok(());
        }
        let mut event = parsed.event_payload.take().ok_or_else(|| {
            AdapterError::upstream_stream_invalid().with_parameter("stream.event.json")
        })?;
        if !event["type"].is_string() {
            let kind = crate::protocol::sse_lines(frame)
                .filter_map(|line| line.strip_prefix(b"event:"))
                .last()
                .and_then(|kind| std::str::from_utf8(kind.trim_ascii()).ok())
                .ok_or_else(AdapterError::upstream_stream_invalid)?;
            event["type"] = json!(kind);
        }
        if matches!(
            event["type"].as_str(),
            Some("response.created" | "response.in_progress")
        ) {
            if let Some(id) = event["response"]["id"]
                .as_str()
                .filter(|id| !id.trim().is_empty())
            {
                match self.round_response_id.as_deref() {
                    Some(existing) if existing != id => {
                        if self.released_call.is_some() {
                            return Err(AdapterError::upstream_stream_invalid()
                                .with_parameter("response.id"));
                        }
                        self.allow_early_call = false;
                    }
                    None => self.round_response_id = Some(id.to_owned()),
                    Some(_) => {}
                }
            }
            if self.offset == 0 && self.response_id.is_none() && self.round_response_id.is_some() {
                self.response_id.clone_from(&self.round_response_id);
                event["response"]["output"] = json!([]);
                self.emit(event);
            }
            return Ok(());
        }
        // Removing a hidden lookup can shift later output indices. Do not
        // publish those indices speculatively: flush the suffix at terminal.
        let item_done = event["type"] == "response.output_item.done";
        if let Some(index) = self.tools.observe(&event).map_err(|parameter| {
            AdapterError::upstream_stream_invalid().with_parameter(parameter)
        })? {
            self.tool_barrier = Some(self.tool_barrier.map_or(index, |first| first.min(index)));
            if self.allow_early_call
                && self.round_response_id.is_some()
                && self.response_id.is_some()
                && self.released_call.is_none()
                && self.tool_barrier == Some(index)
                && self.completed_prefix == index
                && self.seen.len() == index
                && item_done
                && event["output_index"].as_u64() == Some(index as u64)
                && event
                    .get("response_id")
                    .is_none_or(|id| id.as_str() == self.round_response_id.as_deref())
                && crate::strict_json::validate_slice(&sse_event_data(frame)).is_ok()
                && crate::gateway::execution::basis_points::discovery::native::can_stream_call(
                    self.discovery.session(),
                    &event["item"],
                )
                && let Ok(proof) = crate::json_fingerprint::canonical_sha256(&event["item"])
            {
                self.released_call = Some((index, proof));
                emit_completed_item(index, &event["item"], |event| self.emit(event));
            }
            if self.released_call.is_some_and(|(first, _)| index < first) {
                return Err(
                    AdapterError::upstream_stream_invalid().with_parameter("stream.output_index")
                );
            }
            return Ok(());
        }
        if self.tool_barrier.is_none()
            && let Some(index) = event["output_index"].as_u64()
        {
            let index =
                usize::try_from(index).map_err(|_| AdapterError::upstream_stream_invalid())?;
            if index >= MAX_TOOLS {
                return Err(AdapterError::upstream_stream_invalid());
            }
            self.seen.insert(index);
            if item_done && index == self.completed_prefix {
                if event["item"].is_object() {
                    self.completed_prefix += 1;
                } else {
                    self.allow_early_call = false;
                }
            }
            self.emit(event);
        } else if self.tool_barrier.is_none() && parsed.semantic_output() {
            self.allow_early_call = false;
        }
        Ok(())
    }

    fn update_progress(&mut self) {
        let mut progress = crate::poison::mutex(&self.progress);
        progress.tool_use = self.tool_use.clone();
        progress.request_payload = self
            .event
            .routing
            .as_ref()
            .and_then(|routing| routing.transport.as_ref())
            .and_then(|transport| transport.request_payload.clone());
    }

    fn reject(&mut self, error: DiscoveryFailure) {
        self.inner = None;
        self.update_progress();
        let event = match error {
            DiscoveryFailure::Adapter(error) => adapter_failure_event(error),
            DiscoveryFailure::InvalidStream { parameter, message } => {
                let mut event = failure_event(crate::error_codes::STREAM_INVALID, Some(parameter));
                event["message"] = json!(message);
                event
            }
            DiscoveryFailure::Upstream(error) => {
                crate::poison::mutex(&self.progress).cooldown_hint = error.cooldown_hint;
                let mut event = failure_event(error.category, None);
                event["message"] = json!(error.message);
                event
            }
        };
        self.output.push_back(initial_failure(event));
        self.terminal = true;
    }

    fn completion_failure(&self, failure: UpstreamBodyFailure) -> DiscoveryFailure {
        crate::poison::mutex(&self.progress).upstream_error =
            failure.upstream_error.map(|mut details| {
                details.http_status = Some(self.status.as_u16());
                details
            });
        match failure.validation_parameter {
            Some(parameter) => DiscoveryFailure::InvalidStream {
                parameter,
                message: failure.preserved.map_or_else(
                    || format!("{} (parameter: {parameter})", failure.failure.message),
                    |error| error.message,
                ),
            },
            None => DiscoveryFailure::Upstream(Box::new(failure.failure)),
        }
    }

    fn observe_json_generation(&self, payload: Option<&Value>) {
        if let Some(capture) = &self.settlement.upstream_usage {
            crate::poison::mutex(capture).finish_json_generation(payload);
        }
    }

    async fn finish_round(&mut self) -> Result<(), DiscoveryFailure> {
        // The completed reader is no longer needed for validation or replay.
        // Release it before waiting for another generation's response headers.
        self.inner = None;
        let catalog_approval = self.discovery.catalog_approval.take();
        let mut event = self.event.clone();
        event.attempt = u16::from(self.discovery.budget.dispatches());
        event.latency_ms = self.started.elapsed().as_millis() as u64;
        let body = std::mem::take(&mut self.buffered_body);
        if !self.status.is_success() {
            let body = RejectionBody::new(&body);
            if !self.sse {
                self.observe_json_generation(body.json());
            }
            let (failure, details) = discovery_http_rejection(self.status, &body, &self.headers);
            crate::poison::mutex(&self.progress).upstream_error = Some(details);
            return Err(DiscoveryFailure::Upstream(Box::new(failure)));
        }
        let mut terminal = if self.sse {
            std::mem::take(&mut self.completion)
                .finish()
                .map_err(|failure| self.completion_failure(*failure))?
        } else {
            let expected_model = self.settlement.discovery_expected_model();
            CollectedResponse::from_bytes(body)
                .complete_account_json(expected_model, |_, json| self.observe_json_generation(json))
                .map_err(|failure| self.completion_failure(*failure))?
                .0
        };
        if let Some(capture) = &self.settlement.upstream_usage {
            let mut capture = crate::poison::mutex(capture);
            if self.sse {
                // A sparse terminal can omit the already completed output items.
                capture.observe_completed_output(&terminal);
            }
            capture.apply_to(&mut event);
        }
        if let Some(socket) = &self.discovery.socket
            && let Some(transport) = event
                .routing
                .as_mut()
                .and_then(|routing| routing.transport.as_mut())
        {
            socket.observe(transport);
        }
        let released = self.released_call.map(|(index, _)| index);
        if let Some((index, proof)) = self.released_call {
            if terminal["id"].as_str() != self.round_response_id.as_deref() {
                return Err(AdapterError::upstream_stream_invalid()
                    .with_parameter("response.id")
                    .into());
            }
            let items = terminal["output"]
                .as_array()
                .ok_or_else(AdapterError::upstream_response_invalid)?;
            if items
                .get(index)
                .and_then(|item| crate::json_fingerprint::canonical_sha256(item).ok())
                != Some(proof)
                || items[..index].iter().any(|item| {
                    matches!(
                        item["type"].as_str(),
                        Some("function_call" | "custom_tool_call")
                    )
                })
            {
                return Err(AdapterError::upstream_stream_invalid()
                    .with_parameter("stream.tool.output")
                    .into());
            }
        }
        if terminal["status"] == "completed" {
            let items = terminal["output"]
                .as_array()
                .ok_or_else(AdapterError::upstream_response_invalid)?;
            self.tools.complete(items).map_err(|parameter| {
                AdapterError::upstream_stream_invalid().with_parameter(parameter)
            })?;
        }
        let next = self.discovery.advance(&terminal, &mut self.tool_use)?;
        if self.response_id.is_none() {
            self.response_id = terminal["id"].as_str().map(str::to_owned);
        }
        if !next {
            let reusable = self.discovery.finish_response(
                &self.settlement.runtime,
                &self.event.local_key_id,
                &mut terminal,
                released,
            );
            if let Some(id) = &self.response_id {
                terminal["id"] = json!(id);
            }
            self.update_progress();
            if self.discovery.session().is_native() {
                // There is no BPS envelope translator after native discovery.
                // The validated terminal must retain previously emitted items.
                let seen = (0..self.offset)
                    .chain(self.seen.iter().map(|index| index + self.offset))
                    .collect();
                let released = released.map(|index| index + self.offset);
                self.offset = 0;
                emit_unseen_output_except(&terminal, &seen, released, |event| self.emit(event));
            }
            // This is the only terminal exposed to BPS validation. Its tools
            // are still withheld by the existing translator until all validate.
            let kind = if terminal["status"] == "incomplete" {
                "response.incomplete"
            } else {
                "response.completed"
            };
            self.offset = 0;
            self.emit(json!({"type":kind,"response":terminal}));
            if reusable && let Some(approval) = catalog_approval {
                approval.approve_public(
                    &self.settlement.route,
                    self.discovery.session().siwc_catalog(),
                );
            }
            self.terminal = true;
            return Ok(());
        }
        // A native round with a published call cannot become a local lookup.
        if released.is_some() {
            return Err(AdapterError::upstream_stream_invalid()
                .with_parameter("stream.tool.output")
                .into());
        }
        let items = terminal["output"]
            .as_array_mut()
            .ok_or_else(AdapterError::upstream_response_invalid)?;
        items.retain(|item| {
            !matches!(
                item["type"].as_str(),
                Some("function_call" | "custom_tool_call")
            )
        });
        let count = items.len();
        let seen = std::mem::take(&mut self.seen);
        emit_unseen_output(&terminal, &seen, |event| self.emit(event));
        self.offset += count;
        self.discovery.prepare_next_round(
            &self.settlement.runtime,
            &mut self.tool_use,
            &mut event,
        )?;
        self.update_progress();
        if let Some(capture) = &self.settlement.upstream_usage {
            crate::poison::mutex(capture).reset_generation();
        }
        if let Some(transport) = self
            .event
            .routing
            .as_mut()
            .and_then(|routing| routing.transport.as_mut())
        {
            transport.request_payload = None;
        }
        if let Some(approval) = catalog_approval {
            approval.approve_lookup();
        }
        crate::poison::mutex(&self.progress).siwc_transport = None;
        let before = self.discovery.budget.dispatches();
        let response = self
            .discovery
            .dispatch_next(
                &self.settlement.runtime,
                &self.settlement.lease,
                &self.settlement.route,
                &self.event,
            )
            .await;
        if self.discovery.budget.dispatches() != before
            && let Some((elapsed, phases)) = self.discovery.round_preparation()
            && let Some(capture) = &self.settlement.upstream_usage
        {
            crate::poison::mutex(capture).observe_request_preparation(elapsed, phases);
        }
        self.update_progress();
        let mut response = response.map_err(|error| {
            DiscoveryFailure::Upstream(Box::new(AttemptFailure::authorized_request(error)))
        })?;
        self.discovery
            .observe_dispatch_catalog(&mut response, &mut self.tool_use);
        self.discovery.catalog_approval = response.extensions_mut().remove();
        let mut observation = None;
        if let Some(transport) = self
            .event
            .routing
            .as_mut()
            .and_then(|routing| routing.transport.as_mut())
        {
            observation = SiwcResponseTransport::capture(
                &response,
                Some(self.started.elapsed().as_millis() as u64),
            );
            if let Some(observation) = &observation {
                observation.observe(transport);
            }
            transport.request_payload = response
                .extensions()
                .get::<crate::usage::RequestPayloadDiagnostics>()
                .cloned();
        }
        crate::poison::mutex(&self.progress).siwc_transport = observation;
        self.update_progress();
        self.status = response.status();
        self.headers = response.headers().clone();
        crate::poison::mutex(&self.progress).headers = Some(self.headers.clone());
        self.sse = crate::transport::has_event_stream_content_type(&self.headers);
        self.inner = Some(Box::pin(response.bytes_stream()));
        self.deadline = ProgressDeadline::new(self.discovery.progress_timeout());
        self.received_bytes = 0;
        self.pending = Vec::new();
        self.buffer = crate::gateway::buffers::DESKTOP_BUFFERS.charge();
        self.round_response_id = None;
        self.allow_early_call =
            self.discovery.session().retained_native_prefix_len() == self.offset;
        self.completed_prefix = 0;
        self.tool_barrier = None;
        self.released_call = None;
        self.round_terminal = false;
        Ok(())
    }
}

pub(in crate::gateway::streaming) fn translate_stream(
    first: Bytes,
    remaining: UpstreamStream,
    discovery: DiscoveryRun,
    settlement: Arc<StreamCompletionSettlement>,
    progress: Arc<Mutex<DiscoveryProgress>>,
    event: UsageEvent,
    started: Instant,
) -> ResponsesEventStream {
    let mut state = DiscoveryStream {
        inner: Some(remaining),
        deadline: ProgressDeadline::new(None),
        discovery,
        settlement,
        progress,
        tool_use: event.tool_use.clone(),
        event,
        started,
        pending: Vec::new(),
        tools: NativeTools::default(),
        completion: AccountSseCompletion::default(),
        buffered_body: Vec::new(),
        buffer: crate::gateway::buffers::DESKTOP_BUFFERS.charge(),
        received_bytes: 0,
        output: VecDeque::new(),
        response_id: None,
        round_response_id: None,
        allow_early_call: true,
        offset: 0,
        seen: HashSet::new(),
        completed_prefix: 0,
        tool_barrier: None,
        released_call: None,
        round_terminal: false,
        terminal: false,
        sse: true,
        status: StatusCode::OK,
        headers: HeaderMap::new(),
        sequence: 0,
    };
    if let Err(error) = state.ingest(first) {
        state.reject(error.into());
    }
    Box::pin(stream::unfold(state, |mut state| async move {
        loop {
            if let Some(event) = state.output.pop_front() {
                return Some((Ok(event), state));
            }
            if state.terminal {
                return None;
            }
            if state.round_terminal {
                if let Err(error) = state.finish_round().await {
                    state.reject(error);
                }
                continue;
            }
            let next = match state.inner.as_mut() {
                Some(inner) => state.deadline.next(inner).await,
                None => ProgressRead::End,
            };
            match next {
                ProgressRead::Chunk(bytes) => {
                    if let Err(error) = state.ingest(bytes) {
                        state.reject(error.into());
                    }
                }
                ProgressRead::Transport(error) => {
                    state.inner = None;
                    state.terminal = true;
                    return Some((Err(error), state));
                }
                ProgressRead::Idle => state.reject(DiscoveryFailure::Upstream(Box::new(
                    AttemptFailure::stream(crate::error_codes::STREAM_IDLE_TIMEOUT),
                ))),
                ProgressRead::End if !state.sse && !state.buffered_body.is_empty() => {
                    state.round_terminal = true;
                }
                ProgressRead::End => state.reject(
                    AdapterError::upstream_stream_invalid()
                        .with_parameter("stream.terminal")
                        .into(),
                ),
            }
        }
    }))
}
