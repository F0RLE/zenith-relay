use super::FrameOutput;
use crate::gateway::{errors::UpstreamEvent, served_model::served_model_mismatch};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const MAX_CAPTURE_BYTES: usize = 2 * 1024 * 1024;
const MAX_CAPTURE_ITEMS: usize = 1_024;

/// Volatile replay input, never diagnostics. Deltas alone cannot reconstruct
/// phase, tool state, or reasoning; retain the upstream's completed items.
#[derive(Default)]
pub(crate) struct NativeReplayCapture {
    captured_items: Vec<(Option<u64>, Value)>,
    pending: BTreeSet<u64>,
    retained_bytes: usize,
    unindexed_output: bool,
    disabled: bool,
}

impl NativeReplayCapture {
    /// Reuse the stream's error/model policy without replacing its client-facing
    /// failure. Rejected events permanently disqualify this replay checkpoint.
    pub(crate) fn validate_for_replay(&mut self, event: &Value, expected_model: Option<&str>) {
        if self.disabled {
            return;
        }
        if UpstreamEvent::new(event).has_payload_failure()
            || expected_model.is_some_and(|expected| served_model_mismatch(event, expected))
        {
            self.disable();
        }
    }

    pub(crate) fn observe(&mut self, event_payload: &Value) {
        self.observe_event(event_payload, None);
    }

    pub(in crate::gateway) fn observe_event(
        &mut self,
        event_payload: &Value,
        output: Option<FrameOutput>,
    ) {
        if self.disabled {
            return;
        }
        let event_type = event_payload.get("type").and_then(Value::as_str);
        let output_index = event_payload.get("output_index").and_then(Value::as_u64);
        if event_type == Some("response.output_item.done") {
            if event_payload.get("output_index").is_some() && output_index.is_none() {
                self.unindexed_output = true;
            }
            let Some(output_item) = event_payload
                .get("item")
                .filter(|output_item| output_item.is_object())
            else {
                self.unindexed_output = true;
                return;
            };
            let Some(item_size) = crate::json_size::serialized_len(output_item, MAX_CAPTURE_BYTES)
            else {
                self.disable();
                return;
            };
            let replacement = output_index.and_then(|index| {
                self.captured_items
                    .iter()
                    .position(|captured_item| captured_item.0 == Some(index))
            });
            if replacement.is_some_and(|index| {
                crate::protocol::response_snapshots::validate_unchanged(
                    &self.captured_items[index].1,
                    output_item,
                )
                .is_err()
            }) {
                self.disable();
                return;
            }
            let replaced_bytes = replacement.map_or(0, |index| {
                crate::json_size::serialized_len(&self.captured_items[index].1, MAX_CAPTURE_BYTES)
                    .expect("retained item fits the capture bound")
            });
            let retained_bytes = self.retained_bytes - replaced_bytes + item_size;
            if retained_bytes > MAX_CAPTURE_BYTES
                || replacement.is_none() && self.captured_items.len() >= MAX_CAPTURE_ITEMS
            {
                self.disable();
                return;
            }
            self.retained_bytes = retained_bytes;
            if let Some(output_index) = output_index {
                self.pending.remove(&output_index);
            }
            if let Some(index) = replacement {
                self.captured_items[index].1 = output_item.clone();
            } else {
                self.captured_items
                    .push((output_index, output_item.clone()));
            }
        } else if event_type == Some("response.output_item.added")
            || event_type.is_some_and(|event_type| {
                event_type.starts_with("response.") && event_type.ends_with(".delta")
            })
            || {
                let output =
                    output.unwrap_or_else(|| FrameOutput::classify(event_payload, event_type));
                output.semantic || output.compaction
            }
        {
            self.observe_response_delta(output_index);
        }
    }

    pub(in crate::gateway) fn observe_response_delta(&mut self, output_index: Option<u64>) {
        if self.disabled {
            return;
        }
        if let Some(index) = output_index {
            self.pending.insert(index);
            if self.pending.len() > MAX_CAPTURE_ITEMS {
                self.disable();
            }
        } else {
            self.unindexed_output = true;
        }
    }

    pub(in crate::gateway) fn mark_unmaterialized(&mut self) {
        self.unindexed_output = true;
    }

    fn disable(&mut self) {
        self.disabled = true;
        self.captured_items.clear();
        self.pending.clear();
        self.retained_bytes = 0;
    }

    pub(crate) fn finish(
        self,
        completed_response: Option<Value>,
        response_id: Option<&str>,
    ) -> Option<Value> {
        if self.disabled {
            return None;
        }
        let mut replay_response = completed_response.unwrap_or_else(|| json!({}));
        let response_object = replay_response.as_object_mut()?;
        if let Some(id) = response_object.get("id") {
            let id = id.as_str().filter(|id| !id.trim().is_empty())?;
            if response_id.is_some_and(|observed| observed != id) {
                return None;
            }
        } else {
            let response_id_value =
                response_id.filter(|response_id_value| !response_id_value.trim().is_empty())?;
            response_object.insert(
                "id".to_string(),
                Value::String(response_id_value.to_string()),
            );
        }
        if response_object
            .get("output")
            .is_some_and(|output| !output.is_array())
        {
            return None;
        }
        let output_items = response_object.get("output").and_then(Value::as_array);
        if output_items.is_none_or(Vec::is_empty) {
            if self.unindexed_output || !self.pending.is_empty() {
                return None;
            }
            if self.captured_items.is_empty() && output_items.is_none() {
                return None;
            }
            response_object.insert(
                "output".to_string(),
                Value::Array(
                    crate::protocol::response_snapshots::ordered_completed_output(
                        self.captured_items,
                    )
                    .ok()?,
                ),
            );
        } else {
            crate::protocol::response_snapshots::reconcile_completed_output(
                &self.captured_items,
                response_object.get_mut("output")?.as_array_mut()?,
            )
            .ok()?;
        }
        crate::json_size::serialized_len(&replay_response, MAX_CAPTURE_BYTES)?;
        Some(replay_response)
    }
}

#[cfg(test)]
mod accounting;

#[cfg(test)]
mod malformed;

#[cfg(test)]
mod ordering;

#[cfg(test)]
mod validation;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_output_preserves_phase_and_encrypted_reasoning() {
        let mut capture = NativeReplayCapture::default();
        capture.observe(&json!({"type":"response.output_text.delta","delta":"hello"}));
        let response = json!({"id":"resp_complete","output":[
            {"type":"reasoning","encrypted_content":"synthetic","summary":[]},
            {"type":"message","role":"assistant","phase":"final_answer",
             "content":[{"type":"output_text","text":"hello"}]}
        ]});
        assert_eq!(capture.finish(Some(response.clone()), None), Some(response));
    }

    #[test]
    fn terminal_snapshot_keeps_completed_reasoning_ciphertext() {
        let reasoning = json!({"type":"reasoning","id":"rs_synthetic","summary":[],
            "status":"completed","encrypted_content":"synthetic-done-cipher"});
        let call = json!({"type":"function_call","id":"fc_synthetic","call_id":"call_synthetic",
            "name":"lookup","arguments":"{}","status":"completed"});
        for replacement in [
            None,
            Some(Value::Null),
            Some(json!("synthetic-terminal-cipher")),
        ] {
            let mut terminal_reasoning = reasoning.clone();
            terminal_reasoning
                .as_object_mut()
                .unwrap()
                .remove("encrypted_content");
            if let Some(replacement) = replacement {
                terminal_reasoning["encrypted_content"] = replacement;
            }
            let mut capture = NativeReplayCapture::default();
            capture.observe(
                &json!({"type":"response.output_item.done","output_index":0,"item":reasoning}),
            );
            capture
                .observe(&json!({"type":"response.output_item.done","output_index":1,"item":call}));
            let response = capture
                .finish(
                    Some(json!({"id":"resp_synthetic","status":"completed",
                "output":[terminal_reasoning,call]})),
                    None,
                )
                .unwrap();
            assert_eq!(response["output"], json!([reasoning, call]));
        }
    }

    #[test]
    fn sparse_terminal_requires_completed_items_for_every_observed_index() {
        let mut capture = NativeReplayCapture::default();
        capture
            .observe(&json!({"type":"response.output_text.delta","output_index":0,"delta":"text"}));
        capture.observe(&json!({"type":"response.output_item.done","output_index":1,
            "item":{"type":"function_call","call_id":"call_1","name":"lookup","arguments":"{}"}}));
        assert!(
            capture
                .finish(Some(json!({"id":"resp_partial"})), None)
                .is_none()
        );
    }

    #[test]
    fn completed_items_replace_deltas_without_losing_order_or_phase() {
        let mut capture = NativeReplayCapture::default();
        capture
            .observe(&json!({"type":"response.output_text.delta","output_index":0,"delta":"text"}));
        let message = json!({"type":"message","role":"assistant","phase":"commentary",
            "content":[{"type":"output_text","text":"text"}]});
        let call =
            json!({"type":"function_call","call_id":"call_1","name":"lookup","arguments":"{}"});
        capture.observe(&json!({"type":"response.output_item.done","output_index":1,"item":call}));
        capture
            .observe(&json!({"type":"response.output_item.done","output_index":0,"item":message}));
        let response = capture
            .finish(Some(json!({"id":"resp_complete","output":[]})), None)
            .unwrap();
        assert_eq!(response["output"], json!([message, call]));
    }

    #[test]
    fn unindexed_text_is_never_synthesized_into_an_assistant_message() {
        let mut capture = NativeReplayCapture::default();
        capture.observe(&json!({"type":"response.output_text.delta","delta":"hello"}));
        assert!(
            capture
                .finish(Some(json!({"id":"resp_sparse","output":[]})), None)
                .is_none()
        );
    }

    #[test]
    fn capture_stops_retaining_oversized_output_without_truncating_history() {
        let mut capture = NativeReplayCapture::default();
        capture.observe(&json!({"type":"response.output_item.done","item":{
            "type":"message","content":"x".repeat(MAX_CAPTURE_BYTES)}}));
        assert!(capture.captured_items.is_empty());
        assert!(
            capture
                .finish(Some(json!({"id":"resp_large","output":[]})), None)
                .is_none()
        );
    }

    #[test]
    fn response_delta_index_tracking_does_not_need_the_payload_tree() {
        let mut indexed_capture = NativeReplayCapture::default();
        let mut from_index = NativeReplayCapture::default();
        indexed_capture
            .observe(&json!({"type":"response.output_text.delta","output_index":2,"delta":"x"}));
        from_index.observe_response_delta(Some(2));
        assert_eq!(indexed_capture.pending, from_index.pending);
        assert_eq!(
            indexed_capture.unindexed_output,
            from_index.unindexed_output
        );

        let mut unindexed_capture = NativeReplayCapture::default();
        let mut unindexed_fast = NativeReplayCapture::default();
        unindexed_capture
            .observe(&json!({"type":"response.function_call_arguments.delta","delta":"{"}));
        unindexed_fast.observe_response_delta(None);
        assert!(unindexed_capture.unindexed_output);
        assert!(unindexed_fast.unindexed_output);
        assert!(unindexed_capture.pending.is_empty());
        assert!(unindexed_fast.pending.is_empty());
    }
}
