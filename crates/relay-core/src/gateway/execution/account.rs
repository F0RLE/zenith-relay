//! Account-only request execution for Responses, compact, search, and wake.
//! Account-specific encrypted-history recovery lives in `encrypted_context`;
//! the Basis Points transport adapter remains isolated in `basis_points`.

mod dispatch;
mod encrypted_context;
mod failure;
mod prepare;
mod selection;
mod success;

use super::super::continuation::prepare_response_continuation;
use super::super::errors::cooldown_error;
use super::super::now_ms;
use super::super::request::{
    AccountEndpoint, CodexCompactionIngress, RequestToolPolicy, ServiceTierPolicy,
    client_request_identity, recover_siwc_codex_compaction, request_id,
};
use super::super::response::{UsageAttempt, attach_request_id, usage_event};
use super::CandidateRecovery;
use super::finish_exhausted_request;
use super::preparation::{PreparationError, invalid_request_response};
use super::rejection::{RejectedRequest, adapter_error_response};
use super::state::AttemptState;
use crate::protocol::previous_response_id;
use crate::runtime::{
    AdmissionRoute, AuthenticatedKey, CandidateLease, ExecutorRoute, RouteAttemptContext,
};
use crate::scheduler::rotation::{RotationOperation, SharedRequestBudget};
use crate::usage::workload::CodexUsageTask;
use crate::{ErrorOrigin, GatewayRuntime, UsageEvent, WireApi};
use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode};
use dispatch::{
    AccountDispatch, AccountDispatchInput, DispatchedAccountAttempt, dispatch_account_attempt,
};
use failure::{AccountStatusFailure, AccountStatusFailureInput, handle_account_status_failure};
use prepare::{AccountPrepareInput, prepare_account_attempt};
use selection::{AccountSelectionMiss, AccountSelectionMissInput, handle_account_selection_miss};
use serde_json::Value;
use std::sync::Arc;
use success::{AccountSuccessInput, complete_account_response};

pub(in crate::gateway::execution) use encrypted_context::drop_rejected_encrypted_context;

pub(in crate::gateway) struct AccountExecution {
    pub(in crate::gateway) runtime: Arc<GatewayRuntime>,
    pub(in crate::gateway) key: AuthenticatedKey,
    pub(in crate::gateway) request: Value,
    pub(in crate::gateway) requested_model: String,
    pub(in crate::gateway) resolved_model: String,
    pub(in crate::gateway) client_headers: HeaderMap,
    pub(in crate::gateway) endpoint: AccountEndpoint,
    pub(in crate::gateway) responses_lite: Option<HeaderValue>,
    pub(in crate::gateway) rewrite_model: bool,
    pub(in crate::gateway) wait_for_candidate_availability: bool,
    /// Optional internal origin attached to the request's usage record.  This
    /// keeps scheduler-owned work distinguishable from customer traffic while
    /// preserving the same account execution and retry pipeline.
    pub(in crate::gateway) request_origin: Option<&'static CodexUsageTask>,
}

struct ReturnedAccountAttempt<'a> {
    status: StatusCode,
    endpoint: AccountEndpoint,
    runtime: &'a GatewayRuntime,
    lease: &'a CandidateLease,
    route: &'a ExecutorRoute,
    request_id: &'a str,
    local_key_id: &'a str,
    response_headers: &'a HeaderMap,
    client_headers: &'a HeaderMap,
    selected_error_origin: ErrorOrigin,
    event: UsageEvent,
}

pub(in crate::gateway) async fn execute_account_endpoint(
    context: AccountExecution,
) -> Response<Body> {
    let request_id = request_id();
    let budget =
        SharedRequestBudget::for_incoming_request(context.runtime.request_dispatch_budget());
    let scope = context.runtime.track_request_usage(&request_id, &budget);
    let wake = context.endpoint == AccountEndpoint::Wake;
    let mut response =
        execute_account_endpoint_inner(context, request_id.clone(), budget.clone()).await;
    if wake && !response.status().is_success() && budget.dispatches() == 0 {
        response
            .extensions_mut()
            .insert(super::super::WakeNotDispatched);
    }
    attach_request_id(&mut response, &request_id);
    // Account-only endpoints collect upstream bodies before returning a response.
    scope.finish(response.status().as_u16(), false);
    response
}

async fn execute_account_endpoint_inner(
    context: AccountExecution,
    request_id: String,
    mut budget: SharedRequestBudget,
) -> Response<Body> {
    let started = std::time::Instant::now();
    let AccountExecution {
        runtime,
        key,
        mut request,
        requested_model,
        resolved_model,
        client_headers,
        endpoint,
        responses_lite,
        rewrite_model,
        wait_for_candidate_availability,
        request_origin,
    } = context;
    if let Err(error) = runtime
        .agent_message_context(&key.id)
        .restore_request(&mut request)
    {
        return adapter_error_response(error, Some(&request_id));
    }
    let mut service_tier_policy = ServiceTierPolicy::pool_owned(&request);
    service_tier_policy.capture_pool_default(
        &runtime,
        &resolved_model,
        &runtime.account_service_tiers(&key, &resolved_model),
    );
    if let Some(origin) = request_origin {
        runtime.mark_request_origin(&request_id, origin);
    }
    let mut tool_policy = if endpoint == AccountEndpoint::Compact {
        RequestToolPolicy::for_responses(&runtime, &request)
    } else {
        RequestToolPolicy::new(&runtime, &request)
    };
    let client_identity = client_request_identity(&client_headers, &request);
    let client_context_id = client_identity.context_id.as_deref();
    let rejection = RejectedRequest {
        request_id: &request_id,
        attempt: 0,
        local_key_id: &key.id,
        requested_model: &requested_model,
        resolved_model: Some(&resolved_model),
        client_context_id,
        wire_api: WireApi::Responses,
        transport: crate::UsageTransport::Http,
        service_tier: service_tier_policy.selected_tier(),
    };
    let prompt_affinity_key =
        client_identity.prompt_affinity_key(&runtime, &key.id, &resolved_model, &request);
    let continuation =
        match prepare_response_continuation(&runtime, &key.id, &mut request, now_ms(), None) {
            Ok(continuation) => continuation,
            Err(()) => return rejection.respond_continuation(&runtime, started),
        };
    if endpoint == AccountEndpoint::Compact
        && let Err(error) = recover_siwc_codex_compaction(
            &runtime,
            &key,
            &resolved_model,
            &client_headers,
            &mut request,
            CodexCompactionIngress::AccountCompact,
        )
    {
        return rejection.respond_adapter(&runtime, error, started);
    }
    let mut state = AttemptState::from_prepared(continuation);
    // Account-only endpoints cannot manufacture another provider protocol.
    // Retained response/tool ownership may still keep an already-started chain.
    if !key.upstream_protocol.allows(WireApi::Responses)
        && !runtime
            .configured_executor_routes_unfiltered(
                &key,
                &resolved_model,
                &[WireApi::Responses],
                false,
            )
            .iter()
            .any(|route| {
                route.account_id.is_some()
                    && runtime
                        .validate_continuation_route(route, &key.id, &request, now_ms())
                        .is_ok()
                    && runtime.has_retained_continuation_route(route, &key.id, &request, now_ms())
            })
    {
        return adapter_error_response(
            crate::AdapterError::upstream_protocol_unavailable(),
            Some(&request_id),
        );
    }
    // The internal wake key already excludes every API source. Listing them
    // as tried would turn its first dispatch into an ineligible retry wave.
    let account_only_exclusions = if endpoint == AccountEndpoint::Wake {
        Default::default()
    } else {
        runtime.api_source_candidate_ids()
    };
    state.retry.tried = account_only_exclusions.clone();
    let operation = if endpoint == AccountEndpoint::Compact {
        RotationOperation::Compaction
    } else {
        RotationOperation::Text
    };
    budget.reasoning = crate::gateway::request::latency_reasoning(&request, WireApi::Responses);
    loop {
        crate::gateway::request_body::account_for_work(&mut budget, &request);
        budget.configure_retry_window(
            runtime.route_recovery_window_ms(),
            wait_for_candidate_availability && runtime.route_recovery_enabled(),
        );
        if !budget.can_dispatch() {
            break;
        }
        // Wake always checks one named account.
        if endpoint != AccountEndpoint::Wake {
            state.continuation.repairs.try_quota_handoff(
                &runtime,
                AdmissionRoute {
                    key: &key,
                    model: &resolved_model,
                    protocols: &[WireApi::Responses],
                    tried: &state.retry.tried,
                    response_affinity: None,
                    operation,
                },
                prompt_affinity_key.as_deref(),
                &budget,
                &mut state.continuation.ownership,
                &mut request,
            );
        }
        // A model-switch or stale-tool recovery can remove the opaque
        // continuation id. Retry policy must then use the repaired request,
        // not the continuation state captured before the loop.
        let has_previous_response_id = previous_response_id(&request).is_some();
        // Account-only client endpoints share the API's live route-recovery
        // policy; internal wake requests remain ineligible.
        let retry_until_available = runtime.route_recovery_enabled();
        let wait_for_candidate_availability =
            wait_for_candidate_availability && retry_until_available;
        let mut retry_exclusions = account_only_exclusions.clone();
        retry_exclusions.extend(state.retry.preparation_exclusions.iter().cloned());
        let mut selection_exclusions = state.retry.tried.clone();
        selection_exclusions.extend(retry_exclusions.iter().cloned());
        let recovery = CandidateRecovery {
            runtime: &runtime,
            key: &key,
            resolved_model: &resolved_model,
            protocols: &[WireApi::Responses],
            operation,
            exclusions: &retry_exclusions,
            budget: &budget,
        };
        let Some((selected_candidate, lease)) = runtime
            .select_and_reserve_route(
                recovery.route(
                    &selection_exclusions,
                    state.continuation.ownership.affinity_key.as_deref(),
                ),
                prompt_affinity_key.as_deref(),
                now_ms(),
                &budget,
            )
            .await
        else {
            state.continuation.release_repair_owner(&runtime);
            let has_preparation_error = state.retry.last_adapter_error.is_some()
                || !state.retry.preparation_exclusions.is_empty();
            match handle_account_selection_miss(AccountSelectionMissInput {
                request: &mut request,
                state: &mut state,
                has_previous_response_id,
                recovery,
                has_preparation_error,
                wait_for_candidate_availability,
            })
            .await
            {
                AccountSelectionMiss::Continue => continue,
                AccountSelectionMiss::Stop {
                    retry_window_expired: expired,
                } => {
                    state.retry.window_expired = expired;
                    break;
                }
                AccountSelectionMiss::Respond(response) => return response,
            }
        };
        state.continuation.detach_repair_owner();
        state
            .retry
            .tried
            .insert(selected_candidate.candidate_id.clone());
        let response_affinity_hit = selected_candidate.response_affinity_hit;
        let preparation_started = runtime.diagnostics_enabled().then(std::time::Instant::now);
        let prepared_attempt = match prepare_account_attempt(AccountPrepareInput {
            runtime: &runtime,
            key: &key,
            request: &mut request,
            resolved_model: &resolved_model,
            endpoint,
            responses_lite: &responses_lite,
            rewrite_model,
            service_tier_policy: &service_tier_policy,
            tool_policy: &mut tool_policy,
            candidate_id: &selected_candidate.candidate_id,
            attempt: RouteAttemptContext::selected(
                selected_candidate.half_open_probe,
                selected_candidate.diagnostics,
                crate::UsageTransport::Http,
                client_context_id,
            ),
            budget: &budget,
            retry: &mut state.retry,
        }) {
            Ok(prepared) => *prepared,
            Err(PreparationError::NextCandidate) => {
                state
                    .retry
                    .preparation_exclusions
                    .insert(selected_candidate.candidate_id.clone());
                state.continuation.release_repair_owner(&runtime);
                continue;
            }
            Err(PreparationError::Reject(error)) => {
                state.retry.last_adapter_error = Some(error);
                break;
            }
            Err(PreparationError::InvalidRequest(message)) => {
                state.continuation.release_repair_owner(&runtime);
                return invalid_request_response(message);
            }
        };
        let dispatches_before = budget.dispatches();
        let dispatch = dispatch_account_attempt(AccountDispatchInput {
            preparation_started,
            prepared: prepared_attempt,
            runtime: &runtime,
            key: &key,
            lease: &lease,
            budget: &budget,
            endpoint,
            request_id: &request_id,
            original_request: &request,
            requested_model: &requested_model,
            resolved_model: &resolved_model,
            client_headers: &client_headers,
            operation,
            account_only_exclusions: &account_only_exclusions,
            continuation: &state.continuation,
            retry: &mut state.retry,
        })
        .await;
        state.retry.attempt = u16::from(budget.dispatches());
        let dispatched_attempt = match dispatch {
            AccountDispatch::Continue => {
                // A failed preflight cannot spend the generation budget or
                // vote on model health, but it must not spin recovery either.
                if budget.dispatches() == dispatches_before {
                    state
                        .retry
                        .preparation_exclusions
                        .insert(selected_candidate.candidate_id.clone());
                }
                state.continuation.release_repair_owner(&runtime);
                continue;
            }
            AccountDispatch::Respond(response) => {
                state.continuation.release_repair_owner(&runtime);
                return response;
            }
            AccountDispatch::Ready(dispatched) => *dispatched,
        };
        let DispatchedAccountAttempt {
            bps_catalog,
            route,
            status,
            unproven_authorization,
            response_headers,
            bytes,
            buffer,
            attempt,
            started,
            reasoning_effort,
            tool_use,
            selected_error_origin,
        } = dispatched_attempt;
        let mut event = usage_event(
            UsageAttempt {
                request_id: &request_id,
                attempt,
                local_key_id: &key.id,
                route: &route,
                reasoning_effort: Some(&reasoning_effort),
                requested_model: &requested_model,
                tool_use,
            },
            status.is_success(),
            status.as_u16(),
            None,
            started.elapsed().as_millis() as u64,
        );
        // A returned body is not a completed generation until validated.
        if let Some(routing) = event.routing.as_mut() {
            routing.attempt_outcome = Some(crate::AttemptOutcome::ReturnedFailure);
        }
        let response = ReturnedAccountAttempt {
            status,
            endpoint,
            runtime: &runtime,
            lease: &lease,
            route: &route,
            request_id: &request_id,
            local_key_id: &key.id,
            response_headers: &response_headers,
            client_headers: &client_headers,
            selected_error_origin,
            event,
        };
        if !status.is_success() {
            match handle_account_status_failure(
                AccountStatusFailureInput {
                    response,
                    unproven_authorization,
                    request: &mut request,
                    resolved_model: &resolved_model,
                    response_affinity_hit,
                    has_previous_response_id,
                    state: &mut state,
                },
                &bytes,
            ) {
                AccountStatusFailure::Continue => continue,
                AccountStatusFailure::Respond(response) => {
                    state.continuation.release_repair_owner(&runtime);
                    return response;
                }
            }
        }
        let response = complete_account_response(
            AccountSuccessInput {
                response,
                buffer,
                bps_catalog,
                request: &request,
                prompt_affinity_key: prompt_affinity_key.as_deref(),
            },
            bytes,
        );
        state.continuation.release_repair_owner(&runtime);
        return response;
    }

    state.continuation.release_repair_owner(&runtime);

    if let Some(error) = crate::gateway::errors::admission_error(&budget) {
        return error;
    }
    if let Some(error) = state.retry.last_adapter_error {
        return RejectedRequest {
            attempt: u16::from(budget.dispatches()),
            ..rejection
        }
        .respond_adapter(&runtime, error, started);
    }
    let route = AdmissionRoute {
        key: &key,
        model: &resolved_model,
        protocols: &[WireApi::Responses],
        tried: &account_only_exclusions,
        response_affinity: state.continuation.ownership.affinity_key.as_deref(),
        operation,
    };
    if endpoint == AccountEndpoint::Wake
        && budget.dispatches() == 0
        && state.retry.last_failure.is_none()
        && let Some((retry_at, reason)) = runtime.all_applicable_cooldown(route, now_ms())
    {
        return cooldown_error(
            retry_at,
            None,
            reason,
            ErrorOrigin::Relay,
            Some(&request_id),
        );
    }
    finish_exhausted_request(&runtime, &budget, route, &state.retry, &request_id)
}
