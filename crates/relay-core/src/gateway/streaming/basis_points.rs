//! BPS wire normalization before the existing client protocol bridge.
//! Leading text is incremental; tools and their tail wait for atomic validation.

use super::{
    ResponsesEventStream, StreamChunk, StreamInput, UpstreamStream, input::encode_responses_event,
};
use crate::gateway::execution::basis_points::PreparedClientRequest;
use crate::gateway::execution::basis_points::response::stream::emit_unseen_output;
use crate::protocol::completion::ResponseCompletion;
use crate::protocol::response_events::{NormalizedEventError, checked_normalized_event};
use crate::protocol::sse_data as sse_event_data;
use axum::body::Bytes;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
use std::time::Duration;

const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_TOOLS: usize = 1024;

pub(super) mod discovery;
mod tools;
use tools::NativeTools;

fn failure_event(code: &str, parameter: Option<&str>) -> Value {
    let message = match parameter {
        Some("output.run_officejs.args.frame") => {
            crate::AdapterError::upstream_tool_arguments_frame_invalid().message()
        }
        Some("output.run_officejs.args.schema") => {
            crate::AdapterError::upstream_tool_arguments_invalid().message()
        }
        Some("output.run_officejs.args.json.eof") => {
            crate::AdapterError::upstream_tool_arguments_json_incomplete().message()
        }
        Some("output.run_officejs.args.json.syntax") => {
            crate::AdapterError::upstream_tool_arguments_json_syntax_invalid().message()
        }
        Some("output.run_officejs.args.json" | "output.run_officejs.args.object") => {
            crate::AdapterError::upstream_tool_arguments_json_invalid().message()
        }
        _ => "Basis Points stream could not be completed safely",
    };
    let mut body = json!({"type":"error","code":code,"message":message,"param":parameter});
    if let Some(parameter) = parameter {
        // The bounded diagnostics store preserves the message, not arbitrary
        // provider fields. This parameter is a local constant, never payload.
        body["message"] = json!(format!("{message} (parameter: {parameter})"));
    }
    body
}

fn failure(code: &str, parameter: Option<&str>) -> Bytes {
    encode_responses_event(initial_failure(failure_event(code, parameter)))
}

fn adapter_failure_event(error: crate::AdapterError) -> Value {
    let mut body = failure_event(error.code(), error.parameter());
    body["message"] = json!(
        error
            .parameter()
            .map(|parameter| format!("{error} (parameter: {parameter})"))
            .unwrap_or_else(|| error.to_string())
    );
    body
}

fn initial_failure(mut body: Value) -> Value {
    body["sequence_number"] = json!(0);
    body
}

enum ProgressRead {
    Chunk(Bytes),
    Transport(reqwest::Error),
    End,
    Idle,
}

struct ProgressDeadline {
    timeout: Option<Duration>,
    remaining: Option<Duration>,
    progress: crate::transport::SseProgress,
}

impl ProgressDeadline {
    fn new(timeout: Option<Duration>) -> Self {
        Self {
            timeout,
            remaining: timeout,
            progress: Default::default(),
        }
    }

    async fn next(&mut self, inner: &mut UpstreamStream) -> ProgressRead {
        let started = tokio::time::Instant::now();
        let next = match self.remaining {
            Some(deadline) => match tokio::time::timeout(deadline, inner.next()).await {
                Ok(next) => next,
                Err(_) => return ProgressRead::Idle,
            },
            None => inner.next().await,
        };
        match next {
            Some(Ok(bytes)) => {
                if let Some(remaining) = self.remaining {
                    self.remaining = if self.progress.observe(&bytes) {
                        self.timeout
                    } else {
                        Some(remaining.saturating_sub(started.elapsed()))
                    };
                }
                ProgressRead::Chunk(bytes)
            }
            Some(Err(error)) => ProgressRead::Transport(error),
            None => ProgressRead::End,
        }
    }
}

pub(in crate::gateway) fn guard_progress(
    inner: UpstreamStream,
    timeout: Option<Duration>,
) -> UpstreamStream {
    Box::pin(stream::unfold(
        (Some(inner), ProgressDeadline::new(timeout)),
        |(inner, mut deadline)| async move {
            let mut inner = inner?;
            let (chunk, inner) = match deadline.next(&mut inner).await {
                ProgressRead::Chunk(bytes) => (Ok(bytes), Some(inner)),
                ProgressRead::Idle => (
                    Ok(failure(crate::error_codes::STREAM_IDLE_TIMEOUT, None)),
                    None,
                ),
                ProgressRead::Transport(error) => (Err(error), None),
                ProgressRead::End => return None,
            };
            Some((chunk, (inner, deadline)))
        },
    ))
}

struct Translator {
    request: PreparedClientRequest,
    pending: Vec<u8>,
    output: VecDeque<Value>,
    tools: NativeTools,
    tool_barrier: Option<usize>,
    seen: HashSet<usize>,
    sequence: u64,
    terminal: bool,
}

impl Translator {
    fn new(request: impl Into<PreparedClientRequest>) -> Self {
        Self {
            request: request.into(),
            pending: Vec::new(),
            output: VecDeque::new(),
            tools: NativeTools::default(),
            tool_barrier: None,
            seen: HashSet::new(),
            sequence: 0,
            terminal: false,
        }
    }

    fn emit(&mut self, mut event: Value) {
        event["sequence_number"] = json!(self.sequence);
        self.sequence += 1;
        self.output.push_back(event);
    }

    fn reject(&mut self, parameter: &'static str) {
        self.fail(
            crate::error_codes::ADAPTER_UPSTREAM_STREAM_INVALID,
            Some(parameter),
        );
    }

    fn fail(&mut self, code: &str, parameter: Option<&str>) {
        self.emit(failure_event(code, parameter));
        self.terminal = true;
        self.pending.clear();
    }

    fn event(&mut self, mut event: Value) -> Result<(), &'static str> {
        if event.get("type").is_none() && event["error"].is_object() {
            // The raw served-model guard uses the common untyped SSE error
            // envelope. Keep its category instead of relabeling it as an
            // adapter failure when normalizing the BPS stream.
            event["type"] = json!("error");
        }
        if event["type"] == "response.done" {
            // The shared Responses reader accepts this terminal alias. Its
            // body, not the alias alone, must still prove the terminal state.
            event["type"] = match ResponseCompletion::from_responses_event(&event) {
                Some(ResponseCompletion::Completed) => json!("response.completed"),
                Some(ResponseCompletion::Incomplete) => json!("response.incomplete"),
                _ => return Err("response.status"),
            };
        }
        let kind = event["type"].as_str().ok_or("stream.event.type")?;
        if ResponseCompletion::from_responses_event(&event) == Some(ResponseCompletion::Invalid) {
            return Err("response.status");
        }
        if let Some(index) = self.tools.observe(&event)? {
            // Expansion is unknown until terminal validation; later indexes may shift.
            self.tool_barrier = Some(self.tool_barrier.map_or(index, |before| before.min(index)));
            return Ok(());
        }
        if let Some(index) = event["output_index"].as_u64() {
            let index = usize::try_from(index).map_err(|_| "stream.output_index")?;
            if index >= MAX_TOOLS {
                return Err("stream.output_index");
            }
            if self.tool_barrier.is_some_and(|barrier| index >= barrier) {
                return Ok(());
            }
            // Search progress does not publish the output item itself.
            if !matches!(
                kind,
                "response.web_search_call.in_progress"
                    | "response.web_search_call.searching"
                    | "response.web_search_call.completed"
            ) {
                self.seen.insert(index);
            }
        }
        let terminal = matches!(
            kind,
            "response.incomplete"
                | "response.failed"
                | "response.cancelled"
                | "response.canceled"
                | "error"
        );
        if kind == "response.completed" {
            let response = event
                .get("response")
                .filter(|response| response["status"] == "completed")
                .ok_or("response.status")?;
            let items = response["output"].as_array().ok_or("response.output")?;
            self.tools.complete(items)?;
            // Terminal-only or out-of-order tools must not renumber emitted text.
            let seen_items: Vec<_> = self
                .seen
                .iter()
                .map(|&index| (index, items.get(index).cloned()))
                .collect();
            let response = event["response"].take();
            let translated = match self.request.translate_value(response) {
                Ok(translated) => translated,
                Err(error) => {
                    self.emit(adapter_failure_event(error));
                    self.terminal = true;
                    self.pending.clear();
                    return Ok(());
                }
            };
            for (index, native) in seen_items {
                if native.as_ref()
                    != translated["output"]
                        .as_array()
                        .and_then(|items| items.get(index))
                    || native.is_none()
                {
                    return Err("stream.output_index");
                }
            }
            let seen = std::mem::take(&mut self.seen);
            emit_unseen_output(&translated, &seen, |event| self.emit(event));
            event["response"] = translated;
            self.terminal = true;
        } else if let Some(response) = event.get_mut("response").and_then(Value::as_object_mut) {
            // No native tool envelope may escape through lifecycle snapshots,
            // incomplete responses, failures, or cancellation.
            if let Some(output) = response.get_mut("output").and_then(Value::as_array_mut) {
                output.retain(|item| {
                    !matches!(
                        item["type"].as_str(),
                        Some("function_call" | "custom_tool_call")
                    )
                });
            }
            response.insert(
                "metadata".into(),
                self.request
                    .get("metadata")
                    .cloned()
                    .unwrap_or_else(|| json!({})),
            );
        }
        self.terminal |= terminal;
        self.emit(event);
        Ok(())
    }

    fn push(&mut self, bytes: &[u8]) {
        if self.terminal {
            return;
        }
        let mut pending = std::mem::take(&mut self.pending);
        let result = crate::protocol::sse::consume_bounded_frames(
            &mut pending,
            bytes,
            MAX_FRAME_BYTES,
            self,
            |state| state.terminal,
            Self::frame,
        );
        self.pending = pending;
        if result.is_err() {
            self.reject("stream.frame_size");
        }
    }

    fn push_normalized(&mut self, event: Value) {
        if self.terminal {
            return;
        }
        let result = match checked_normalized_event(event, MAX_FRAME_BYTES) {
            Ok(event) if event.is_object() => self.event(event),
            Ok(_) | Err(NormalizedEventError::Json) => Err("stream.event.json"),
            Err(NormalizedEventError::Size) => Err("stream.frame_size"),
        };
        if let Err(parameter) = result {
            self.reject(parameter);
        }
    }

    fn frame(&mut self, frame: &[u8]) {
        let data = sse_event_data(frame);
        if data.is_empty() {
            return;
        }
        if data.trim_ascii() == b"[DONE]" {
            self.reject("stream.terminal");
            return;
        }
        match serde_json::from_slice::<Value>(&data) {
            Ok(mut event) if event.is_object() => {
                if event.get("type").is_none() {
                    // Match the shared reader's named terminal envelopes.
                    // Never infer success from an unrelated SSE event.
                    if let Some(kind) = crate::protocol::sse_lines(frame)
                        .find_map(|line| line.strip_prefix(b"event:"))
                        .and_then(|kind| std::str::from_utf8(kind.trim_ascii()).ok())
                        .filter(|kind| {
                            matches!(
                                *kind,
                                "response.completed"
                                    | "response.done"
                                    | "response.incomplete"
                                    | "response.failed"
                                    | "response.cancelled"
                                    | "response.canceled"
                                    | "error"
                            )
                        })
                    {
                        event["type"] = json!(kind);
                    }
                }
                if let Err(parameter) = self.event(event) {
                    self.reject(parameter);
                }
            }
            _ => self.reject("stream.event.json"),
        }
    }
}

pub(super) fn translate_stream(
    mut input: StreamInput,
    request: PreparedClientRequest,
) -> ResponsesEventStream {
    let request = match request.into_response_context() {
        Ok(request) => request,
        Err(error) => {
            return Box::pin(stream::iter([Ok(initial_failure(adapter_failure_event(
                error,
            )))]));
        }
    };
    let mut translator = Translator::new(request);
    if let StreamInput::Wire { first, .. } = &mut input
        && let Some(first) = first.take()
    {
        translator.push(&first);
    }
    let input = (!translator.terminal).then_some(input);
    Box::pin(stream::unfold(
        (input, translator),
        |(mut inner, mut translator)| async move {
            loop {
                if translator.terminal {
                    // Validation has finished. Retain queued client events,
                    // not the completed provider body, until downstream drains.
                    inner = None;
                }
                if let Some(event) = translator.output.pop_front() {
                    return Some((Ok(event), (inner, translator)));
                }
                if translator.terminal {
                    return None;
                }
                match inner.as_mut()?.next().await {
                    Some(Ok(StreamChunk::Wire(bytes))) => translator.push(&bytes),
                    Some(Ok(StreamChunk::Responses(event))) => translator.push_normalized(event),
                    Some(Err(error)) => {
                        translator.terminal = true;
                        return Some((Err(error), (None, translator)));
                    }
                    None => translator.reject("stream.terminal"),
                }
            }
        },
    ))
}

#[cfg(test)]
mod tests;
