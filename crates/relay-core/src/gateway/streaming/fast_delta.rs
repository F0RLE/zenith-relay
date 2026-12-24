use crate::protocol::response_events::ResponsesDeltaKind;
use crate::usage::TransportDiagnostics;
use serde::Deserialize;
use serde::de::IgnoredAny;

/// Ordinary Responses token delta.
///
/// `output_index` is absent when the upstream did not number the output.
/// `nonempty_text` is the same text signal the full parser uses for time to
/// first token.
pub(in crate::gateway) struct FastResponseDelta {
    pub(in crate::gateway) output_index: Option<u64>,
    pub(in crate::gateway) sequence_number: Option<u64>,
    pub(in crate::gateway) nonempty_text: bool,
    kind: ResponsesDeltaKind,
}

impl FastResponseDelta {
    pub(super) fn observe_sse_timing(&self, transport: &mut TransportDiagnostics, elapsed_ms: u64) {
        let timing = transport.stream_response.get_or_insert_default();
        timing.observe_event(true, self.nonempty_text, elapsed_ms);
        if self.nonempty_text {
            timing.observe_responses_delta(self.kind, elapsed_ms);
        }
    }
}

/// Classifies one complete JSON payload without building a `serde_json::Value`.
///
/// Streaming time is dominated by `response.*.delta` frames. Usage, terminal
/// status, identifiers, tool items, and anything else that can change
/// settlement stay on the full parser. A `None` result is not an error.
pub(in crate::gateway) fn fast_response_delta_json(
    sse_json_payload: &[u8],
) -> Option<FastResponseDelta> {
    if !sse_json_payload
        .windows(6)
        .any(|window| window == b".delta")
    {
        return None;
    }
    let parsed: FastDeltaBody<'_> = serde_json::from_slice(sse_json_payload).ok()?;
    if parsed.has_slow_fields() {
        return None;
    }
    // Other events, including compaction, stay on the full parser.
    let kind = ResponsesDeltaKind::from_event_type(parsed.event_type?)?;
    Some(FastResponseDelta {
        output_index: parsed.output_index,
        sequence_number: parsed.sequence_number,
        nonempty_text: parsed.delta_text.is_some_and(|delta| !delta.0.is_empty()),
        kind,
    })
}

/// `frame` must be one complete SSE event, including its blank-line terminator.
pub(in crate::gateway) fn fast_response_delta(frame: &[u8]) -> Option<FastResponseDelta> {
    fast_response_delta_json(single_json_data(frame)?)
}

// Serde only borrows Cow directly; the wrapper preserves borrowing inside Option.
#[derive(Deserialize)]
#[serde(transparent)]
struct DeltaText<'a>(#[serde(borrow)] std::borrow::Cow<'a, str>);

#[derive(Deserialize)]
struct FastDeltaBody<'a> {
    #[serde(borrow, default, rename = "type")]
    event_type: Option<&'a str>,
    #[serde(borrow, default, rename = "delta")]
    delta_text: Option<DeltaText<'a>>,
    #[serde(default)]
    output_index: Option<u64>,
    #[serde(default)]
    sequence_number: Option<u64>,
    #[serde(default)]
    usage: Option<IgnoredAny>,
    #[serde(default, rename = "usageMetadata")]
    usage_metadata: Option<IgnoredAny>,
    #[serde(default)]
    error: Option<IgnoredAny>,
    #[serde(default)]
    response: Option<IgnoredAny>,
    #[serde(default)]
    message: Option<IgnoredAny>,
    #[serde(default, rename = "body")]
    response_body: Option<IgnoredAny>,
    #[serde(default)]
    service_tier: Option<IgnoredAny>,
    #[serde(default)]
    choices: Option<IgnoredAny>,
    #[serde(default)]
    candidates: Option<IgnoredAny>,
    #[serde(default)]
    content_block: Option<IgnoredAny>,
    #[serde(default)]
    id: Option<IgnoredAny>,
    #[serde(default, rename = "item")]
    response_item: Option<IgnoredAny>,
    #[serde(default)]
    status: Option<IgnoredAny>,
    #[serde(default)]
    model: Option<IgnoredAny>,
    #[serde(default, rename = "modelVersion")]
    model_version: Option<IgnoredAny>,
    #[serde(default)]
    prompt_cache_options: Option<IgnoredAny>,
    #[serde(default)]
    prompt_cache_retention: Option<IgnoredAny>,
    #[serde(default)]
    prompt_cache_diagnostics: Option<IgnoredAny>,
}

impl FastDeltaBody<'_> {
    fn has_slow_fields(&self) -> bool {
        self.usage.is_some()
            || self.usage_metadata.is_some()
            || self.error.is_some()
            || self.response.is_some()
            || self.message.is_some()
            || self.response_body.is_some()
            || self.service_tier.is_some()
            || self.choices.is_some()
            || self.candidates.is_some()
            || self.content_block.is_some()
            || self.id.is_some()
            || self.response_item.is_some()
            || self.status.is_some()
            || self.model.is_some()
            || self.model_version.is_some()
            || self.prompt_cache_options.is_some()
            || self.prompt_cache_retention.is_some()
            || self.prompt_cache_diagnostics.is_some()
    }
}

fn single_json_data(frame: &[u8]) -> Option<&[u8]> {
    let mut data_payload = None;
    for line in crate::protocol::sse_lines(frame) {
        if line.is_empty() || line.first() == Some(&b':') {
            continue;
        }
        if let Some(line_payload) = line.strip_prefix(b"data:") {
            if data_payload.is_some() {
                return None;
            }
            data_payload = Some(line_payload.strip_prefix(b" ").unwrap_or(line_payload));
            continue;
        }
        match line.split(|byte| *byte == b':').next() {
            Some(b"event" | b"id" | b"retry") => {}
            _ => return None,
        }
    }
    let data_payload = trim_ascii(data_payload?);
    data_payload
        .first()
        .is_some_and(|byte| *byte == b'{')
        .then_some(data_payload)
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|byte| !byte.is_ascii_whitespace())
        .map_or(start, |index| index + 1);
    &bytes[start..end]
}

#[cfg(test)]
mod tests {
    use super::{fast_response_delta, fast_response_delta_json};
    use crate::usage::TransportDiagnostics;
    use serde_json::json;

    #[test]
    fn fast_and_full_sse_observers_record_the_same_delta_timings() {
        for (kind, text, reasoning, tool) in [
            ("response.output_text.delta", true, false, false),
            ("response.reasoning_text.delta", false, true, false),
            ("response.reasoning_summary_text.delta", false, true, false),
            ("response.function_call_arguments.delta", false, false, true),
            ("response.custom_tool_call_input.delta", false, false, true),
            ("response.refusal.delta", false, false, false),
            ("response.mcp_call_arguments.delta", false, false, false),
            (
                "response.code_interpreter_call_code.delta",
                false,
                false,
                false,
            ),
        ] {
            let mut fast: TransportDiagnostics =
                serde_json::from_value(json!({"upstream":"http","mode":"native"})).unwrap();
            let mut full = fast.clone();
            for (delta, ms) in [("", 0), ("synthetic", 7), ("later", 19)] {
                let event = json!({"type":kind,"delta":delta});
                let frame = format!("data: {event}\n\n");
                fast_response_delta(frame.as_bytes())
                    .unwrap()
                    .observe_sse_timing(&mut fast, ms);
                super::super::parse_sse_event(frame.as_bytes()).observe_sse_timing(&mut full, ms);
                assert_eq!(fast.stream_response, full.stream_response, "{event}");
            }
            let timing = fast.stream_response.unwrap();
            assert_eq!(timing.sse_json_first_ms, Some(0), "{kind}");
            assert_eq!(timing.upstream_output_first_ms, Some(7), "{kind}");
            assert_eq!(timing.upstream_text_first_ms, text.then_some(7), "{kind}");
            assert_eq!(
                timing.upstream_reasoning_first_ms,
                reasoning.then_some(7),
                "{kind}"
            );
            assert_eq!(
                timing.upstream_reasoning_text_first_ms,
                reasoning.then_some(7),
                "{kind}"
            );
            assert_eq!(timing.upstream_tool_first_ms, tool.then_some(7), "{kind}");
            assert_eq!(timing.upstream_tool_first_complete_ms, None);
        }
    }

    #[test]
    fn recognizes_a_flushed_response_text_delta() {
        let frame = b"event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"output_index\":0,\"delta\":\"hi\"}\n\n";
        let delta = fast_response_delta(frame).unwrap();
        assert_eq!(delta.output_index, Some(0));
        assert!(delta.nonempty_text);

        let crlf = b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"\"}\r\n\r\n";
        assert!(!fast_response_delta(crlf).unwrap().nonempty_text);

        let json =
            br#"{"type":"response.function_call_arguments.delta","output_index":2,"delta":"{"}"#;
        assert_eq!(
            fast_response_delta_json(json).unwrap().output_index,
            Some(2)
        );
    }

    #[test]
    fn escaped_text_and_tool_arguments_use_the_validated_fast_path() {
        for event_type in [
            "response.output_text.delta",
            "response.function_call_arguments.delta",
        ] {
            for text in [
                "hello",
                "line\nnext\tvalue",
                "\"quoted\"",
                "C:\\synthetic\\file",
                "😀",
                "\0",
            ] {
                let payload = serde_json::to_vec(&serde_json::json!({
                    "type":event_type, "output_index":2, "sequence_number":7, "delta":text
                }))
                .unwrap();
                let delta = fast_response_delta_json(&payload).unwrap();
                assert!(delta.nonempty_text);
                assert_eq!(delta.output_index, Some(2));
                assert_eq!(delta.sequence_number, Some(7));
                let decoded: super::FastDeltaBody<'_> = serde_json::from_slice(&payload).unwrap();
                assert_eq!(
                    decoded.delta_text.as_ref().map(|delta| delta.0.as_ref()),
                    Some(text)
                );
                if text == "hello" {
                    assert!(matches!(
                        decoded.delta_text,
                        Some(super::DeltaText(std::borrow::Cow::Borrowed(_)))
                    ));
                }
            }
        }
        assert!(
            !fast_response_delta_json(br#"{"type":"response.output_text.delta","delta":null}"#)
                .unwrap()
                .nonempty_text
        );
        assert!(
            fast_response_delta_json(br#"{"type":"response.output_text.delta","delta":"\uD800"}"#)
                .is_none()
        );
        assert!(
            fast_response_delta_json(
                br#"{"type":"response.output_text.delta","delta":"\n","model":"gpt-other"}"#
            )
            .is_none()
        );
    }

    #[test]
    fn metadata_bearing_deltas_keep_the_full_observer() {
        for (field, value) in [
            ("modelVersion", serde_json::json!("synthetic-model")),
            ("prompt_cache_options", serde_json::json!({"ttl":"12h"})),
            ("prompt_cache_retention", serde_json::json!("in_memory")),
            (
                "prompt_cache_diagnostics",
                serde_json::json!({"status":"unavailable"}),
            ),
        ] {
            let mut payload = serde_json::json!({"type":"response.output_text.delta","delta":"x"});
            payload[field] = value;
            assert!(
                fast_response_delta_json(&serde_json::to_vec(&payload).unwrap()).is_none(),
                "{field}"
            );
        }
    }

    #[test]
    fn leaves_usage_terminal_and_split_data_on_the_full_parser() {
        assert!(
            fast_response_delta_json(
                br#"{"type":"response.output_text.delta","delta":"x","model":"gpt-5.6-luna"}"#
            )
            .is_none()
        );
        assert!(fast_response_delta(
            b"data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":1}}}\n\n"
        )
        .is_none());
        assert!(fast_response_delta(
            b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"x\",\"usage\":{\"input_tokens\":4}}\n\n"
        )
        .is_none());
        assert!(fast_response_delta(
            b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"x\",\"id\":\"resp_1\"}\n\n"
        )
        .is_none());
        assert!(fast_response_delta(
            b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"a\"}\ndata: {\"delta\":\"b\"}\n\n"
        )
        .is_none());
        assert!(fast_response_delta(b"data: [DONE]\n\n").is_none());
        assert!(fast_response_delta_json(br#"{"type":"response.created"}"#).is_none());
        assert!(
            fast_response_delta_json(br#"{"type":"response.compaction.delta","delta":"opaque"}"#)
                .is_none()
        );
    }
}
