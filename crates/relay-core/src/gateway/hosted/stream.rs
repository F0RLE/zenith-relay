use super::{
    HostedExecutionError, HostedGeminiToken, HostedUnknown, HostedUsage, Reply, ResponseCompletion,
    response_usage,
};
use crate::WireApi;
use crate::protocol::sse;
use crate::transport::{is_event_stream_media_type, media_type, single_header};
use axum::body::Bytes;
use serde_json::Value;
use std::{
    mem,
    time::{Duration, Instant},
};

mod generation;
mod message_probe;
mod native;
mod socket;
mod text_modes;
use generation::Generation;
pub use generation::HostedGeneration;
pub use socket::HostedResponsesConnection;

#[cfg(test)]
mod tests;

const MAX_EVENT: usize = 1024 * 1024;
const MAX_STREAM: usize = 4 * 1024 * 1024;
const INVALID_RESPONSE: HostedExecutionError =
    HostedExecutionError::OutcomeUnknown(HostedUnknown::InvalidResponse);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostedTerminalKind {
    Completed,
    Incomplete,
    Failed,
}

impl HostedTerminalKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Incomplete => "incomplete",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostedStreamObservation {
    None,
    Usage(HostedUsage),
    Terminal {
        kind: HostedTerminalKind,
        usage: HostedUsage,
        text_delta: bool,
        generation: Option<HostedGeneration>,
    },
}

pub struct HostedStreamFrame {
    pub bytes: Bytes,
    pub observation: HostedStreamObservation,
    /// Validated Responses payload for WebSocket delivery. Comment-only frames
    /// and other protocols only carry their original wire bytes.
    pub responses_event: Option<Value>,
    converted_issue: Option<super::HostedServiceIssue>,
}

impl HostedStreamFrame {
    pub fn failure_issue(&self) -> Option<super::HostedServiceIssue> {
        if !matches!(
            self.observation,
            HostedStreamObservation::Terminal {
                kind: HostedTerminalKind::Failed,
                ..
            }
        ) {
            return None;
        }
        self.converted_issue
            .or_else(|| super::HostedServiceIssue::from_event(self.responses_event.as_ref()?))
    }

    fn wire_only(bytes: Bytes, observation: HostedStreamObservation) -> Self {
        Self {
            bytes,
            observation,
            responses_event: None,
            converted_issue: None,
        }
    }
}

/// Holds the physical core slot until the stream ends or is dropped.
pub struct HostedTextStream {
    reply: Option<StreamReply>,
    framing: Frames,
    event: ProtocolEvents,
    previous_usage: HostedUsage,
    conversion: Option<Conversion>,
}

struct Conversion {
    codec: crate::protocol::AdapterStreamBridge,
    preserve_native: bool,
    binding: Option<super::bridge::Binding>,
    remaining: usize,
    next_sequence: u64,
}

impl Conversion {
    /// Validate and meter the supplier frame first. The downstream codec can
    /// emit zero or more events, but never manufactures a billable terminal.
    fn render(&mut self, frame: &mut HostedStreamFrame) -> Result<(), HostedExecutionError> {
        if matches!(
            frame.observation,
            HostedStreamObservation::Terminal {
                kind: HostedTerminalKind::Failed,
                ..
            }
        ) {
            // Preserve the validated supplier's counters and typed issue.
            // Hosted emits a client-wire error after applying the terminal;
            // never translate or forward the provider's raw failure payload.
            frame.converted_issue = frame.failure_issue();
            frame.responses_event = None;
            frame.bytes = Bytes::new();
            return Ok(());
        }
        self.codec.push(&frame.bytes);
        let terminal = matches!(frame.observation, HostedStreamObservation::Terminal { .. });
        if terminal {
            self.codec.finish();
        }
        if self.codec.is_terminal() != terminal || (terminal && self.codec.completed().is_none()) {
            return Err(INVALID_RESPONSE);
        }
        let mut rendered = Vec::new();
        let mut emitted = 0;
        while let Some(chunk) = self.codec.pop_output() {
            self.remaining = self.remaining.checked_sub(chunk.len()).ok_or(
                HostedExecutionError::OutcomeUnknown(HostedUnknown::ResponseLimit),
            )?;
            rendered.extend(chunk);
            emitted += 1;
        }
        // One supplier frame can yield several Responses events. A failed
        // settlement replaces the entire withheld terminal batch with an error.
        if !terminal {
            self.next_sequence += emitted;
        }
        // Only native Responses delivery can expose a supplier event. The
        // converted HTTP client must receive its own wire, including errors.
        if !self.preserve_native {
            frame.responses_event = None;
            frame.bytes = rendered.into();
        }
        Ok(())
    }
}

enum StreamReply {
    Http(Box<Reply>),
    Socket(Box<socket::Reply>),
}

impl HostedTextStream {
    pub(super) fn new(
        mut reply: Reply,
        wire: WireApi,
        model: String,
    ) -> Result<Self, HostedExecutionError> {
        let sse = single_header(reply.response.headers(), "content-type")
            .and_then(media_type)
            .is_some_and(is_event_stream_media_type);
        if reply.response.status() != reqwest::StatusCode::OK || !sse {
            return Err(INVALID_RESPONSE);
        }
        let thread_model = reply.message_thread.then(|| model.clone());
        let gemini_can_stop_empty = reply.gemini_can_stop_empty;
        let chat_usage = reply.chat_usage;
        let converted_tools = reply.conversion.as_ref().map(|p| p.function_tools);
        let interaction = reply.interaction.take();
        let conversion = match reply.conversion.take() {
            None => None,
            Some(prepared) => Some(Conversion {
                preserve_native: prepared.preserve_native,
                codec: prepared
                    .request
                    .into_stream_bridge()
                    .ok_or(INVALID_RESPONSE)?,
                binding: prepared.binding,
                remaining: MAX_STREAM,
                next_sequence: 0,
            }),
        };
        Ok(Self {
            conversion,
            reply: Some(StreamReply::Http(Box::new(reply))),
            framing: Frames::default(),
            event: match wire {
                WireApi::Responses => ProtocolEvents::Responses(Events::new(model)),
                WireApi::Messages => ProtocolEvents::Messages(native::Messages::new(
                    thread_model,
                    converted_tools.map(|_| model),
                )),
                WireApi::Gemini => ProtocolEvents::Gemini(native::Gemini::new(
                    gemini_can_stop_empty,
                    converted_tools.map(|tools| (model, tools)),
                )),
                WireApi::ChatCompletions => ProtocolEvents::Chat(text_modes::Chat::new(
                    chat_usage,
                    converted_tools.map(|tools| (model, tools)),
                )),
                WireApi::GeminiInteractions => ProtocolEvents::Interactions(
                    text_modes::Interactions::new(converted_tools.map(|tools| (model, tools)))
                        .with_storage(interaction),
                ),
            },
            previous_usage: HostedUsage::default(),
        })
    }

    fn socket(reply: socket::Reply, model: String) -> Self {
        Self {
            conversion: None,
            reply: Some(StreamReply::Socket(Box::new(reply))),
            framing: Frames::default(),
            event: ProtocolEvents::Responses(Events::new(model)),
            previous_usage: HostedUsage::default(),
        }
    }

    pub fn is_websocket(&self) -> bool {
        matches!(self.reply, Some(StreamReply::Socket(_)))
    }

    /// A diagnostic about the validated supplier prefix only. Even a stream
    /// containing nothing but setup frames may already have executed.
    pub fn responses_setup_only(&self) -> bool {
        matches!(&self.event, ProtocolEvents::Responses(events) if events.setup_only())
    }

    /// Timestamp on the received supplier chunk, not the downstream write.
    /// Inspect after each frame. Setup, keepalives and a final summary alone
    /// cannot establish time to first streamed text.
    pub fn text_chunk_at(&self) -> Option<Instant> {
        self.reply.as_ref()?;
        let text = match &self.event {
            ProtocolEvents::Responses(events) => events.text_delta,
            ProtocolEvents::Messages(events) => events.text,
            ProtocolEvents::Gemini(events) => events.text,
            ProtocolEvents::Chat(events) => events.text,
            ProtocolEvents::Interactions(events) => events.text,
        };
        self.framing.chunk_at.filter(|_| text)
    }

    /// The translated terminal is available to the qualifier for checking
    /// the client-visible tool result, never as supplier accounting evidence.
    pub fn converted_response(&self) -> Option<&Value> {
        Some(&self.conversion.as_ref()?.codec.completed()?.response_body)
    }

    /// Opt in before consuming a synthetic native Messages check. Customer
    /// streams never need to accumulate a second copy of their content.
    pub fn collect_message_probe(&mut self) -> Result<(), HostedExecutionError> {
        let ProtocolEvents::Messages(events) = &mut self.event else {
            return Err(INVALID_RESPONSE);
        };
        if self.conversion.is_some() || self.framing.used != 0 || events.probe.is_some() {
            return Err(INVALID_RESPONSE);
        }
        events.probe = Some(Box::default());
        Ok(())
    }

    pub fn message_probe_response(&self) -> Option<&Value> {
        let ProtocolEvents::Messages(events) = &self.event else {
            return None;
        };
        events.probe.as_ref()?.completed()
    }

    /// A native qualification must inspect the provider's own tool terminal.
    pub fn stored_interaction_response(&self) -> Option<&Value> {
        match &self.event {
            ProtocolEvents::Interactions(events) => events.terminal.as_ref(),
            _ => None,
        }
    }

    pub fn take_conversion_commit(&mut self) -> Option<Box<super::HostedConversionCommit>> {
        let conversion = self.conversion.as_mut()?;
        let reply = conversion.codec.take_completed()?;
        let body = &reply.response_body;
        if body["status"] != "completed"
            && !(body["object"] == "interaction" && body["status"] == "requires_action")
            && body["candidates"][0]["finishReason"] != "STOP"
            && !(body["type"] == "message"
                && matches!(body["stop_reason"].as_str(), Some("end_turn" | "tool_use")))
            && !(body["object"] == "chat.completion"
                && matches!(
                    body["choices"][0]["finish_reason"].as_str(),
                    Some("stop" | "tool_calls")
                ))
        {
            return None;
        }
        super::HostedConversionCommit::new(
            conversion.binding.take(),
            reply.response_id,
            reply.continuation,
        )
    }

    /// Read once on HTTP stream admission. Socket frames are not headers.
    pub fn reported_rate_zero(&self) -> Option<bool> {
        match self.reply.as_ref()? {
            StreamReply::Http(reply) => reply.reported_rate_zero,
            StreamReply::Socket(_) => None,
        }
    }

    pub fn reported_windows(&self) -> super::HostedUsageWindows {
        match self.reply.as_ref() {
            Some(StreamReply::Http(reply)) => reply.reported_windows,
            _ => Default::default(),
        }
    }

    pub fn message_thread_id(&self) -> Option<&str> {
        match &self.event {
            ProtocolEvents::Messages(events) => events.message_thread_id(),
            _ => None,
        }
    }

    pub fn gemini_continuation_token(&self) -> Option<HostedGeminiToken> {
        match &self.event {
            ProtocolEvents::Gemini(events) => events.continuation,
            ProtocolEvents::Interactions(events) => {
                HostedGeminiToken::interaction(events.terminal.as_ref()?)
            }
            _ => None,
        }
    }

    pub fn next_sequence_number(&self) -> u64 {
        if let Some(conversion) = &self.conversion {
            return conversion.next_sequence;
        }
        match &self.event {
            ProtocolEvents::Responses(events) => events.sequence,
            _ => 0,
        }
    }

    /// Do not measure upstream speed across a relay-imposed pause between text chunks.
    pub fn mark_read_pause(&mut self) {
        if let (ProtocolEvents::Responses(events), Some(at)) =
            (&mut self.event, self.framing.chunk_at)
        {
            events.generation.mark_read_pause(at);
        }
    }

    /// A missing terminal is an error, including EOF after complete text deltas.
    pub async fn next_frame(&mut self) -> Result<Option<HostedStreamFrame>, HostedExecutionError> {
        let Some(reply) = &mut self.reply else {
            return Ok(None);
        };
        let parsed = async {
            let mut frame = match reply {
                StreamReply::Http(reply) => {
                    self.event
                        .next(&mut self.framing, &mut reply.response)
                        .await?
                }
                StreamReply::Socket(reply) => {
                    let ProtocolEvents::Responses(events) = &mut self.event else {
                        unreachable!()
                    };
                    let frame = reply.read(events).await?;
                    self.framing.chunk_at = Some(Instant::now());
                    frame
                }
            };
            if let Some(conversion) = &mut self.conversion {
                conversion.render(&mut frame)?;
            }
            if let HostedStreamObservation::Usage(usage) = frame.observation {
                if usage == self.previous_usage {
                    frame.observation = HostedStreamObservation::None;
                } else {
                    self.previous_usage = usage;
                }
            }
            Ok(frame)
        }
        .await;
        match &parsed {
            Ok(frame) => {
                if let HostedStreamObservation::Terminal { kind, .. } = frame.observation {
                    match self.reply.take().expect("active stream reply") {
                        StreamReply::Http(reply) if kind == HostedTerminalKind::Completed => {
                            reply.lease.settle_rotation_success_with_latency(
                                crate::gateway::now_ms(),
                                None,
                            );
                        }
                        StreamReply::Socket(reply) => reply.finish(kind),
                        StreamReply::Http(_) => (),
                    }
                }
            }
            Err(_) => {
                self.reply.take();
            }
        }
        parsed.map(Some)
    }
}

enum ProtocolEvents {
    Responses(Events),
    Messages(native::Messages),
    Gemini(native::Gemini),
    Chat(text_modes::Chat),
    Interactions(text_modes::Interactions),
}

impl ProtocolEvents {
    async fn next(
        &mut self,
        framing: &mut Frames,
        response: &mut reqwest::Response,
    ) -> Result<HostedStreamFrame, HostedExecutionError> {
        use HostedStreamObservation::Usage;

        loop {
            let Some((bytes, at)) = framing.read(response).await? else {
                if let Self::Gemini(events) = self
                    && events.finished()
                {
                    return events.finish();
                }
                return Err(HostedExecutionError::OutcomeUnknown(
                    HostedUnknown::MissingTerminal,
                ));
            };
            let frame = self.observe(bytes, at)?;
            if let Self::Gemini(events) = self
                && events.finished()
            {
                // Hold the closing frames for clean EOF, but make their
                // usage available even if the connection then breaks.
                events.defer(&frame.bytes);
                if matches!(frame.observation, Usage(_)) {
                    return Ok(HostedStreamFrame::wire_only(
                        Bytes::new(),
                        frame.observation,
                    ));
                }
                continue;
            }
            return Ok(frame);
        }
    }

    fn observe(
        &mut self,
        bytes: Bytes,
        at: Instant,
    ) -> Result<HostedStreamFrame, HostedExecutionError> {
        if let Self::Chat(events) = self
            && sse::event_data(&bytes).as_ref() == b"[DONE]"
        {
            std::str::from_utf8(&bytes).map_err(|_| INVALID_RESPONSE)?;
            if !label_matches(&bytes, "message") {
                return Err(INVALID_RESPONSE);
            }
            return Ok(HostedStreamFrame::wire_only(bytes, events.done()?));
        }
        let Some(value) = parse_sse_data(&bytes)? else {
            return Ok(HostedStreamFrame::wire_only(
                bytes,
                HostedStreamObservation::None,
            ));
        };
        let kind = match self {
            Self::Gemini(_) | Self::Chat(_) => "message",
            Self::Interactions(_) => value["event_type"].as_str().ok_or(INVALID_RESPONSE)?,
            _ => value["type"].as_str().ok_or(INVALID_RESPONSE)?,
        };
        if !label_matches(&bytes, kind) {
            return Err(INVALID_RESPONSE);
        }
        // The native Messages error has its own wire response and supplier feedback.
        if matches!(self, Self::Messages(_))
            && kind == "error"
            && value["error"]["type"] == "overloaded_error"
            && value["error"]["message"].is_string()
        {
            return Err(HostedExecutionError::OutcomeUnknown(
                HostedUnknown::MessagesOverloaded,
            ));
        }
        if (kind == "error" || kind == "message" && value["error"].is_object())
            && let Some(issue) = super::HostedServiceIssue::from_event(&value)
        {
            return Err(HostedExecutionError::OutcomeUnknown(
                HostedUnknown::ServiceIssue(issue),
            ));
        }
        let observation = match self {
            Self::Responses(events) => {
                return Ok(HostedStreamFrame {
                    observation: events.observe_event(kind, &value, at)?,
                    bytes,
                    responses_event: Some(value),
                    converted_issue: None,
                });
            }
            Self::Messages(events) => events.observe(kind, &value)?,
            Self::Gemini(events) => events.observe(&value)?,
            Self::Chat(events) => {
                let observation = events.observe(&value)?;
                let bytes = if events.hide_usage_chunk(&value) {
                    Bytes::new()
                } else {
                    bytes
                };
                return Ok(HostedStreamFrame::wire_only(bytes, observation));
            }
            Self::Interactions(events) => events.observe(kind, &value)?,
        };
        Ok(HostedStreamFrame::wire_only(bytes, observation))
    }
}

#[derive(Default)]
struct Frames {
    pending: Vec<u8>,
    chunk: Bytes,
    chunk_at: Option<Instant>,
    used: usize,
}

impl Frames {
    async fn read(
        &mut self,
        response: &mut reqwest::Response,
    ) -> Result<Option<(Bytes, Instant)>, HostedExecutionError> {
        use HostedExecutionError::OutcomeUnknown;
        loop {
            if self.chunk.is_empty() {
                let chunk = tokio::time::timeout(Duration::from_secs(10), response.chunk())
                    .await
                    .map_err(|_| OutcomeUnknown(HostedUnknown::ReadTimeout))?
                    .map_err(|error| OutcomeUnknown(HostedUnknown::read_error(error)))?;
                let Some(chunk) = chunk else {
                    return if self.pending.is_empty() {
                        Ok(None)
                    } else {
                        Err(OutcomeUnknown(HostedUnknown::MissingTerminal))
                    };
                };
                self.chunk = chunk;
                self.chunk_at = Some(Instant::now());
            }
            if let Some(frame) = self.take()? {
                // Coalesced events share one timestamp, even if delivery pauses between them.
                return Ok(Some((
                    frame,
                    self.chunk_at
                        .expect("a complete frame read needs a body chunk"),
                )));
            }
        }
    }

    fn take(&mut self) -> Result<Option<Bytes>, HostedExecutionError> {
        let limit = MAX_EVENT.min(MAX_STREAM - self.used);
        let prefix = &self.chunk[..self.chunk.len().min(limit - self.pending.len())];
        if self.pending.is_empty() {
            if let Some(end) = sse::event_end(prefix) {
                self.used += end;
                return Ok(Some(self.chunk.split_to(end)));
            }
            self.pending.extend_from_slice(prefix);
        } else {
            let old = self.pending.len();
            self.pending.extend_from_slice(prefix);
            let mut cursor = sse::EventCursor::after_incomplete_prefix(old);
            if let Some(end) = cursor.next(&self.pending).map(<[u8]>::len) {
                drop(self.chunk.split_to(end - old));
                self.pending.truncate(end);
                self.used += end;
                return Ok(Some(Bytes::from(mem::take(&mut self.pending))));
            }
        }
        if self.pending.len() == limit {
            return Err(HostedExecutionError::OutcomeUnknown(
                HostedUnknown::ResponseLimit,
            ));
        }
        self.chunk = Bytes::new();
        Ok(None)
    }
}

struct Events {
    model: String,
    id: Option<String>,
    left_setup: bool,
    text_delta: bool,
    sequence: u64,
    generation: Generation,
}

impl Events {
    fn new(model: String) -> Self {
        Self {
            model,
            id: None,
            left_setup: false,
            text_delta: false,
            sequence: 0,
            generation: Generation::default(),
        }
    }

    fn setup_only(&self) -> bool {
        self.id.is_some() && !self.left_setup
    }

    fn observe_event(
        &mut self,
        kind: &str,
        value: &Value,
        at: Instant,
    ) -> Result<HostedStreamObservation, HostedExecutionError> {
        let observation = self.observe_value(kind, value, at)?;
        // Retain one bit rather than a second queue of private event bodies.
        // Never reopen the prefix on a later progress or heartbeat frame.
        self.left_setup |= !matches!(
            kind,
            "response.created" | "response.queued" | "response.in_progress"
        ) || value["response"]["output"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
            || value["response"]["usage"]["output_tokens"]
                .as_u64()
                .is_some_and(|n| n > 0);
        self.sequence = self
            .sequence
            .max(value["sequence_number"].as_u64().unwrap_or(self.sequence))
            .saturating_add(1);
        Ok(observation)
    }

    fn observe_value(
        &mut self,
        kind: &str,
        value: &Value,
        at: Instant,
    ) -> Result<HostedStreamObservation, HostedExecutionError> {
        use HostedStreamObservation::{None as NoObservation, Terminal};
        let response = &value["response"];
        let id = response["id"].as_str();
        let model = response["model"].as_str();
        let status = response["status"].as_str();
        if kind != "response.failed" && response.get("error").is_some_and(|v| !v.is_null()) {
            return Err(INVALID_RESPONSE);
        }
        if kind == "response.created" {
            let id = id
                .filter(|id| crate::is_ascii_token(id, 256))
                .ok_or(INVALID_RESPONSE)?;
            if self.id.is_some()
                || model != Some(&self.model)
                || !matches!(status, Some("queued" | "in_progress"))
            {
                return Err(INVALID_RESPONSE);
            }
            self.id = Some(id.into());
            return Ok(progress(response));
        }
        if self.id.is_none()
            || id.is_some_and(|id| Some(id) != self.id.as_deref())
            || model.is_some_and(|model| model != self.model)
            || value
                .get("response_id")
                .is_some_and(|v| v.as_str() != self.id.as_deref())
        {
            return Err(INVALID_RESPONSE);
        }
        let terminal = match kind {
            "response.completed" | "response.incomplete" | "response.failed" => {
                if id != self.id.as_deref() || model != Some(&self.model) {
                    return Err(INVALID_RESPONSE);
                }
                if status != kind.strip_prefix("response.") || !response["output"].is_array() {
                    return Err(INVALID_RESPONSE);
                }
                match (
                    kind,
                    ResponseCompletion::for_protocol(crate::WireApi::Responses, response),
                ) {
                    ("response.completed", ResponseCompletion::Completed) => {
                        HostedTerminalKind::Completed
                    }
                    ("response.incomplete", ResponseCompletion::Incomplete) => {
                        HostedTerminalKind::Incomplete
                    }
                    ("response.failed", _) => HostedTerminalKind::Failed,
                    _ => return Err(INVALID_RESPONSE),
                }
            }
            "response.in_progress" | "response.queued" => {
                if id != self.id.as_deref()
                    || model != Some(&self.model)
                    || status != kind.strip_prefix("response.")
                {
                    return Err(INVALID_RESPONSE);
                }
                return Ok(progress(response));
            }
            "response.output_text.delta" => {
                let delta = value["delta"].as_str().ok_or(INVALID_RESPONSE)?;
                self.text_delta |= !delta.trim().is_empty();
                self.generation.delta(value, delta, at);
                return Ok(NoObservation);
            }
            "response.done" | "error" => return Err(INVALID_RESPONSE),
            _ => return Ok(NoObservation),
        };
        let usage = response_usage(response);
        Ok(Terminal {
            kind: terminal,
            usage,
            text_delta: self.text_delta,
            generation: if terminal == HostedTerminalKind::Completed && self.text_delta {
                self.generation.complete(response, usage.counts[2])
            } else {
                None
            },
        })
    }
}

fn label_matches(frame: &[u8], kind: &str) -> bool {
    sse::lines(frame)
        .filter_map(|line| {
            line.strip_prefix(b"event:")
                .or_else(|| (line == b"event").then_some(b""))
        })
        .map(|label| label.strip_prefix(b" ").unwrap_or(label))
        .last()
        .is_none_or(|label| label.is_empty() || label == kind.as_bytes())
}

fn progress(response: &Value) -> HostedStreamObservation {
    let usage = response_usage(response);
    if usage == HostedUsage::default() {
        HostedStreamObservation::None
    } else {
        HostedStreamObservation::Usage(usage)
    }
}

fn parse_sse_data(frame: &[u8]) -> Result<Option<Value>, HostedExecutionError> {
    // Validate even the comments and labels that are forwarded unchanged.
    std::str::from_utf8(frame).map_err(|_| INVALID_RESPONSE)?;
    let data = sse::event_data(frame);
    if data.is_empty() {
        return Ok(None);
    }
    crate::strict_json::parse_slice(&data)
        .map(Some)
        .map_err(|_| INVALID_RESPONSE)
}
