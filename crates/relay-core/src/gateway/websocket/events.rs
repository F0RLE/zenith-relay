use super::super::errors::{
    AttemptFailure, EventEvidence, RateLimitBodyHint, UpstreamEvent, classify_upstream_error,
    is_deactivated_workspace_value, rate_limit_body_hint_value, resolved_event_failure_status,
};
use super::super::terminal::{TerminalClassification, TerminalOutcome, classify_terminal};
use super::FrameOutput;
use crate::error_codes;
use crate::scheduler::rotation::ExecutionObservation;
use axum::http::header::{HeaderName, HeaderValue, RETRY_AFTER};
use axum::http::{HeaderMap, StatusCode};
use serde_json::Value;

#[derive(Default)]
pub(super) struct EventTerminal {
    pub(super) upstream_error: Option<crate::usage::UpstreamErrorDetails>,
    pub(super) outcome: Option<TerminalOutcome>,
    // The current terminal is inspected for retry before its usage is ingested.
    pub(super) generation_evidence: bool,
    pub(super) evidence: EventEvidence,
    /// Moved from the forwarded completion for native replay.
    pub(super) response: Option<Value>,
    pub(super) status: Option<StatusCode>,
    pub(super) error_category: Option<&'static str>,
    pub(super) payload_failure: bool,
    pub(super) headers: HeaderMap,
    pub(super) body_hint: RateLimitBodyHint,
    pub(super) deactivated_workspace: bool,
}

impl EventTerminal {
    pub(super) fn attempt_failure(&self, client_visible_output: bool) -> AttemptFailure {
        let (status, category) = resolved_terminal_failure(self);
        let mut failure = AttemptFailure::classified_with_hint(status, category, self.body_hint);
        if client_visible_output {
            failure.execution = ExecutionObservation::committed();
        } else if self.generation_evidence {
            failure.execution = ExecutionObservation::accepted();
        } else if self.evidence != EventEvidence::Normal
            || error_codes::ProviderLimit::for_category(failure.category).is_some()
        {
            failure.execution = ExecutionObservation::unknown();
        }
        failure
    }
}

pub(super) fn inspect_event(event_payload: &Value) -> (FrameOutput, EventTerminal) {
    let event_type = event_payload.get("type").and_then(Value::as_str);
    let output = FrameOutput::classify(event_payload, event_type);
    (output, event_terminal(event_payload, event_type, output))
}

fn event_terminal(
    event_payload: &Value,
    event_type: Option<&str>,
    output: FrameOutput,
) -> EventTerminal {
    let upstream = UpstreamEvent::new(event_payload);
    if event_type == Some("responsesapi.websocket_timing") {
        return EventTerminal {
            payload_failure: upstream.has_embedded_error(),
            ..EventTerminal::default()
        };
    }
    let provider_failure = upstream.failure_category(event_type);
    let TerminalClassification {
        outcome,
        error_category,
    } = classify_terminal(event_type, event_payload, provider_failure);
    let generation_evidence = output.proves_generation(event_payload, event_type);
    if outcome.is_none() {
        return EventTerminal {
            generation_evidence,
            ..EventTerminal::default()
        };
    }
    let status = upstream.embedded_status();
    let now = std::time::SystemTime::now();
    let headers = websocket_retry_headers(event_payload);
    let body_hint =
        rate_limit_body_hint_value(event_payload, now).with_retry_headers_at(&headers, now);
    EventTerminal {
        upstream_error: (outcome == Some(TerminalOutcome::Failure))
            .then(|| crate::usage::UpstreamErrorDetails::from_value(None, event_payload)),
        outcome,
        generation_evidence,
        evidence: upstream.evidence(error_category),
        response: None,
        status,
        error_category,
        payload_failure: provider_failure.is_some(),
        headers,
        body_hint,
        deactivated_workspace: is_deactivated_workspace_value(event_payload),
    }
}

pub(super) fn incomplete_status(category: &str) -> Option<StatusCode> {
    match category {
        error_codes::WEBSOCKET_CONNECTION_LIMIT
        | error_codes::UPSTREAM_WEBSOCKET_CONNECTION_LIMIT => Some(StatusCode::BAD_REQUEST),
        error_codes::WEBSOCKET_IDLE_TIMEOUT => Some(StatusCode::GATEWAY_TIMEOUT),
        error_codes::STREAM_SEMANTIC_TIMEOUT => Some(StatusCode::GATEWAY_TIMEOUT),
        error_codes::STREAM_EVENT_TOO_LARGE
        | error_codes::UPSTREAM_TRANSPORT
        | error_codes::UPSTREAM_WEBSOCKET
        | error_codes::UPSTREAM_WEBSOCKET_CLOSED => Some(StatusCode::BAD_GATEWAY),
        _ => None,
    }
}

pub(super) fn incomplete_requires_cooldown(category: &str) -> bool {
    matches!(
        category,
        error_codes::STREAM_EVENT_TOO_LARGE
            | error_codes::UPSTREAM_TRANSPORT
            | error_codes::UPSTREAM_WEBSOCKET
            | error_codes::UPSTREAM_WEBSOCKET_CLOSED
            | error_codes::WEBSOCKET_IDLE_TIMEOUT
            | error_codes::STREAM_SEMANTIC_TIMEOUT
    )
}

fn terminal_failure_status(status: Option<StatusCode>) -> StatusCode {
    status
        .filter(|status| !status.is_success())
        .unwrap_or(StatusCode::BAD_GATEWAY)
}

/// Category and non-success status for one terminal event. Callers that need
/// the gateway's canonical status apply that separately.
pub(super) fn resolved_terminal_failure(terminal: &EventTerminal) -> (StatusCode, &'static str) {
    let category = terminal.error_category.unwrap_or_else(|| {
        classify_upstream_error(terminal_failure_status(terminal.status), None).category
    });
    let status = resolved_event_failure_status(terminal.status, category);
    (status, category)
}

pub(super) fn websocket_retry_headers(event_payload: &Value) -> HeaderMap {
    let outer_headers = [
        event_payload.get("headers"),
        event_payload.pointer("/body/headers"),
        event_payload.pointer("/response/headers"),
    ];
    let mut headers = HeaderMap::new();
    // Choose the outer hint before validation; a nested value must not override it.
    let retry_after = outer_headers
        .into_iter()
        .flatten()
        .chain(
            [
                "/error/headers",
                "/body/error/headers",
                "/response/error/headers",
            ]
            .into_iter()
            .filter_map(|path| event_payload.pointer(path)),
        )
        .find_map(retry_after_field)
        .and_then(websocket_header_value);
    if let Some(retry_after) = retry_after {
        headers.insert(RETRY_AFTER, retry_after);
    }
    for header_name in [
        "x-codex-primary-used-percent",
        "x-codex-primary-reset-after-seconds",
        "x-codex-primary-window-minutes",
        "x-codex-secondary-used-percent",
        "x-codex-secondary-reset-after-seconds",
        "x-codex-secondary-window-minutes",
    ] {
        let alternate_name = header_name.replace('-', "_");
        if let Some(header_value) = outer_headers
            .into_iter()
            .flatten()
            .find_map(|headers| {
                headers
                    .get(header_name)
                    .or_else(|| headers.get(&alternate_name))
            })
            .and_then(websocket_header_value)
        {
            headers.insert(HeaderName::from_static(header_name), header_value);
        }
    }
    headers
}

fn retry_after_field(headers: &Value) -> Option<&Value> {
    let headers = headers.as_object()?;
    let name = RETRY_AFTER.as_str();
    let alternate_name = "retry_after";
    headers
        .get(name)
        .or_else(|| headers.get(alternate_name))
        .or_else(|| {
            headers.iter().find_map(|(key, value)| {
                (key.eq_ignore_ascii_case(name) || key.eq_ignore_ascii_case(alternate_name))
                    .then_some(value)
            })
        })
}

fn websocket_header_value(value: &Value) -> Option<HeaderValue> {
    let number;
    let text = match value {
        Value::String(text) => text.as_str(),
        Value::Number(value) => {
            number = value.to_string();
            number.as_str()
        }
        _ => return None,
    };
    if text.len() > 128 {
        return None;
    }
    HeaderValue::from_str(text).ok()
}
