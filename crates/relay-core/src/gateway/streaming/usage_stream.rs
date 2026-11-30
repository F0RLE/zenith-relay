use super::*;
use crate::protocol::completion::{
    ChatStreamCompletion, GeminiStreamCompletion, MessagesStreamCompletion, ResponseCompletion,
};

mod ingest;

#[cfg(test)]
mod forwarding_tests;

pub(super) struct UsageStream<S> {
    pub(super) inner: Pin<Box<S>>,
    pub(super) runtime: Option<Arc<GatewayRuntime>>,
    pub(super) expected_model: Option<String>,
    pub(super) callback: crate::UsageCallback,
    pub(super) completion: CompletionCallback,
    pub(super) event: Option<UsageEvent>,
    pub(super) response_id: Option<String>,
    next_sequence: u64,
    pub(super) native_response: Option<Arc<Mutex<Option<Value>>>>,
    pub(super) tool_call_capture: Option<Arc<Mutex<crate::gateway::request::ToolCallCapture>>>,
    pub(super) native_gemini: bool,
    pub(super) native_timing: bool,
    native_gemini_completion: GeminiStreamCompletion,
    chat_completion: ChatStreamCompletion,
    messages_completion: MessagesStreamCompletion,
    pub(super) message_thread_response:
        Option<crate::protocol::message_threads::ThreadStreamResponse>,
    interactions_completion: crate::protocol::interactions::InteractionsStreamCompletion,
    pub(super) interactions_affinity: Option<Arc<super::completion::StreamCompletionSettlement>>,
    usage_snapshot: Option<Value>,
    native_replay_capture: NativeReplayCapture,
    pub(super) cooldown_hint: RateLimitBodyHint,
    pub(super) started: Instant,
    pub(super) sse_pending: Vec<u8>,
    sse_forward_pending: Vec<u8>,
    sse_forward_mode: SseForwardMode,
    pub(super) output_pending: VecDeque<Bytes>,
    // Parser buffers are cleared on rejection. Remember separately whether
    // the client owns an unfinished frame: a failure may be appended between
    // frames, never inside JSON that has already reached the client.
    client_frame_open: bool,
    pub(super) heartbeat: Pin<Box<Sleep>>,
    pub(super) terminated: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SseForwardMode {
    Detect,
    Passthrough,
    BufferedTerminal,
}

impl<S> UsageStream<S> {
    fn assemble(
        stream: S,
        runtime: Option<Arc<GatewayRuntime>>,
        callback: crate::UsageCallback,
        event: UsageEvent,
        started: Instant,
        completion: CompletionCallback,
        native_response: Option<Arc<Mutex<Option<Value>>>>,
    ) -> Self {
        let native_gemini = event.wire_api == WireApi::Gemini;
        Self {
            inner: Box::pin(stream),
            runtime,
            expected_model: None,
            callback,
            completion,
            event: Some(event),
            response_id: None,
            next_sequence: 0,
            native_response,
            tool_call_capture: None,
            native_gemini,
            native_timing: false,
            native_gemini_completion: GeminiStreamCompletion::default(),
            chat_completion: ChatStreamCompletion::default(),
            messages_completion: MessagesStreamCompletion::default(),
            message_thread_response: None,
            interactions_completion: Default::default(),
            interactions_affinity: None,
            usage_snapshot: None,
            native_replay_capture: NativeReplayCapture::default(),
            cooldown_hint: RateLimitBodyHint::default(),
            started,
            sse_pending: Vec::new(),
            sse_forward_pending: Vec::new(),
            sse_forward_mode: SseForwardMode::Detect,
            output_pending: VecDeque::new(),
            client_frame_open: false,
            heartbeat: Box::pin(sleep(SSE_HEARTBEAT_INTERVAL)),
            terminated: false,
        }
    }

    #[cfg(test)]
    pub(super) fn new(
        stream: S,
        callback: crate::UsageCallback,
        event: UsageEvent,
        started: Instant,
        completion: CompletionCallback,
    ) -> Self {
        Self::assemble(stream, None, callback, event, started, completion, None)
    }

    pub(super) fn with_runtime(
        stream: S,
        runtime: Arc<GatewayRuntime>,
        event: UsageEvent,
        started: Instant,
        completion: CompletionCallback,
        native_response: Option<Arc<Mutex<Option<Value>>>>,
    ) -> Self {
        let callback = runtime.usage.clone();
        Self::assemble(
            stream,
            Some(runtime),
            callback,
            event,
            started,
            completion,
            native_response,
        )
    }
}

impl<S, E> Stream for UsageStream<S>
where
    S: Stream<Item = std::result::Result<Bytes, E>>,
    E: std::error::Error + 'static,
{
    type Item = std::result::Result<Bytes, E>;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.as_mut().get_mut();
        loop {
            if let Some(bytes) = this.output_pending.pop_front() {
                return Poll::Ready(Some(Ok(bytes)));
            }
            if this.terminated {
                return Poll::Ready(None);
            }
            match this.inner.as_mut().poll_next(context) {
                Poll::Ready(Some(Ok(bytes))) => {
                    let now = TokioInstant::now();
                    this.heartbeat.as_mut().reset(now + SSE_HEARTBEAT_INTERVAL);
                    let origin = this
                        .event
                        .as_ref()
                        .map(UsageStream::<S>::stream_error_origin)
                        .unwrap_or(crate::ErrorOrigin::Relay);
                    let valid = if this.native_gemini {
                        this.ingest_native_gemini(&bytes)
                    } else {
                        this.ingest_sse(&bytes)
                    };
                    if valid {
                        let forwarded = this.forward_sse_bytes(&bytes, origin);
                        if !forwarded.is_empty() {
                            this.client_frame_open = !this.sse_pending.is_empty();
                            return Poll::Ready(Some(Ok(Bytes::from(forwarded))));
                        }
                    } else {
                        this.sse_forward_pending.clear();
                        this.sse_forward_mode = SseForwardMode::Detect;
                    }
                    if let Some(failure) = this.output_pending.pop_front() {
                        return Poll::Ready(Some(Ok(failure)));
                    }
                    if !valid {
                        return Poll::Ready(None);
                    }
                }
                Poll::Ready(Some(Err(error))) => {
                    this.record_transport_error(&error);
                    this.sse_forward_pending.clear();
                    this.sse_forward_mode = SseForwardMode::Detect;
                    if this.fail_stream(error_codes::UPSTREAM_STREAM) {
                        continue;
                    }
                    return Poll::Ready(Some(Err(error)));
                }
                Poll::Ready(None) => {
                    if !this.sse_forward_pending.is_empty() {
                        let pending = std::mem::take(&mut this.sse_forward_pending);
                        this.sse_forward_mode = SseForwardMode::Detect;
                        this.client_frame_open = !this.sse_pending.is_empty();
                        return Poll::Ready(Some(Ok(Bytes::from(pending))));
                    }
                    if this.native_gemini {
                        if !this.sse_pending.is_empty() {
                            this.fail_stream(error_codes::STREAM_INCOMPLETE);
                        } else {
                            match this.native_gemini_completion.outcome() {
                                ResponseCompletion::Completed => this.finish(Some(true), None),
                                ResponseCompletion::Incomplete => {
                                    this.finish(
                                        Some(false),
                                        Some(error_codes::RESPONSE_INCOMPLETE),
                                    );
                                }
                                ResponseCompletion::Invalid => {
                                    this.fail_stream(error_codes::STREAM_INCOMPLETE);
                                }
                            }
                        }
                        this.sse_pending.clear();
                        this.terminated = true;
                        return Poll::Ready(None);
                    }
                    if this.event.as_ref().is_some_and(|event| event.success) {
                        if this.fail_stream(error_codes::STREAM_INCOMPLETE) {
                            continue;
                        }
                    } else {
                        this.finish(None, None);
                    }
                    this.sse_pending.clear();
                    this.terminated = true;
                    return Poll::Ready(None);
                }
                Poll::Pending => {
                    // Keep the client connection alive without imposing a
                    // deadline on the provider's next output.
                    // Chunks are forwarded immediately, so a heartbeat is safe
                    // only between complete SSE events, never inside a frame.
                    if this.sse_pending.is_empty()
                        && this.sse_forward_pending.is_empty()
                        && this.heartbeat.as_mut().poll(context).is_ready()
                    {
                        this.heartbeat
                            .as_mut()
                            .reset(TokioInstant::now() + SSE_HEARTBEAT_INTERVAL);
                        return Poll::Ready(Some(Ok(Bytes::from_static(SSE_HEARTBEAT))));
                    }
                    return Poll::Pending;
                }
            }
        }
    }
}

impl<S> Drop for UsageStream<S> {
    fn drop(&mut self) {
        self.finish(Some(false), Some(error_codes::CLIENT_CANCELLED));
    }
}
