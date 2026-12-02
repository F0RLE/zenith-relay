use super::super::terminal::{TerminalClassification, classify_terminal};
use super::*;
use crate::gateway::response::UpstreamBodyFailure;
use crate::protocol::error_payload::{gemini_error, interactions_stream_error, messages_error};
use crate::usage::TransportDiagnostics;

mod output;

use output::is_opaque_compaction_event;
pub(in crate::gateway) use output::{
    has_generation_evidence, has_output_delta, has_semantic_output, is_compaction_payload,
    is_empty_responses_terminal, is_known_non_output_event,
};

pub(in crate::gateway) fn preserved_stream_error(
    event_payload: &Value,
) -> Option<PreservedUpstreamError> {
    let event_type = event_payload
        .get("type")
        .or_else(|| event_payload.get("event_type"))
        .and_then(Value::as_str);
    let category = upstream_event_failure_category(event_type, event_payload)?;
    let status = upstream_status_from_value(event_payload)
        .filter(|status| !status.is_success())
        .unwrap_or_else(|| upstream_failure_status(category));
    let failure = AttemptFailure::classified_with_hint(
        canonical_upstream_status(status, category),
        category,
        rate_limit_body_hint_value(event_payload, SystemTime::now()),
    );
    preserved_upstream_error_value(&failure, event_payload)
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
    pub(in crate::gateway) has_output_delta: bool,
    /// True only when this frame carries generated response content.  Context
    /// compaction is intentionally excluded: it is opaque continuation state,
    /// not a user-visible model output.
    pub(in crate::gateway) semantic_output: bool,
    pub(in crate::gateway) is_compaction: bool,
    pub(in crate::gateway) outcome: Option<TerminalOutcome>,
    pub(in crate::gateway) error_status: Option<StatusCode>,
    pub(in crate::gateway) error_category: Option<&'static str>,
    pub(in crate::gateway) preserved_error: Option<PreservedUpstreamError>,
    pub(in crate::gateway) cooldown_hint: RateLimitBodyHint,
    pub(in crate::gateway) applied_service_tier: Option<crate::ObservedServiceTier>,
    pub(in crate::gateway) response_id: Option<String>,
    response_snapshot: ResponseSnapshot,
    pub(in crate::gateway) event_payload: Option<Value>,
    /// The SSE data payload for an opaque Responses compaction event.
    ///
    /// Compaction data is provider-owned and may be encrypted or otherwise
    /// intentionally undecodable. Keep an owned copy so an HTTP-to-WebSocket
    /// bridge can forward it without parsing, normalizing, or dropping it.
    pub(in crate::gateway) raw_data: Option<Vec<u8>>,
}

#[derive(Default)]
enum ResponseSnapshot {
    #[default]
    Absent,
    Nested,
    WholeEvent,
}

impl TerminalEvent {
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
        match std::mem::take(&mut self.response_snapshot) {
            ResponseSnapshot::Absent => None,
            ResponseSnapshot::Nested => self
                .event_payload
                .as_mut()?
                .as_object_mut()?
                .shift_remove("response"),
            ResponseSnapshot::WholeEvent => self.event_payload.take(),
        }
    }

    pub(in crate::gateway) fn has_generation_evidence(&self) -> bool {
        self.semantic_output
            || self.event_payload.as_ref().is_some_and(|payload| {
                has_generation_evidence(payload, payload.get("type").and_then(Value::as_str))
            })
    }

    pub(in crate::gateway) fn rejects_served_model(&self, expected: Option<&str>) -> bool {
        expected.is_some_and(|expected| {
            self.event_payload
                .as_ref()
                .is_some_and(|payload| served_model_is_rejected(payload, expected))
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
        UpstreamBodyFailure {
            upstream_error: self.upstream_error,
            preserved: self.preserved_error,
            ..failure.into()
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
            self.has_output_delta && !self.is_compaction,
            elapsed_ms,
        );
        timing.observe_reasoning(payload, elapsed_ms);
        timing.observe_output(payload, elapsed_ms);
    }
}

/// Native APIs name the served model on the resource, not in generated content.
/// Only those fields count: a `degradeN` token anywhere else can be user text.
pub(in crate::gateway) fn served_model_is_degraded(event_payload: &Value) -> bool {
    crate::protocol::response_models::declared(event_payload).any(crate::is_degraded_route_model)
}

/// Compare upstream identity, never the public alias or text inside the output.
/// Provider qualification and dated snapshots do not change model identity.
pub(in crate::gateway) fn served_model_is_rejected(event_payload: &Value, expected: &str) -> bool {
    // A provider rejection owns its meaning. In particular, a policy 403
    // must not become a model mismatch that permits account rotation.
    if upstream_event_failure_category(
        event_payload.get("type").and_then(Value::as_str),
        event_payload,
    )
    .is_some()
    {
        return false;
    }
    if served_model_is_degraded(event_payload) {
        return true;
    }
    let expected = model_identity(expected);
    !expected.is_empty()
        && crate::protocol::response_models::declared(event_payload)
            .map(model_identity)
            .any(|served| !served.is_empty() && served != expected)
}

fn model_identity(model_id: &str) -> String {
    let model_leaf = model_id
        .trim()
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .trim();
    let suffix_start = [11, 9].into_iter().find_map(|length| {
        let start = model_leaf.len().checked_sub(length)?;
        let suffix = model_leaf.get(start..)?;
        let digits = suffix.strip_prefix('-')?.replace('-', "");
        let valid_shape =
            length == 9 || (suffix.as_bytes()[5] == b'-' && suffix.as_bytes()[8] == b'-');
        (valid_shape && digits.len() == 8 && digits.bytes().all(|byte| byte.is_ascii_digit()))
            .then_some(start)
    });
    model_leaf[..suffix_start.unwrap_or(model_leaf.len())].to_ascii_lowercase()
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
        let failure_category = upstream_event_failure_category(Some(kind), &event_json);
        let error_status = failure_category.map(|category| {
            let status = upstream_status_from_value(&event_json)
                .filter(|status| !status.is_success())
                .unwrap_or_else(|| upstream_failure_status(category));
            canonical_upstream_status(status, category)
        });
        let cooldown_hint = rate_limit_body_hint_value(&event_json, SystemTime::now());
        let preserved_error = preserved_stream_error(&event_json);
        let upstream_error = (completion
            == Some(crate::protocol::completion::ResponseCompletion::Invalid))
        .then(|| crate::usage::UpstreamErrorDetails::from_value(None, &event_json));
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
            has_output_delta,
            semantic_output,
            response_id: response_id(&event_json).map(str::to_owned),
            response_snapshot: if completion.is_some() {
                ResponseSnapshot::WholeEvent
            } else {
                ResponseSnapshot::Absent
            },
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
    let event_type = event_json.get("type").and_then(Value::as_str).or_else(|| {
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
    let is_compaction = event_name.is_some_and(is_opaque_compaction_event)
        || is_compaction_payload(&event_json, event_type);
    let TerminalClassification {
        mut outcome,
        mut error_category,
    } = classify_terminal(event_type, &event_json);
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
    let error_status = error_category.map(|category| {
        let status = upstream_status_from_value(&event_json)
            .filter(|status| !status.is_success())
            .unwrap_or_else(|| upstream_failure_status(category));
        canonical_upstream_status(status, category)
    });
    let mut cooldown_hint = rate_limit_body_hint_value(&event_json, SystemTime::now());
    if (cooldown_hint.siwc_usage_limit || cooldown_hint.explicit_transient_rejection)
        && std::str::from_utf8(&sse_payload)
            .ok()
            .and_then(|body| crate::strict_json::validate(body).ok())
            .is_none()
    {
        // Value already collapsed duplicate keys. Keep the failure diagnostics,
        // but only an unambiguous original envelope may authorize SIWC replay.
        cooldown_hint.siwc_usage_limit = false;
        cooldown_hint.explicit_transient_rejection = false;
    }
    let preserved_error = preserved_stream_error(&event_json);
    let has_output_delta = has_output_delta(&event_json, event_type);
    let semantic_output = has_semantic_output(&event_json, event_type);
    let applied_service_tier = response_service_tier(&event_json);
    let response_id = response_id(&event_json).map(str::to_string);
    TerminalEvent {
        upstream_error: error_category
            .map(|_| crate::usage::UpstreamErrorDetails::from_value(None, &event_json)),
        has_data: true,
        valid: true,
        has_output_delta,
        semantic_output,
        is_compaction,
        outcome,
        error_status,
        error_category,
        preserved_error,
        cooldown_hint,
        applied_service_tier,
        response_id,
        response_snapshot: ResponseSnapshot::Nested,
        event_payload: Some(event_json),
        // Preserve the exact provider payload for all compaction forms. The
        // output-item envelope is still useful to SSE clients, but an HTTP to
        // WebSocket bridge must not reserialize the opaque encrypted item.
        raw_data: is_compaction.then(|| sse_payload.into_owned()),
    }
}

#[cfg(test)]
mod tests;
