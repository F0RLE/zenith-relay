use super::apply_usage;
use crate::GatewayRuntime;
use crate::gateway::streaming::{TerminalEvent, fast_response_delta, parse_sse_event};
use serde_json::Value;

pub(in crate::gateway) struct PendingUsageObservation<'a> {
    runtime: &'a GatewayRuntime,
    request_id: &'a str,
    usage_snapshot: Option<Box<Value>>,
    attempt: u16,
    finished: bool,
}

#[cfg(test)]
mod tests;

impl<'a> PendingUsageObservation<'a> {
    pub(in crate::gateway) fn new(
        runtime: &'a GatewayRuntime,
        request_id: &'a str,
        attempt: u16,
    ) -> Self {
        Self {
            runtime,
            request_id,
            usage_snapshot: None,
            attempt,
            finished: false,
        }
    }

    pub(in crate::gateway) fn observe_frame(&mut self, frame: &[u8]) {
        if self.accepts_frame(frame.len()) && fast_response_delta(frame).is_none() {
            self.record(&parse_sse_event(frame));
        }
    }

    pub(in crate::gateway) fn observe_event(&mut self, event: &TerminalEvent, frame_bytes: usize) {
        if self.accepts_frame(frame_bytes) {
            self.record(event);
        }
    }

    fn accepts_frame(&mut self, bytes: usize) -> bool {
        self.finished |= bytes > crate::protocol::sse::MAX_EVENT_BYTES;
        !self.finished
    }

    fn record(&mut self, event: &TerminalEvent) {
        self.finished = event.ends_usage_stream();
        if let Some(usage) = event
            .reported_usage()
            .and_then(|usage| crate::protocol::merge_usage(&mut self.usage_snapshot, usage))
        {
            self.runtime
                .observe_pending_dispatch(self.request_id, self.attempt, |event| {
                    apply_usage(event, usage);
                });
        }
    }
}
