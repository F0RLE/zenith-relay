use super::super::errors::{EventEvidence, UpstreamEvent};
use super::super::served_model::served_model_mismatch;
use super::super::terminal::{TerminalClassification, classify_terminal};
use super::*;
use crate::gateway::response::UpstreamBodyFailure;
use crate::protocol::error_payload::{gemini_error, interactions_stream_error, messages_error};
use crate::usage::{TransportDiagnostics, UpstreamErrorDetails};

mod output;

use output::is_opaque_compaction_event;
pub(in crate::gateway) use output::{
    FrameOutput, has_response_generation_evidence, is_empty_responses_terminal,
};

pub(in crate::gateway) fn preserved_stream_error(
    event_payload: &Value,
) -> Option<PreservedUpstreamError> {
    let event = UpstreamEvent::new(event_payload);
    let category = event.failure_category(event.json_type())?;
    event.preserve_error(
        category,
        &UpstreamErrorDetails::from_value(None, event_payload),
    )
}

fn stream_error_details(
    event: &UpstreamEvent<'_>,
    preserved_category: Option<&'static str>,
    report_details: bool,
) -> (Option<UpstreamErrorDetails>, Option<PreservedUpstreamError>) {
    let details = (report_details || preserved_category.is_some())
        .then(|| UpstreamErrorDetails::from_value(None, event.payload));
    let preserved =
        preserved_category.and_then(|category| event.preserve_error(category, details.as_ref()?));
    (details.filter(|_| report_details), preserved)
}

pub(in crate::gateway) fn rewrite_bridge_failure(
    client: WireApi,
    bytes: Vec<u8>,
    preserved: Option<&PreservedUpstreamError>,
) -> Vec<u8> {
    let Some(preserved) = preserved else {
        return bytes;
    };
    let terminal = parse_sse_event(&bytes);
    if terminal.outcome != Some(TerminalOutcome::Failure) {
        return bytes;
    }
    let Some(mut payload) = terminal.event_payload else {
        return bytes;
    };
    let event_name = match client {
        WireApi::Messages => {
            let status = if preserved.category == error_codes::UPSTREAM_OVERLOADED {
                529
            } else {
                preserved.status.as_u16()
            };
            payload = messages_error(status, &preserved.message, Some(&preserved.code));
            Some("error")
        }
        WireApi::Gemini => {
            payload = gemini_error(preserved.status.as_u16(), &preserved.message);
            None
        }
        WireApi::GeminiInteractions => {
            payload = interactions_stream_error(
                preserved.status,
                Some(&preserved.code),
                &preserved.message,
            );
            Some("error")
        }
        WireApi::Responses => {
            let Some(error) = payload.pointer_mut("/response/error") else {
                return bytes;
            };
            *error = json!({"code":preserved.code,"message":preserved.message});
            payload.get("type").and_then(Value::as_str)
        }
        WireApi::ChatCompletions => {
            let Some(error) = payload.get_mut("error").and_then(Value::as_object_mut) else {
                return bytes;
            };
            error.insert("code".into(), preserved.code.clone().into());
            error.insert("message".into(), preserved.message.clone().into());
            error.insert(
                "type".into(),
                preserved
                    .error_type
                    .as_deref()
                    .unwrap_or_else(|| api_error_type(preserved.status, &preserved.code))
                    .into(),
            );
            None
        }
    };
    let Ok(encoded_payload) = serde_json::to_vec(&payload) else {
        return bytes;
    };
    let mut frame = Vec::with_capacity(encoded_payload.len() + event_name.map_or(0, str::len) + 16);
    if let Some(event_name) = event_name {
        frame.extend_from_slice(b"event: ");
        frame.extend_from_slice(event_name.as_bytes());
        frame.push(b'\n');
    }
    frame.extend_from_slice(b"data: ");
    frame.extend_from_slice(&encoded_payload);
    frame.extend_from_slice(b"\n\n");
    frame
}

#[derive(Default)]
pub(in crate::gateway) struct TerminalEvent {
    pub(in crate::gateway) upstream_error: Option<crate::usage::UpstreamErrorDetails>,
    pub(in crate::gateway) has_data: bool,
    pub(in crate::gateway) valid: bool,
    output: FrameOutput,
    // The SSE event name can mark opaque compaction independently of JSON.
    pub(in crate::gateway) is_compaction: bool,
    pub(in crate::gateway) outcome: Option<TerminalOutcome>,
    pub(in crate::gateway) error_status: Option<StatusCode>,
    pub(in crate::gateway) error_category: Option<&'static str>,
    pub(in crate::gateway) preserved_error: Option<PreservedUpstreamError>,
    pub(in crate::gateway) cooldown_hint: RateLimitBodyHint,
    pub(in crate::gateway) applied_service_tier: Option<crate::ObservedServiceTier>,
    pub(in crate::gateway) response_id: Option<String>,
    response_envelope: ResponseEnvelope,
    // Provider failure from the JSON payload, not an SSE-only terminal.
    payload_failure: bool,
    evidence: EventEvidence,
    clock_refused: bool,
    pub(in crate::gateway) event_payload: Option<Value>,
    /// The SSE data payload for an opaque Responses compaction event.
    ///
    /// Compaction data is provider-owned and may be encrypted or otherwise
    /// intentionally undecodable. Keep an owned copy so an HTTP-to-WebSocket
    /// bridge can forward it without parsing, normalizing, or dropping it.
    pub(in crate::gateway) raw_data: Option<Vec<u8>>,
}

#[derive(Default)]
enum ResponseEnvelope {
    #[default]
    Absent,
    Nested,
    Interactions {
        terminal_snapshot: bool,
    },
}

impl TerminalEvent {
    pub(in crate::gateway) fn has_output_delta(&self) -> bool {
        self.output.delta
    }

    /// Keep ambiguous 429 diagnostics for bootstrap, but never publish
    /// a reconstructed last-wins error frame in an already open stream.
    pub(in crate::gateway) fn ambiguous_error(&self) -> bool {
        self.evidence == EventEvidence::Ambiguous
    }

    pub(in crate::gateway) fn semantic_output(&self) -> bool {
        self.output.semantic
    }

    /// Interactions has its own output schema. Other JSON observers can reuse
    /// these signals only for the ordinary event envelope.
    pub(in crate::gateway) fn json_output(&self) -> Option<FrameOutput> {
        matches!(self.response_envelope, ResponseEnvelope::Nested).then_some(self.output)
    }

    pub(in crate::gateway) fn reported_usage(&self) -> Option<&Value> {
        self.event_payload.as_ref().and_then(find_usage)
    }

    pub(in crate::gateway) fn completed_output_item(&self) -> Option<&Value> {
        self.event_payload
            .as_ref()
            .filter(|payload| {
                payload.get("type").and_then(Value::as_str) == Some("response.output_item.done")
            })?
            .get("item")
    }

    /// Move the snapshot after usage, timing and replay observers have read the frame.
    pub(in crate::gateway) fn take_response(&mut self) -> Option<Value> {
        match self.response_envelope {
            ResponseEnvelope::Nested => self
                .event_payload
                .as_mut()?
                .as_object_mut()?
                .shift_remove("response"),
            ResponseEnvelope::Interactions {
                terminal_snapshot: true,
            } => self.event_payload.take(),
            _ => None,
        }
    }

    pub(in crate::gateway) fn has_generation_evidence(&self) -> bool {
        if self.output.semantic {
            return true;
        }
        let Some(payload) = self.event_payload.as_ref() else {
            return false;
        };
        if let ResponseEnvelope::Interactions { terminal_snapshot } = self.response_envelope {
            // The native check already covered terminal steps, not generic output.
            return FrameOutput::classify(payload, None).semantic
                || output::has_reported_generation(payload, None)
                || !terminal_snapshot && output::interactions_snapshot_has_output(payload);
        }
        self.output
            .proves_generation(payload, payload.get("type").and_then(Value::as_str))
    }

    pub(in crate::gateway) fn rejects_served_model(&self, expected: Option<&str>) -> bool {
        !self.payload_failure
            && expected.is_some_and(|expected| {
                self.event_payload
                    .as_ref()
                    .is_some_and(|payload| served_model_mismatch(payload, expected))
            })
    }

    pub(in crate::gateway) fn ends_buffered_account_stream(&self, expected: Option<&str>) -> bool {
        self.outcome.is_some()
            || (self.has_data && !self.valid)
            || self.rejects_served_model(expected)
    }

    pub(in crate::gateway) fn ends_usage_stream(&self) -> bool {
        // A Gemini candidate can finish before a separate usage chunk.
        self.outcome.is_some()
            && !self
                .event_payload
                .as_ref()
                .is_some_and(crate::protocol::gemini_incomplete)
    }

    pub(in crate::gateway) fn into_body_failure(self, generated: bool) -> UpstreamBodyFailure {
        debug_assert_eq!(self.outcome, Some(TerminalOutcome::Failure));
        let category = self
            .error_category
            .unwrap_or(error_codes::UPSTREAM_TERMINAL);
        let failure = AttemptFailure::classified_with_hint(
            self.error_status
                .unwrap_or_else(|| upstream_failure_status(category)),
            category,
            self.cooldown_hint,
        );
        let body = if self.evidence != EventEvidence::Normal {
            UpstreamBodyFailure::unconfirmed(failure)
        } else {
            failure.into()
        };
        UpstreamBodyFailure {
            upstream_error: self.upstream_error,
            preserved: self.preserved_error,
            clock_refused: self.clock_refused && !generated,
            ..body
        }
        .with_generation_evidence(generated)
        .with_tool_rejection(self.event_payload.as_ref())
    }

    pub(super) fn observe_sse_timing(&self, transport: &mut TransportDiagnostics, elapsed_ms: u64) {
        let Some(payload) = &self.event_payload else {
            return;
        };
        let timing = transport.stream_response.get_or_insert_default();
        timing.observe_event(
            self.valid,
            self.output.delta && !self.is_compaction,
            elapsed_ms,
        );
        timing.observe_reasoning(payload, elapsed_ms);
        timing.observe_output(payload, elapsed_ms);
    }
}

pub(in crate::gateway) fn parse_sse_event(event: &[u8]) -> TerminalEvent {
    let sse_payload = crate::protocol::sse_data(event);
    let event_name = crate::protocol::sse_lines(event)
        .filter_map(|line| line.strip_prefix(b"event:"))
        .last()
        .and_then(|event_name_bytes| std::str::from_utf8(event_name_bytes.trim_ascii()).ok());
    if sse_payload.is_empty() {
        return TerminalEvent::default();
    }
    if sse_payload.as_ref() == b"[DONE]" {
        return TerminalEvent {
            has_data: true,
            valid: true,
            outcome: Some(TerminalOutcome::Success),
            ..TerminalEvent::default()
        };
    }
    let event_json = match serde_json::from_slice::<Value>(&sse_payload) {
        Ok(parsed_event) => parsed_event,
        Err(error) => {
            // Responses context compaction is an opaque provider-owned stream. A
            // few upstream implementations send its delta as a raw/encrypted
            // payload even though ordinary Responses events are JSON. It must be
            // passed through unchanged; rejecting it here turns a valid ongoing
            // compaction into the misleading 502 `stream_invalid` error.
            if event_name.is_some_and(is_opaque_compaction_event) {
                return TerminalEvent {
                    has_data: true,
                    valid: true,
                    is_compaction: true,
                    raw_data: Some(sse_payload.into_owned()),
                    ..TerminalEvent::default()
                };
            }
            return TerminalEvent {
                has_data: true,
                upstream_error: Some(super::diagnostics::invalid_event(
                    event,
                    &sse_payload,
                    &error,
                )),
                ..TerminalEvent::default()
            };
        }
    };
    let upstream = UpstreamEvent::new(&event_json);
    if (upstream.has_embedded_error()
        || matches!(upstream.json_type(), Some("error" | "response.failed"))
        || matches!(event_name, Some("error" | "response.failed")))
        && crate::strict_json::validate_slice(&sse_payload).is_err()
    {
        // serde_json keeps the last duplicated code. It cannot authorize a
        // replay or replace an earlier, uncertain outcome with an admission.
        let scoped = crate::gateway::errors::limit_category(&event_json)
            .and_then(error_codes::ProviderLimit::for_category)
            .is_some()
            || event_json["error"]["status"] == "RESOURCE_EXHAUSTED";
        let category = upstream.ambiguous_failure_category();
        return TerminalEvent {
            has_data: true,
            valid: !scoped,
            output: FrameOutput::classify(&event_json, upstream.json_type()),
            outcome: Some(TerminalOutcome::Failure),
            error_category: Some(category),
            error_status: Some(upstream_failure_status(category)),
            payload_failure: true,
            evidence: EventEvidence::Ambiguous,
            event_payload: Some(event_json),
            ..TerminalEvent::default()
        };
    }
    if event_json.get("type").is_none()
        && let Some(kind) = event_json
            .get("event_type")
            .and_then(Value::as_str)
            .filter(|kind| {
                kind.starts_with("interaction.")
                    || kind.starts_with("content.")
                    || kind.starts_with("step.")
                    || *kind == "error"
            })
    {
        let completion = crate::protocol::interactions::terminal_event(&event_json);
        let failure_category = upstream.failure_category(Some(kind));
        let error_status =
            failure_category.map(|category| upstream.canonical_failure_status(category));
        let cooldown_hint = rate_limit_body_hint_value(&event_json, SystemTime::now());
        let (upstream_error, preserved_error) = stream_error_details(
            &upstream,
            failure_category,
            completion == Some(crate::protocol::completion::ResponseCompletion::Invalid),
        );
        let has_output_delta = output::interactions_output_delta(&event_json, kind);
        let semantic_output = has_output_delta
            || (completion.is_some() && output::interactions_snapshot_has_output(&event_json));
        let outcome = completion.map(|completion| match completion {
            crate::protocol::completion::ResponseCompletion::Completed => TerminalOutcome::Success,
            crate::protocol::completion::ResponseCompletion::Incomplete => {
                TerminalOutcome::Incomplete
            }
            crate::protocol::completion::ResponseCompletion::Invalid => TerminalOutcome::Failure,
        });
        return TerminalEvent {
            has_data: true,
            valid: true,
            output: FrameOutput {
                delta: has_output_delta,
                semantic: semantic_output,
                compaction: false,
            },
            response_id: response_id(&event_json).map(str::to_owned),
            response_envelope: ResponseEnvelope::Interactions {
                terminal_snapshot: completion.is_some(),
            },
            payload_failure: upstream.has_embedded_error(),
            evidence: upstream.evidence(failure_category),
            event_payload: Some(event_json),
            outcome,
            upstream_error,
            preserved_error,
            error_status,
            cooldown_hint,
            error_category: failure_category.or_else(|| {
                completion
                    .filter(|state| {
                        *state != crate::protocol::completion::ResponseCompletion::Completed
                    })
                    .map(|state| {
                        if state == crate::protocol::completion::ResponseCompletion::Incomplete {
                            error_codes::RESPONSE_INCOMPLETE
                        } else {
                            error_codes::STREAM_INVALID
                        }
                    })
            }),
            ..TerminalEvent::default()
        };
    }
    let payload_type = event_json.get("type").and_then(Value::as_str);
    let event_type = payload_type.or_else(|| {
        event_name.filter(|event_name_value| {
            matches!(
                *event_name_value,
                "error"
                    | "response.failed"
                    | "response.incomplete"
                    | "response.cancelled"
                    | "response.canceled"
                    | "response.completed"
                    | "response.done"
                    | "message_stop"
            )
        })
    });
    let provider_failure = upstream.failure_category(event_type);
    let payload_failure =
        upstream.has_embedded_error() || payload_type.is_some() && provider_failure.is_some();
    let TerminalClassification {
        mut outcome,
        mut error_category,
    } = classify_terminal(event_type, &event_json, provider_failure);
    if outcome.is_none() {
        match event_type {
            Some("message_stop") => outcome = Some(TerminalOutcome::Success),
            None if crate::protocol::gemini_incomplete(&event_json) => {
                outcome = Some(TerminalOutcome::Incomplete);
                error_category = Some(error_codes::RESPONSE_INCOMPLETE);
            }
            _ => {}
        }
    }
    let error_status = error_category.map(|category| upstream.canonical_failure_status(category));
    let cooldown_hint = rate_limit_body_hint_value(&event_json, SystemTime::now());
    let clock_refused = error_status == Some(axum::http::StatusCode::BAD_REQUEST)
        && crate::gateway::errors::ResponsesToolRejection::rejects_clock(&event_json);
    let (upstream_error, preserved_error) = stream_error_details(
        &upstream,
        upstream.preservation_category(event_type, provider_failure),
        error_category.is_some(),
    );
    let output = FrameOutput::classify(&event_json, payload_type);
    let is_compaction = event_name.is_some_and(is_opaque_compaction_event) || output.compaction;
    let applied_service_tier = response_service_tier(&event_json);
    let response_id = response_id(&event_json).map(str::to_string);
    TerminalEvent {
        upstream_error,
        has_data: true,
        valid: true,
        output,
        is_compaction,
        outcome,
        error_status,
        error_category,
        preserved_error,
        cooldown_hint,
        applied_service_tier,
        response_id,
        response_envelope: ResponseEnvelope::Nested,
        payload_failure,
        evidence: upstream.evidence(error_category),
        clock_refused,
        event_payload: Some(event_json),
        // Preserve the exact provider payload for all compaction forms. The
        // output-item envelope is still useful to SSE clients, but an HTTP to
        // WebSocket bridge must not reserialize the opaque encrypted item.
        raw_data: is_compaction.then(|| sse_payload.into_owned()),
    }
}

#[cfg(test)]
mod tests;
