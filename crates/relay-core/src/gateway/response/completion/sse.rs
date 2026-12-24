use super::{invalid_buffered_response, snapshot_failure, validate_responses_terminal};
use crate::error_codes;
use crate::gateway::errors::AttemptFailure;
use crate::gateway::response::UpstreamBodyFailure;
use crate::gateway::streaming::TerminalEvent;
use crate::gateway::terminal::TerminalOutcome;
use crate::protocol::response_snapshots::{ordered_completed_output, reconcile_completed_output};
use serde_json::Value;

/// Reduces already decoded Responses events to the authoritative terminal snapshot.
#[derive(Default)]
pub(in crate::gateway) struct AccountSseCompletion {
    output_items: Vec<(Option<u64>, Value)>,
    malformed_output_index: bool,
    saw_generation: bool,
    saw_data: bool,
    terminal: Option<Result<Value, Box<UpstreamBodyFailure>>>,
}

impl AccountSseCompletion {
    pub(super) fn saw_data(&self) -> bool {
        self.saw_data
    }

    pub(super) fn has_result(&self) -> bool {
        self.terminal.is_some()
    }

    /// Returns the live read boundary, even for a marker with no response body.
    pub(in crate::gateway) fn observe(
        &mut self,
        event: &mut TerminalEvent,
        expected_model: Option<&str>,
    ) -> bool {
        let generated = self.saw_generation || event.has_generation_evidence();
        let failure = if event.rejects_served_model(expected_model) {
            Box::new(UpstreamBodyFailure::degraded_route(generated))
        } else if event.has_data && !event.valid {
            let mut failure = invalid_buffered_response("stream.event.json");
            if let Some(mut details) = event.upstream_error.take() {
                details.parameter = Some("stream.event.json".to_owned());
                failure.upstream_error = Some(details);
            }
            failure
        } else if event.outcome == Some(TerminalOutcome::Failure) {
            Box::new(std::mem::take(event).into_body_failure(generated))
        } else {
            return self.observe_validated(event, generated);
        };
        self.saw_data = true;
        self.terminal = Some(Err(failure));
        true
    }

    /// Bootstrap already checked model identity, failures and execution evidence.
    pub(in crate::gateway) fn observe_validated(
        &mut self,
        event: &mut TerminalEvent,
        saw_generation: bool,
    ) -> bool {
        self.saw_generation = saw_generation;
        self.saw_data |= event.has_data;
        if let Some(output_item) = event.completed_output_item() {
            let raw_index = event
                .event_payload
                .as_ref()
                .and_then(|payload| payload.get("output_index"));
            let index = raw_index.and_then(Value::as_u64);
            self.malformed_output_index |= raw_index.is_some() && index.is_none();
            // Discovery can still forward the original item after recording it here.
            self.output_items.push((index, output_item.clone()));
        }
        let terminal = event.outcome.is_some();
        if terminal && let Some(response) = event.take_response() {
            self.terminal = Some(Ok(response));
        }
        terminal
    }

    pub(in crate::gateway) fn finish(self) -> Result<Value, Box<UpstreamBodyFailure>> {
        let mut response = self.terminal.unwrap_or_else(|| Err(missing_terminal()))?;
        if let Some(output) = response.get_mut("output").and_then(Value::as_array_mut) {
            if output.is_empty() {
                if self.malformed_output_index {
                    return Err(invalid_buffered_response("response.output_item.index"));
                }
                *output = ordered_completed_output(self.output_items).map_err(snapshot_failure)?;
            } else {
                reconcile_completed_output(&self.output_items, output).map_err(snapshot_failure)?;
            }
        }
        validate_responses_terminal(&response)?;
        Ok(response)
    }
}

fn missing_terminal() -> Box<UpstreamBodyFailure> {
    Box::new(AttemptFailure::stream(error_codes::STREAM_INCOMPLETE).into())
}
