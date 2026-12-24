use super::super::errors::{
    AttemptFailure, PreservedUpstreamError, ResponsesToolRejection, upstream_failure_status,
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
    pub(in crate::gateway) tool_rejection: ResponsesToolRejection,
    pub(in crate::gateway) clock_refused: bool,
    pub(in crate::gateway) partial_body: Vec<u8>,
    // Usage recovery still owns (and may parse) the partial body.
    pub(in crate::gateway) _buffer: Option<super::super::buffers::Charge>,
}

impl UpstreamBodyFailure {
    pub(in crate::gateway) fn attempt_for_transport(
        &self,
        transport: AccountTransport,
    ) -> AttemptFailure {
        let mut failure = self.failure;
        // An embedded budget error is not a pre-execution HTTP rejection.
        let unproven_limit = error_codes::ProviderLimit::for_category(failure.category).is_some()
            || transport == AccountTransport::ExcelBasisPoints
                && failure.category == error_codes::UPSTREAM_RATE_LIMITED
                && !failure.cooldown_hint.explicit_transient_rejection;
        if unproven_limit && failure.execution.certainty == ExecutionCertainty::NotSent {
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
            self.tool_rejection = ResponsesToolRejection::from_event(payload);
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
            tool_rejection: ResponsesToolRejection::default(),
            clock_refused: false,
            partial_body: Vec::new(),
            _buffer: None,
        }
    }
}
