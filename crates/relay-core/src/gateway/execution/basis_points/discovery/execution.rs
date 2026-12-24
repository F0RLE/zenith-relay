use super::{DiscoverySession, MAX_DISCOVERY_RESPONSE_BYTES, capture};
use crate::gateway::errors::{
    AttemptFailure, PreservedUpstreamError, RejectionBody, apply_failure_state,
    settle_route_failure,
};
use crate::gateway::execution::attempt_error_response;
use crate::gateway::execution::rejection::{
    adapter_error_response_for_origin, mark_adapter_failure,
};
use crate::gateway::response::{
    UsageAttempt, collect_observed_account_body, emit_usage, populate_decoded_tokens,
    populate_tokens, usage_event,
};
use crate::runtime::{
    AuthenticatedKey, AuthorizationDispatch, AuthorizationIdentityPolicy, AuthorizedResponse,
    CandidateLease, DispatchUsage, ExecutorRoute,
    siwc_socket::{CatalogCheckpointApproval, SocketDiagnostics},
};
use crate::scheduler::rotation::SharedRequestBudget;
use crate::usage::{
    ReasoningEffortDiagnostics, RequestPreparationDiagnostics, ToolUseDiagnostics,
    UpstreamErrorDetails, UsageEvent,
};
use crate::{ErrorOrigin, GatewayRuntime};
use axum::body::Body;
use axum::http::{HeaderMap, Response, StatusCode, header};
use serde_json::Value;
use std::borrow::Cow;
use std::time::{Duration, Instant};

pub(in crate::gateway) fn discovery_http_rejection(
    status: StatusCode,
    body: &RejectionBody<'_>,
    headers: &HeaderMap,
) -> (AttemptFailure, UpstreamErrorDetails) {
    // Discovery recognizes timing headers without using them to reclassify errors.
    let failure = AttemptFailure::from_rejection(status, body, None).with_retry_headers(headers);
    let details = body
        .error_details(Some(status.as_u16()))
        .with_response_headers(headers);
    (failure, details)
}

pub(in crate::gateway) struct DiscoveryRun {
    session: DiscoverySession,
    upstream: Value,
    owner: crate::runtime::AuthorizationIncarnation,
    preparation: Option<RoundPreparation>,
    pub budget: SharedRequestBudget,
    pub catalog_approval: Option<CatalogCheckpointApproval>,
    pub socket: Option<SocketDiagnostics>,
}

struct RoundPreparation {
    started: Instant,
    diagnostics: RequestPreparationDiagnostics,
    elapsed_ms: Option<u64>,
}

impl DiscoveryRun {
    pub(in crate::gateway) fn session(&self) -> &DiscoverySession {
        &self.session
    }

    pub(in crate::gateway) fn progress_timeout(&self) -> Option<Duration> {
        if self.session.is_native() {
            None
        } else {
            crate::transport::basis_points_progress_timeout()
        }
    }

    pub(in crate::gateway) fn advance(
        &mut self,
        terminal: &Value,
        tool_use: &mut ToolUseDiagnostics,
    ) -> Result<bool, crate::AdapterError> {
        let start = tool_use.client_context.is_some().then(Instant::now);
        let needs_lookup = self.session.advance(terminal, &mut self.upstream)?;
        self.preparation = start
            .filter(|_| needs_lookup)
            .map(|started| RoundPreparation {
                diagnostics: RequestPreparationDiagnostics {
                    catalog_ms: Some(started.elapsed().as_millis() as u64),
                    ..Default::default()
                },
                started,
                elapsed_ms: None,
            });
        if let Some(catalog) = tool_use.basis_points_catalog.as_mut() {
            catalog.lookup = self
                .session
                .native
                .as_mut()
                .and_then(|native| native.lookup_observation.take());
        }
        self.session.record(tool_use);
        Ok(needs_lookup)
    }

    pub(in crate::gateway) fn round_preparation(
        &self,
    ) -> Option<(u64, &RequestPreparationDiagnostics)> {
        let preparation = self.preparation.as_ref()?;
        Some((preparation.elapsed_ms?, &preparation.diagnostics))
    }

    pub(in crate::gateway) fn observe_dispatch_catalog(
        &mut self,
        response: &mut reqwest::Response,
        tool_use: &mut ToolUseDiagnostics,
    ) {
        if self.session.is_native() {
            self.socket = response.extensions().get::<SocketDiagnostics>().cloned();
            super::native::observe_dispatch_tools(
                &mut self.session,
                response.extensions_mut().remove(),
            );
            self.session.record(tool_use);
        }
    }

    pub(in crate::gateway) fn finish_response(
        &self,
        runtime: &GatewayRuntime,
        local_key_id: &str,
        terminal: &mut Value,
        released: Option<usize>,
    ) -> bool {
        let reusable = self
            .session
            .finish_preserving_native_call(terminal, released);
        self.session.remember(runtime, local_key_id, terminal);
        reusable
    }

    pub(in crate::gateway) fn prepare_next_round(
        &mut self,
        runtime: &GatewayRuntime,
        tool_use: &mut ToolUseDiagnostics,
        event: &mut UsageEvent,
    ) -> Result<(), crate::AdapterError> {
        // A completed lookup remains reusable even if no send remains.
        record_lookup(runtime, &self.session, tool_use, event);
        if !self.budget.can_dispatch() {
            return Err(super::super::response::invalid_tool_output(
                "output.relay.catalog.budget",
            ));
        }
        emit_usage(runtime, event.clone());
        self.budget
            .retain_input_bytes(crate::gateway::request_body::retained_request_bytes(
                &self.upstream,
            ));
        let started = self.preparation.as_ref().map(|_| Instant::now());
        self.session
            .capture_continuation_context(&self.upstream, tool_use);
        if let Some((started, preparation)) = started.zip(self.preparation.as_mut()) {
            preparation.diagnostics.context_accounting_ms =
                Some(started.elapsed().as_millis() as u64);
        }
        if let Some(catalog) = tool_use.basis_points_catalog.as_mut() {
            catalog.lookup = None;
        }
        Ok(())
    }

    pub(in crate::gateway) async fn dispatch_next(
        &mut self,
        runtime: &GatewayRuntime,
        lease: &CandidateLease,
        route: &ExecutorRoute,
        event: &UsageEvent,
    ) -> Result<reqwest::Response, crate::runtime::AuthorizedRequestError> {
        let upstream = &self.upstream;
        let url = route.account_request_url()?;
        runtime.observe_basis_points_dispatch(route, upstream);
        let streaming = upstream["stream"] == true;
        let request = runtime
            .request_client(&route.candidate_id)
            .post(url)
            .headers(route.upstream_headers.clone())
            .header(header::CONTENT_TYPE, "application/json")
            .header(
                header::ACCEPT,
                if streaming {
                    "text/event-stream"
                } else {
                    "application/json"
                },
            );
        let started = self.preparation.as_ref().map(|_| Instant::now());
        let request =
            request.body(serde_json::to_vec(upstream).expect("prepared JSON is serializable"));
        if let Some((started, preparation)) = started.zip(self.preparation.as_mut()) {
            preparation.diagnostics.serialization_ms = Some(started.elapsed().as_millis() as u64);
            preparation.elapsed_ms = Some(preparation.started.elapsed().as_millis() as u64);
        }
        let response = runtime
            .send_account_request_with_owner(
                &route.candidate_id,
                request,
                AuthorizationDispatch {
                    client_version: None,
                    identity_policy: AuthorizationIdentityPolicy::PreserveUpstream,
                    turn_scope: None,
                    budget: Some(&self.budget),
                    lease: Some(lease),
                    // Settlement belongs to discovery, not a second usage tracker.
                    usage_event: Some(
                        DispatchUsage::observed(event)
                            .with_siwc_catalog(self.session.siwc_catalog())
                            .with_siwc_socket_context(route.siwc_socket_context.as_deref()),
                    ),
                },
                &self.owner,
            )
            .await?
            .response;
        if streaming {
            Ok(crate::gateway::response::normalize_event_stream(
                response,
                Instant::now(),
                None,
                self.progress_timeout(),
            )
            .await)
        } else {
            Ok(response)
        }
    }
}

pub(in crate::gateway::execution) struct DiscoveryResponse {
    pub response: reqwest::Response,
    pub streaming: Option<DiscoveryRun>,
}

impl From<reqwest::Response> for DiscoveryResponse {
    fn from(response: reqwest::Response) -> Self {
        Self {
            response,
            streaming: None,
        }
    }
}

#[cfg(test)]
pub(in crate::gateway::execution) fn prepare_dispatch(
    original: &Value,
    upstream: Value,
    budget: &SharedRequestBudget,
    tool_use: &mut ToolUseDiagnostics,
    runtime: &GatewayRuntime,
    local_key_id: &str,
    client_context_id: Option<&str>,
) -> Result<(Value, Option<DiscoverySession>), crate::AdapterError> {
    prepare_dispatch_with_catalog(
        (original, super::super::RequestCatalog::default()),
        upstream,
        budget,
        tool_use,
        runtime,
        local_key_id,
        client_context_id,
    )
}

pub(in crate::gateway::execution) fn prepare_dispatch_with_catalog(
    original: (&Value, super::super::RequestCatalog),
    mut upstream: Value,
    budget: &SharedRequestBudget,
    tool_use: &mut ToolUseDiagnostics,
    runtime: &GatewayRuntime,
    local_key_id: &str,
    client_context_id: Option<&str>,
) -> Result<(Value, Option<DiscoverySession>), crate::AdapterError> {
    let (original, catalog) = original;
    let mut session = DiscoverySession::prepare(original, tool_use, catalog)?;
    if session.is_some() && budget.with_budget(|budget| budget.remaining()) < 2 {
        let mut fallback = original.clone();
        fallback[super::super::presentation::OPTION] = serde_json::json!("compact");
        fallback["model"] = upstream["model"].clone();
        capture(&fallback, tool_use);
        if let Some(catalog) = tool_use.basis_points_catalog.as_mut() {
            catalog.selection_reason =
                Some(crate::usage::BasisPointsCatalogSelectionReason::DispatchBudget);
        }
        return super::super::prepare_request(&fallback).map(|body| (body, None));
    }
    let model = original["model"].as_str().unwrap_or_default();
    let prefix_scope = runtime
        .basis_points_catalog()
        .prefix_scope(original, client_context_id);
    if let Some(session) = &mut session {
        session.preload_checkpoint = runtime.basis_points_catalog().checkpoint_for_history(
            local_key_id,
            model,
            &upstream["input"],
        );
        session.prompt_prefix = prefix_scope.and_then(|scope| {
            super::super::prepare::prepared_tool_instructions(original, &upstream)
                .map(|text| (scope, text.to_owned()))
        });
        let loaded = runtime.basis_points_catalog().load(
            local_key_id,
            model,
            &upstream["input"],
            crate::gateway::now_ms(),
        );
        session.preload(&loaded, &mut upstream)?;
        session.record(tool_use);
    } else if original["tools"].as_array().is_none_or(Vec::is_empty)
        && let Some(prefix) = prefix_scope.and_then(|scope| {
            runtime.basis_points_catalog().load_prefix(
                local_key_id,
                model,
                &upstream["input"],
                &scope,
                crate::gateway::now_ms(),
            )
        })
    {
        super::super::prepare::restore_text_only_prefix(original, &mut upstream, prefix);
    }
    Ok((upstream, session))
}

pub(in crate::gateway::execution) struct DiscoveryExecution<'a> {
    pub session: Option<DiscoverySession>,
    pub allow_streaming: bool,
    pub runtime: &'a GatewayRuntime,
    pub key: &'a AuthenticatedKey,
    pub lease: &'a CandidateLease,
    pub budget: &'a SharedRequestBudget,
    pub route: &'a mut ExecutorRoute,
    pub request_id: &'a str,
    pub requested_model: &'a str,
    pub reasoning_effort: &'a ReasoningEffortDiagnostics,
    pub tool_use: &'a mut ToolUseDiagnostics,
    pub selected_error_origin: ErrorOrigin,
    pub started: Instant,
}

/// No task is spawned: cancellation drops the read/send future and its body.
/// Once a local lookup has completed, every failure returns directly instead
/// of entering the outer candidate retry/rotation loop.
#[allow(clippy::result_large_err)]
pub(in crate::gateway::execution) async fn resolve(
    mut first: AuthorizedResponse,
    upstream: Cow<'_, Value>,
    mut context: DiscoveryExecution<'_>,
) -> Result<DiscoveryResponse, Response<Body>> {
    context.route.basis_points_discovery = context.session.is_some();
    if !first.response.status().is_success() {
        return Ok(first.response.into());
    }
    let Some(session) = context.session.take() else {
        return Ok(first.response.into());
    };
    let mut run = DiscoveryRun {
        session,
        upstream: upstream.into_owned(),
        owner: first.authorization_incarnation,
        preparation: None,
        budget: context.budget.clone(),
        catalog_approval: None,
        socket: None,
    };
    let streamed = crate::transport::has_event_stream_content_type(first.response.headers());
    if context.allow_streaming && streamed {
        run.observe_dispatch_catalog(&mut first.response, context.tool_use);
        run.catalog_approval = first.response.extensions_mut().remove();
        return Ok(DiscoveryResponse {
            response: first.response,
            streaming: Some(run),
        });
    }
    let mut response = first.response;
    loop {
        run.observe_dispatch_catalog(&mut response, context.tool_use);
        let catalog_approval = response
            .extensions_mut()
            .remove::<CatalogCheckpointApproval>();
        context.route.observe_http_payload(&response);
        let status = response.status();
        let headers = response.headers().clone();
        context
            .route
            .observe_http_response(&headers, context.started.elapsed().as_millis() as u64);
        context.tool_use.upstream_tool_call_count = None;
        let mut event = context.event(status);
        let mut pending_usage = crate::gateway::response::PendingUsageObservation::new(
            context.runtime,
            context.request_id,
            event.attempt,
        );
        let expected_model = context
            .runtime
            .block_degraded_routes_enabled()
            .then_some(context.route.source_model.as_str());
        let mut timing = crate::gateway::response::BufferedResponseTiming::default();
        let collected = collect_observed_account_body(
            response,
            run.progress_timeout(),
            MAX_DISCOVERY_RESPONSE_BYTES,
            expected_model,
            context.started,
            &mut timing,
            Some(&mut pending_usage),
        )
        .await;
        if let Some(socket) = &run.socket {
            if let Some(transport) = context.route.attempt.transport_mut() {
                socket.observe(transport);
            }
            if let Some(transport) = event
                .routing
                .as_mut()
                .and_then(|routing| routing.transport.as_mut())
            {
                socket.observe(transport);
            }
        }
        timing.apply(&mut event);
        let raw = match collected {
            Ok(raw) => raw,
            Err((partial, _buffer)) => {
                populate_tokens(&mut event, &partial.bytes);
                let failure = AttemptFailure::stream(if partial.timed_out {
                    crate::error_codes::STREAM_IDLE_TIMEOUT
                } else {
                    crate::error_codes::STREAM_ERROR
                });
                return Err(context.fail(event, failure, &headers, None));
            }
        };
        if !status.is_success() {
            // A continuation's rejected response is terminal for this logical
            // request. Do not replay earlier accepted generations elsewhere.
            let body = RejectionBody::new(raw.as_bytes());
            populate_decoded_tokens(&mut event, body.bytes(), body.json());
            let (failure, details) = discovery_http_rejection(status, &body, &headers);
            event.upstream_error = Some(details);
            return Err(context.fail(event, failure, &headers, None));
        }
        let parsed = raw.complete_account_json(expected_model, |bytes, json| {
            populate_decoded_tokens(&mut event, bytes, json);
        });
        let (mut terminal, buffer) = match parsed {
            Ok(json) => json,
            Err(failure) => {
                let attempt = failure.attempt_for_transport(context.route.account_transport);
                event.upstream_error = failure.upstream_error.map(|mut details| {
                    details.http_status = Some(status.as_u16());
                    details
                });
                return Err(context.fail(
                    event,
                    attempt,
                    &headers,
                    // Provider text keeps its existing canonical client message.
                    failure.validation_parameter.and(failure.preserved.as_ref()),
                ));
            }
        };
        event.tool_use.observe_upstream_response(&terminal);
        context.tool_use.upstream_tool_call_count = event.tool_use.upstream_tool_call_count;
        event.tool_use.tool_call_count = 0;
        event.tool_use.text_output = false;
        event.tool_use.finish();
        let continue_lookup = match run.advance(&terminal, context.tool_use) {
            Ok(continue_lookup) => continue_lookup,
            Err(error) => return Err(context.adapter_failure(event, error)),
        };
        if !continue_lookup {
            let reusable =
                run.finish_response(context.runtime, &context.key.id, &mut terminal, None);
            // Keep the final generation's actual counters. Earlier lookup
            // usage has its own charged attempt and explicit diagnostics.
            let bytes = serde_json::to_vec(&terminal).map_err(|_| {
                context.adapter_failure(
                    event.clone(),
                    crate::AdapterError::upstream_response_invalid(),
                )
            })?;
            drop(terminal);
            let bytes = buffer.into_bytes(bytes).map_err(|_| {
                context.fail(
                    event,
                    AttemptFailure::stream(crate::error_codes::UPSTREAM_BODY),
                    &headers,
                    None,
                )
            })?;
            let mut completed = Response::new(bytes);
            // Retain measured upstream arrivals across the synthetic JSON body.
            completed.extensions_mut().insert(timing);
            *completed.status_mut() = status;
            *completed.headers_mut() = headers;
            for name in [
                header::CONTENT_LENGTH,
                header::TRANSFER_ENCODING,
                header::CONTENT_ENCODING,
            ] {
                completed.headers_mut().remove(name);
            }
            completed.headers_mut().insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static("application/json"),
            );
            if reusable && let Some(approval) = catalog_approval {
                approval.approve_public(context.route, run.session.siwc_catalog());
            }
            return Ok(reqwest::Response::from(completed).into());
        }
        drop((terminal, buffer));
        if let Err(error) = run.prepare_next_round(context.runtime, context.tool_use, &mut event) {
            return Err(context.adapter_failure(event, error));
        }
        if let Some(transport) = context.route.attempt.transport_mut() {
            transport.request_payload = None;
        }
        let before = run.budget.dispatches();
        if let Some(approval) = catalog_approval {
            approval.approve_lookup();
        }
        let dispatched = run
            .dispatch_next(context.runtime, context.lease, context.route, &event)
            .await;
        let sent = run.budget.dispatches() != before;
        if sent
            && let Some((elapsed, phases)) = run.round_preparation()
            && let Some(transport) = context.route.attempt.transport_mut()
        {
            transport.request_preparation_ms = Some(elapsed);
            transport.request_preparation = Some(phases.clone());
        }
        response = match dispatched {
            Ok(response) => response,
            Err(error) => {
                let failure = AttemptFailure::authorized_request(error);
                if sent {
                    event = context.event(failure.status);
                }
                return Err(context.fail(event, failure, &Default::default(), None));
            }
        };
    }
}

fn record_lookup(
    runtime: &GatewayRuntime,
    session: &DiscoverySession,
    tool_use: &mut ToolUseDiagnostics,
    event: &mut UsageEvent,
) {
    if let Some(catalog) = tool_use.basis_points_catalog.as_mut() {
        catalog.discovery_latency_ms = Some(event.latency_ms);
        catalog.discovery_input_tokens = add_reported(
            catalog.discovery_input_tokens,
            event.input_tokens,
            session.rounds,
        );
        catalog.discovery_output_tokens = add_reported(
            catalog.discovery_output_tokens,
            event.output_tokens,
            session.rounds,
        );
    }
    let provider_usage = event.tool_use.provider_usage.take();
    let upstream_tool_call_count = event.tool_use.upstream_tool_call_count;
    event.tool_use = tool_use.clone();
    event.tool_use.provider_usage = provider_usage;
    event.tool_use.upstream_tool_call_count = upstream_tool_call_count;
    event.tool_use.tool_call_count = 0;
    event.tool_use.finish();
    if let Some(checkpoint) = session.preload_checkpoint {
        runtime.basis_points_catalog().remember_checkpoint(
            checkpoint,
            &session.loaded,
            session
                .prompt_prefix
                .as_ref()
                .map(|(scope, text)| (scope, text.as_str())),
            crate::gateway::now_ms(),
        );
    }
    event.success = false;
    if let Some(routing) = event.routing.as_mut() {
        routing.attempt_outcome = Some(crate::AttemptOutcome::ToolDiscovery);
    }
}

fn add_reported(total: Option<u64>, observed: Option<u64>, round: u8) -> Option<u64> {
    if round == 1 {
        observed
    } else {
        total
            .zip(observed)
            .and_then(|(total, observed)| total.checked_add(observed))
    }
}

impl DiscoveryExecution<'_> {
    fn event(&self, status: StatusCode) -> UsageEvent {
        usage_event(
            UsageAttempt {
                request_id: self.request_id,
                attempt: u16::from(self.budget.dispatches()),
                local_key_id: &self.key.id,
                route: self.route,
                reasoning_effort: Some(self.reasoning_effort),
                requested_model: self.requested_model,
                tool_use: self.tool_use.clone(),
            },
            false,
            status.as_u16(),
            None,
            self.started.elapsed().as_millis() as u64,
        )
    }

    fn fail(
        &self,
        mut event: UsageEvent,
        failure: AttemptFailure,
        headers: &axum::http::HeaderMap,
        preserved: Option<&PreservedUpstreamError>,
    ) -> Response<Body> {
        event.success = false;
        event.http_status = failure.status.as_u16();
        event.error_category = Some(failure.category.to_string());
        apply_failure_state(
            &mut event,
            settle_route_failure(self.runtime, self.lease, self.route, &failure, headers),
        );
        event.record_returned_failure(failure.execution.certainty);
        emit_usage(self.runtime, event);
        attempt_error_response(
            failure,
            preserved,
            self.selected_error_origin,
            self.request_id,
        )
    }

    fn adapter_failure(&self, event: UsageEvent, error: crate::AdapterError) -> Response<Body> {
        self.lease
            .settle_rotation_terminal(crate::gateway::now_ms());
        emit_usage(self.runtime, mark_adapter_failure(event, &error));
        let origin = match error.parameter() {
            Some(
                "output.relay.catalog.budget"
                | "output.relay.catalog.bytes"
                | "output.relay.catalog.limit",
            ) => ErrorOrigin::Relay,
            _ => self.selected_error_origin,
        };
        adapter_error_response_for_origin(error, origin, Some(self.request_id))
    }
}
