use super::super::errors::{
    AttemptFailure, PreservedUpstreamError,
    responses_function_call_output_has_invalid_call_id_value,
    responses_tool_call_links_rejected_value, upstream_failure_status,
};
use crate::error_codes;
use crate::runtime::AccountTransport;
use crate::scheduler::rotation::{ExecutionCertainty, ExecutionObservation};
use crate::usage::UpstreamErrorDetails;
use serde_json::Value;

/// A failed upstream body read or validation, before delivery to the client.
pub(in crate::gateway) struct UpstreamBodyFailure {
    pub(in crate::gateway) failure: AttemptFailure,
    /// Local fixed-label validation evidence, never a provider-supplied field name.
    pub(in crate::gateway) validation_parameter: Option<&'static str>,
    pub(in crate::gateway) upstream_error: Option<UpstreamErrorDetails>,
    pub(in crate::gateway) preserved: Option<PreservedUpstreamError>,
    pub(in crate::gateway) invalid_function_call_output_call_id: bool,
    pub(in crate::gateway) responses_tool_call_links_rejected: bool,
    pub(in crate::gateway) partial_body: Vec<u8>,
}

impl UpstreamBodyFailure {
    pub(in crate::gateway) fn attempt_for_transport(
        &self,
        transport: AccountTransport,
    ) -> AttemptFailure {
        let mut failure = self.failure;
        // A status or message inside a successful BPS HTTP response is not
        // admission evidence. Keep the 429, but don't replay an unproven turn.
        if transport == AccountTransport::ExcelBasisPoints
            && failure.category == error_codes::UPSTREAM_RATE_LIMITED
            && failure.execution.certainty == ExecutionCertainty::NotSent
            && !failure.cooldown_hint.explicit_transient_rejection
        {
            failure.execution = ExecutionObservation::unknown();
        }
        failure
    }

    pub(in crate::gateway) fn unconfirmed(mut failure: AttemptFailure) -> Self {
        failure.execution = ExecutionObservation::unknown();
        failure.into()
    }

    pub(in crate::gateway) fn with_generation_evidence(mut self, observed: bool) -> Self {
        if observed {
            self.failure.execution = ExecutionObservation::accepted();
        }
        self
    }

    pub(in crate::gateway) fn degraded_route(generated: bool) -> Self {
        let category = error_codes::UPSTREAM_ROUTE_DEGRADED;
        Self::from(AttemptFailure::classified_with_hint(
            upstream_failure_status(category),
            category,
            Default::default(),
        ))
        .with_generation_evidence(generated)
    }

    pub(in crate::gateway) fn with_tool_rejection(mut self, payload: Option<&Value>) -> Self {
        if let Some(payload) = payload {
            self.invalid_function_call_output_call_id =
                responses_function_call_output_has_invalid_call_id_value(payload);
            self.responses_tool_call_links_rejected =
                responses_tool_call_links_rejected_value(payload);
        }
        self
    }
}

impl From<AttemptFailure> for UpstreamBodyFailure {
    fn from(failure: AttemptFailure) -> Self {
        Self {
            failure,
            validation_parameter: None,
            upstream_error: None,
            preserved: None,
            invalid_function_call_output_call_id: false,
            responses_tool_call_links_rejected: false,
            partial_body: Vec::new(),
        }
    }
}
