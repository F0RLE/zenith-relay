use crate::{
    UsageEvent, error_codes, protocol::completion::ResponseCompletion, runtime::CandidateLease,
};
use serde_json::Value;

pub(super) fn settle_successful_attempt(lease: &CandidateLease, event: &mut UsageEvent) {
    let recovered = lease.settle_rotation_success_with_usage(
        super::now_ms(),
        event.ttft_ms,
        event.input_tokens.zip(event.cached_input_tokens),
    );
    event.consecutive_failures = recovered.then_some(0);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum TerminalOutcome {
    Success,
    Incomplete,
    Failure,
}

pub(super) struct TerminalClassification {
    pub(super) outcome: Option<TerminalOutcome>,
    pub(super) error_category: Option<&'static str>,
}

/// Resolve Responses lifecycle events after classifying the provider error.
pub(super) fn classify_terminal(
    event_type: Option<&str>,
    payload: &Value,
    provider_failure: Option<&'static str>,
) -> TerminalClassification {
    let completion = ResponseCompletion::from_responses_event(payload);
    let error_category = provider_failure.or(match completion {
        Some(ResponseCompletion::Invalid) => Some(error_codes::STREAM_INVALID),
        Some(ResponseCompletion::Incomplete) => Some(error_codes::RESPONSE_INCOMPLETE),
        _ => None,
    });
    let completed_event = matches!(event_type, Some("response.completed" | "response.done"));
    let outcome = match error_category {
        Some(error_codes::RESPONSE_INCOMPLETE)
            if event_type == Some("response.incomplete")
                || completion == Some(ResponseCompletion::Incomplete)
                || completed_event
                    && payload.pointer("/response/status").and_then(Value::as_str)
                        == Some("incomplete") =>
        {
            Some(TerminalOutcome::Incomplete)
        }
        Some(_) => Some(TerminalOutcome::Failure),
        None if completed_event => Some(TerminalOutcome::Success),
        None => None,
    };
    TerminalClassification {
        outcome,
        error_category,
    }
}
