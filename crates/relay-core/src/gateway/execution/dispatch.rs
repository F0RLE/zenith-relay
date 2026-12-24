use super::super::errors::{AttemptFailure, apply_failure_state, settle_route_failure};
use super::super::request::codex_client_version;
use super::super::response::{UsageAttempt, emit_usage, usage_event};
use super::attempt_error_response;
use super::basis_points::discovery::{DiscoveryExecution, DiscoverySession};
use super::state::RetryState;
use crate::runtime::siwc_socket::NativeCatalog;
use crate::runtime::{
    AccountTransport, AuthenticatedKey, AuthorizationDispatch, AuthorizationIdentityPolicy,
    AuthorizationIncarnation, AuthorizedRequestError, AuthorizedResponse, CandidateLease,
    CodexTurnStateScope, DispatchUsage, ExecutorRoute, GatewayRuntime,
};
use crate::scheduler::rotation::{ExecutionCertainty, SharedRequestBudget};
use crate::usage::{ReasoningEffortDiagnostics, RequestPreparationDiagnostics, ToolUseDiagnostics};
use crate::{AttemptOutcome, ErrorOrigin, UsageEvent};
use axum::body::Body;
use axum::http::{HeaderMap, Response, StatusCode};
use serde_json::Value;
use std::time::Instant;

pub(super) struct TextPreparation<'a> {
    pub(super) diagnostics: &'a mut RequestPreparationDiagnostics,
    catalog_started: Option<Instant>,
}

impl<'a> TextPreparation<'a> {
    pub(super) fn new(
        started: Option<Instant>,
        diagnostics: &'a mut RequestPreparationDiagnostics,
    ) -> Self {
        let catalog_started = started.map(|_| Instant::now());
        diagnostics.body_ms = started
            .zip(catalog_started)
            .map(|(start, end)| end.duration_since(start).as_millis() as u64);
        Self {
            diagnostics,
            catalog_started,
        }
    }

    pub(super) fn start_phase(&self) -> Option<Instant> {
        self.catalog_started.map(|_| Instant::now())
    }

    pub(super) fn finish_catalog(&mut self) {
        self.diagnostics.catalog_ms = self
            .catalog_started
            .map(|start| start.elapsed().as_millis() as u64);
    }

    pub(super) fn encode_body(
        &mut self,
        body: &Value,
        capture_context: impl FnOnce(&Value),
    ) -> Vec<u8> {
        let context_started = self.start_phase();
        capture_context(body);
        self.diagnostics.context_accounting_ms =
            context_started.map(|start| start.elapsed().as_millis() as u64);
        let encoding_started = self.start_phase();
        let encoded = serde_json::to_vec(body).expect("prepared JSON is serializable");
        self.diagnostics.serialization_ms =
            encoding_started.map(|start| start.elapsed().as_millis() as u64);
        encoded
    }
}

pub(super) struct TextDispatch<'a> {
    pub(super) runtime: &'a GatewayRuntime,
    pub(super) lease: &'a CandidateLease,
    pub(super) budget: &'a SharedRequestBudget,
    pub(super) client_headers: &'a HeaderMap,
    pub(super) request_id: &'a str,
    pub(super) key: &'a AuthenticatedKey,
    pub(super) requested_model: &'a str,
    pub(super) reasoning_effort: &'a ReasoningEffortDiagnostics,
    pub(super) selected_error_origin: ErrorOrigin,
    pub(super) started: Instant,
}

impl TextDispatch<'_> {
    pub(super) async fn send(
        &self,
        route: &ExecutorRoute,
        request: reqwest::RequestBuilder,
        tool_use: &ToolUseDiagnostics,
        turn_scope: Option<&CodexTurnStateScope<'_>>,
        attachment_owner: Option<&AuthorizationIncarnation>,
        siwc_catalog: Option<&dyn NativeCatalog>,
    ) -> Result<AuthorizedResponse, AuthorizedRequestError> {
        let event = self.attempt_usage(route, u16::from(self.budget.dispatches()), tool_use, None);
        let (client_version, identity_policy) =
            if route.account_transport == AccountTransport::ExcelBasisPoints {
                (None, AuthorizationIdentityPolicy::PreserveUpstream)
            } else {
                (
                    codex_client_version(self.client_headers),
                    AuthorizationIdentityPolicy::RelayCodex,
                )
            };
        self.runtime
            .send_authorized_request_for_route(
                route,
                self.key,
                request,
                AuthorizationDispatch {
                    client_version,
                    identity_policy,
                    turn_scope,
                    budget: Some(self.budget),
                    lease: Some(self.lease),
                    usage_event: Some(
                        DispatchUsage::tracked(&event, self.started)
                            .with_siwc_socket_context(route.siwc_socket_context.as_deref())
                            .with_siwc_attempt(&route.attempt)
                            .with_siwc_catalog(siwc_catalog),
                    ),
                },
                attachment_owner,
            )
            .await
    }

    pub(super) fn discovery_execution<'a>(
        &'a self,
        session: Option<DiscoverySession>,
        allow_streaming: bool,
        route: &'a mut ExecutorRoute,
        tool_use: &'a mut ToolUseDiagnostics,
    ) -> DiscoveryExecution<'a> {
        DiscoveryExecution {
            session,
            allow_streaming,
            runtime: self.runtime,
            key: self.key,
            lease: self.lease,
            budget: self.budget,
            route,
            request_id: self.request_id,
            requested_model: self.requested_model,
            reasoning_effort: self.reasoning_effort,
            tool_use,
            selected_error_origin: self.selected_error_origin,
            started: self.started,
        }
    }

    pub(super) fn respond_or_retry(
        &self,
        route: &ExecutorRoute,
        error: AuthorizedRequestError,
        attachment_bound: bool,
        retry: &mut RetryState,
        failure_event: impl FnOnce(AttemptFailure) -> UsageEvent,
    ) -> Option<Response<Body>> {
        let outcome =
            text_dispatch_failure_outcome(&error, route.account_transport, attachment_bound);
        let failure = AttemptFailure::authorized_request(error);
        let mut event = failure_event(failure);
        if outcome == AttemptOutcome::RetrySelection {
            let state =
                settle_route_failure(self.runtime, self.lease, route, &failure, &HeaderMap::new());
            apply_failure_state(&mut event, state);
        } else if outcome == AttemptOutcome::ExecutionUncertain {
            self.lease.settle_rotation_unknown(crate::gateway::now_ms());
        }
        if let Some(routing) = event.routing.as_mut() {
            // Account operations may already describe the returned error. Only a
            // selection retry replaces that outcome.
            if outcome == AttemptOutcome::RetrySelection {
                routing.attempt_outcome = Some(outcome);
            } else {
                routing.attempt_outcome.get_or_insert(outcome);
            }
        }
        emit_usage(self.runtime, event);
        if outcome == AttemptOutcome::RetrySelection {
            retry.remember_failure(failure, self.selected_error_origin);
            None
        } else {
            Some(attempt_error_response(
                failure,
                None,
                self.selected_error_origin,
                self.request_id,
            ))
        }
    }

    pub(super) fn failure_usage(
        &self,
        route: &ExecutorRoute,
        attempt: u16,
        tool_use: &ToolUseDiagnostics,
        failure: AttemptFailure,
    ) -> UsageEvent {
        self.attempt_usage(route, attempt, tool_use, Some(failure))
    }

    fn attempt_usage(
        &self,
        route: &ExecutorRoute,
        attempt: u16,
        tool_use: &ToolUseDiagnostics,
        failure: Option<AttemptFailure>,
    ) -> UsageEvent {
        usage_event(
            UsageAttempt {
                request_id: self.request_id,
                attempt,
                local_key_id: &self.key.id,
                route,
                reasoning_effort: Some(self.reasoning_effort),
                requested_model: self.requested_model,
                tool_use: tool_use.clone(),
            },
            false,
            failure
                .map_or(StatusCode::UNAUTHORIZED, |failure| failure.status)
                .as_u16(),
            failure.map(|failure| failure.category.to_string()),
            self.started.elapsed().as_millis() as u64,
        )
    }
}

fn text_dispatch_failure_outcome(
    error: &AuthorizedRequestError,
    transport: AccountTransport,
    attachment_bound: bool,
) -> AttemptOutcome {
    if error.execution_certainty() == ExecutionCertainty::Unknown {
        AttemptOutcome::ExecutionUncertain
    } else if matches!(
        error,
        AuthorizedRequestError::DispatchBudgetExhausted
            | AuthorizedRequestError::UnsupportedPartnerRequest
    ) || transport == AccountTransport::Siwc
        || (attachment_bound && matches!(error, AuthorizedRequestError::NotReplayable))
    {
        AttemptOutcome::ReturnedFailure
    } else {
        AttemptOutcome::RetrySelection
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_dispatch_failure_does_not_retry_unknown_execution_or_change_owners() {
        use AccountTransport::{ExcelBasisPoints, NativeResponses, Siwc};
        use AttemptOutcome::{ExecutionUncertain, RetrySelection, ReturnedFailure};
        use AuthorizedRequestError::*;

        for (error, transport, attachment_bound, expected) in [
            (ProgressTimeout, ExcelBasisPoints, true, ExecutionUncertain),
            (HeadersTimeout, NativeResponses, false, ExecutionUncertain),
            (WebsocketSend, Siwc, false, ExecutionUncertain),
            (
                DispatchBudgetExhausted,
                NativeResponses,
                false,
                ReturnedFailure,
            ),
            (NotReplayable, ExcelBasisPoints, true, ReturnedFailure),
            (NotReplayable, ExcelBasisPoints, false, RetrySelection),
            (ModelUnavailable, Siwc, false, ReturnedFailure),
            (ModelUnavailable, ExcelBasisPoints, true, RetrySelection),
        ] {
            assert_eq!(
                text_dispatch_failure_outcome(&error, transport, attachment_bound),
                expected,
                "{error:?} on {transport:?}",
            );
        }
    }
}
