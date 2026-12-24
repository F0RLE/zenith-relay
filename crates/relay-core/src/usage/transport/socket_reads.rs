use crate::protocol::response_events::ResponsesDeltaKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Arc, OnceLock};

pub(crate) type SocketTimer = Arc<OnceLock<SocketTiming>>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SocketTiming {
    pub terminal_ms: u64,
    pub reads: WebsocketReadDiagnostics,
}

/// One SIWC send. Times are offsets from send or durations, not wire timestamps.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebsocketReadDiagnostics {
    pub event_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_event_ms: Option<u64>,
    pub text_delta_count: u64,
    pub text_delta_bytes: u64,
    pub largest_text_delta_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_text_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_text_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_text_gap_ms: Option<u64>,
    pub max_read_wait_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_read_pause_ms: Option<u64>,
}

impl WebsocketReadDiagnostics {
    pub(crate) fn observe_read(&mut self, previous: Option<u64>, start: u64, end: u64) {
        self.max_read_wait_ms = self.max_read_wait_ms.max(end.saturating_sub(start));
        if let Some(previous) = previous {
            let pause = start.saturating_sub(previous);
            self.max_read_pause_ms = Some(self.max_read_pause_ms.unwrap_or(0).max(pause));
        }
    }

    pub(crate) fn observe_event(&mut self, kind: &str, event: &Value, read_ms: u64) {
        self.event_count += 1;
        self.first_event_ms.get_or_insert(read_ms);
        if ResponsesDeltaKind::from_event_type(kind) != Some(ResponsesDeltaKind::Text) {
            return;
        }
        let Some(delta) = event
            .get("delta")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let bytes = delta.len() as u64;
        self.text_delta_count += 1;
        self.text_delta_bytes += bytes;
        self.largest_text_delta_bytes = self.largest_text_delta_bytes.max(bytes);
        self.first_text_ms.get_or_insert(read_ms);
        if let Some(previous) = self.last_text_ms.replace(read_ms) {
            let gap = read_ms.saturating_sub(previous);
            self.max_text_gap_ms = Some(self.max_text_gap_ms.unwrap_or(0).max(gap));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn socket_reads_separate_wait_from_backpressure_and_count_only_text() {
        let mut reads = WebsocketReadDiagnostics::default();
        reads.observe_read(None, 10, 60);
        assert_eq!(reads.max_read_pause_ms, None);
        reads.observe_read(Some(60), 200, 220);
        reads.observe_read(Some(220), 220, 221);
        assert_eq!(reads.max_read_wait_ms, 50);
        assert_eq!(reads.max_read_pause_ms, Some(140));
        let text = "response.output_text.delta";
        reads.observe_event("response.created", &json!({}), 60);
        reads.observe_event(
            "response.function_call_arguments.delta",
            &json!({"delta":"{}"}),
            220,
        );
        reads.observe_event(text, &json!({"delta":""}), 221);
        reads.observe_event(
            "response.output_text.done",
            &json!({"text":"snapshot"}),
            222,
        );
        assert_eq!(reads.first_text_ms, None);
        reads.observe_event(text, &json!({"delta":"ёж"}), 500);
        assert_eq!(reads.max_text_gap_ms, None);
        reads.observe_event(text, &json!({"delta":"a"}), 500);
        assert_eq!(reads.max_text_gap_ms, Some(0));
        reads.observe_event(text, &json!({"delta":"b"}), 870);
        reads.observe_event(text, &json!({"delta":"c"}), 871);
        assert_eq!(reads.max_text_gap_ms, Some(370));
        assert_eq!(reads.event_count, 8);
        assert_eq!(reads.first_event_ms, Some(60));
        assert_eq!(reads.first_text_ms, Some(500));
        assert_eq!(reads.last_text_ms, Some(871));
        assert_eq!(reads.text_delta_count, 4);
        assert_eq!(reads.text_delta_bytes, 7);
        assert_eq!(reads.largest_text_delta_bytes, 4);
    }
}
