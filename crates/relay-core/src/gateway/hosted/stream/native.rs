use super::{
    HostedExecutionError, HostedGeminiToken, HostedStreamFrame, HostedStreamObservation,
    HostedTerminalKind, HostedUnknown, HostedUsage, INVALID_RESPONSE, label_matches,
};
use crate::WireApi;
use crate::gateway::hosted::meter::CacheWrites;
use crate::gateway::hosted::native::{
    MessagesUsage, gemini_counts, gemini_shape, hosted_has_text, message_identity,
};
use crate::protocol::{
    completion::{GeminiStreamCompletion, MessagesStreamCompletion, ResponseCompletion},
    message_threads::ThreadStreamResponse,
    sse,
};
use axum::body::Bytes;
use serde_json::Value;

type Observation = Result<HostedStreamObservation, HostedExecutionError>;

fn payload(frame: &[u8]) -> Result<Option<Value>, HostedExecutionError> {
    std::str::from_utf8(frame).map_err(|_| INVALID_RESPONSE)?;
    let data = sse::event_data(frame);
    if data.is_empty() {
        return Ok(None);
    }
    crate::strict_json::parse_slice(&data)
        .map(Some)
        .map_err(|_| INVALID_RESPONSE)
}

fn update(previous: &mut HostedUsage, next: HostedUsage) -> Result<(), HostedExecutionError> {
    if previous
        .counts
        .iter()
        .zip(next.counts)
        .any(|(old, new)| old.zip(new).is_some_and(|(old, new)| new < old))
    {
        return Err(INVALID_RESPONSE);
    }
    // Do not fill gaps in input components with counts from a different snapshot.
    if next.counts[0].is_some() || next.writes != CacheWrites::None {
        previous.counts[..2].copy_from_slice(&next.counts[..2]);
        previous.writes = next.writes;
    }
    if next.counts[2].is_some() {
        previous.counts[2] = next.counts[2];
    }
    Ok(())
}

fn terminal(outcome: ResponseCompletion, usage: HostedUsage, text_delta: bool) -> Observation {
    let kind = match outcome {
        ResponseCompletion::Completed => HostedTerminalKind::Completed,
        ResponseCompletion::Incomplete => HostedTerminalKind::Incomplete,
        ResponseCompletion::Invalid => return Err(INVALID_RESPONSE),
    };
    Ok(HostedStreamObservation::Terminal {
        kind,
        usage,
        text_delta,
        generation: None,
    })
}

#[derive(Default)]
pub(super) struct Messages {
    completion: MessagesStreamCompletion,
    counters: MessagesUsage,
    usage: HostedUsage,
    text: bool,
    thread: Option<(String, ThreadStreamResponse)>,
}

impl Messages {
    pub(super) fn new(thread_model: Option<String>) -> Self {
        Self {
            thread: thread_model.map(|model| (model, ThreadStreamResponse::default())),
            ..Self::default()
        }
    }

    pub(super) fn message_thread_id(&self) -> Option<&str> {
        self.thread.as_ref()?.1.response_id()
    }

    pub(super) fn observe(&mut self, frame: &[u8]) -> Observation {
        let Some(value) = payload(frame)? else {
            return Ok(HostedStreamObservation::None);
        };
        let kind = value["type"].as_str().ok_or(INVALID_RESPONSE)?;
        if !label_matches(frame, kind) {
            return Err(INVALID_RESPONSE);
        }
        if kind == "error"
            && value["error"]["type"] == "overloaded_error"
            && value["error"]["message"].is_string()
        {
            return Err(HostedExecutionError::OutcomeUnknown(
                HostedUnknown::MessagesOverloaded,
            ));
        }
        let done = self
            .completion
            .observe(&value)
            .map_err(|_| INVALID_RESPONSE)?;
        if let Some((model, thread)) = &mut self.thread {
            if kind == "message_start" && value["message"]["model"] != *model {
                self.thread = None;
            } else {
                thread.observe(&value);
            }
        }
        match kind {
            "message_start" | "message_delta" => {
                let usage = if kind == "message_start" {
                    message_identity(&value["message"]).ok_or(INVALID_RESPONSE)?;
                    &value["message"]["usage"]
                } else {
                    &value["usage"]
                };
                if !usage.is_null() {
                    let next = self.counters.observe(usage).ok_or(INVALID_RESPONSE)?;
                    update(&mut self.usage, next)?;
                    return Ok(HostedStreamObservation::Usage(self.usage));
                }
            }
            "content_block_delta" if value["delta"]["type"] == "text_delta" => {
                self.text |= !value["delta"]["text"]
                    .as_str()
                    .ok_or(INVALID_RESPONSE)?
                    .trim()
                    .is_empty();
            }
            "content_block_start" if value["content_block"]["type"] == "text" => {
                self.text |= !value["content_block"]["text"]
                    .as_str()
                    .ok_or(INVALID_RESPONSE)?
                    .trim()
                    .is_empty();
            }
            _ => (),
        }
        if let Some(outcome) = done {
            return terminal(outcome, self.usage, self.text);
        }
        Ok(HostedStreamObservation::None)
    }
}

#[derive(Default)]
pub(super) struct Gemini {
    completion: GeminiStreamCompletion,
    usage: HostedUsage,
    text: bool,
    pending: Vec<u8>,
    pub(super) continuation: Option<HostedGeminiToken>,
}

impl Gemini {
    pub(super) fn new(allow_empty_stop: bool) -> Self {
        Self {
            completion: GeminiStreamCompletion::with_empty_stop(allow_empty_stop),
            ..Self::default()
        }
    }

    pub(super) fn observe(&mut self, frame: &[u8]) -> Observation {
        let Some(value) = payload(frame)? else {
            return Ok(HostedStreamObservation::None);
        };
        if !label_matches(frame, "message") {
            return Err(INVALID_RESPONSE);
        }
        gemini_shape(&value).ok_or(INVALID_RESPONSE)?;
        if !value["candidates"].is_array()
            && !value["promptFeedback"].is_object()
            && !value["usageMetadata"].is_object()
        {
            return Err(INVALID_RESPONSE);
        }
        self.completion
            .observe(&value)
            .map_err(|_| INVALID_RESPONSE)?;
        if let Some(token) = HostedGeminiToken::from_response(&value) {
            self.continuation = Some(token);
        }
        self.text |= hosted_has_text(WireApi::Gemini, &value);
        if let Some(usage) = value.get("usageMetadata")
            && !usage.is_null()
        {
            let next = HostedUsage::without_writes(gemini_counts(usage).ok_or(INVALID_RESPONSE)?);
            update(&mut self.usage, next)?;
            return Ok(HostedStreamObservation::Usage(self.usage));
        }
        Ok(HostedStreamObservation::None)
    }

    pub(super) fn finished(&self) -> bool {
        self.completion.outcome().is_terminal()
    }

    pub(super) fn defer(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
    }

    pub(super) fn finish(&mut self) -> Result<HostedStreamFrame, HostedExecutionError> {
        Ok(HostedStreamFrame {
            observation: terminal(self.completion.outcome(), self.usage, self.text)?,
            bytes: Bytes::from(std::mem::take(&mut self.pending)),
        })
    }
}
