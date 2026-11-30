use std::collections::HashSet;

use super::super::*;
use super::ConnectRecovery;
use crate::gateway::execution::CandidateRecovery;
use crate::scheduler::rotation::{RotationOperation, SharedRequestBudget};

pub(super) enum GapAction {
    Continue,
    Break,
    Fail(GatewayFailure),
}

pub(super) struct SelectionGap<'a> {
    pub(super) runtime: &'a GatewayRuntime,
    pub(super) key: &'a AuthenticatedKey,
    pub(super) client_request: &'a mut ClientRequest,
    pub(super) incompatible: &'a HashSet<String>,
    pub(super) recovery: &'a mut ConnectRecovery,
    pub(super) retry_window_expired: &'a mut bool,
    pub(super) wait_for_candidate_availability: bool,
}

pub(super) async fn recover_without_candidate(gap: &mut SelectionGap<'_>) -> GapAction {
    let runtime = gap.runtime;
    let key = gap.key;
    let ConnectRecovery {
        tried,
        repairs,
        last_failure,
        http_fallback_origin: websocket_http_fallback_origin,
        allow_previous_response_reset,
        ..
    } = &mut *gap.recovery;
    let wait_for_candidate_availability = gap.wait_for_candidate_availability;
    let client_request = &mut *gap.client_request;
    let retry_window_expired = &mut *gap.retry_window_expired;
    let model_switch_reset_attempted = &mut repairs.model_switch_reset;
    let native_replay_attempted = &mut repairs.native_replay;
    if let Some(reason) = client_request.budget.admission_stop_reason() {
        return GapAction::Fail(GatewayFailure::admission(reason));
    }
    let candidates = candidate_recovery(
        runtime,
        key,
        &client_request.resolved_model,
        gap.incompatible,
        &client_request.budget,
    );
    if candidates.release_soft_affinity(
        client_request.requires_affinity_owner,
        &mut client_request.response_affinity_key,
    ) {
        return GapAction::Continue;
    }
    // On this transport, try the structural reset before native replay.
    if *allow_previous_response_reset
        && client_request.has_previous_response_id()
        && !client_request.has_unpaired_tool_output()
        && !*model_switch_reset_attempted
        && candidates.owner_lacks_route(client_request.response_affinity_key.as_deref())
        && client_request.drop_previous_response_id(runtime, &key.id)
    {
        *model_switch_reset_attempted = true;
        return GapAction::Continue;
    }
    // The owner may be temporarily ineligible because its quota or
    // cooldown changed after the previous turn. Use the bounded native
    // replay before waiting, then let the next selection choose any
    // compatible candidate (OAuth or API source).
    if client_request.has_previous_response_id()
        && client_request.requires_affinity_owner
        && let Some(affinity_key) = client_request.response_affinity_key.as_deref()
        && let Some(owner_candidate_id) =
            runtime.response_affinity_candidate(affinity_key, now_ms())
    {
        let owner_model = runtime
            .executor_route(
                &owner_candidate_id,
                &client_request.resolved_model,
                &key.scope_snapshot(),
                WEBSOCKET_PROTOCOLS,
                false,
            )
            .map(|route| route.source_model)
            .unwrap_or_else(|| client_request.resolved_model.clone());
        match client_request.replay_native_continuation(
            runtime,
            &key.id,
            &owner_candidate_id,
            &owner_model,
        ) {
            Ok(true) => {
                *native_replay_attempted = true;
                tried.clear();
                return GapAction::Continue;
            }
            Ok(false) => {}
            Err(failure) => return GapAction::Fail(failure),
        }
    }
    let candidates = candidate_recovery(
        runtime,
        key,
        &client_request.resolved_model,
        gap.incompatible,
        &client_request.budget,
    );
    let affinity_key = client_request.response_affinity_key.as_deref();
    if client_request.requires_affinity_owner && candidates.owner_lacks_route(affinity_key) {
        return GapAction::Fail(GatewayFailure::continuation_unavailable());
    }
    let may_wait_for_route = last_failure.as_ref().is_none_or(|failure| {
        super::super::super::errors::retryable_recovery_wait(
            failure.status,
            failure.category,
            client_request.has_previous_response_id(),
        )
    });
    if websocket_http_fallback_origin.is_some() || !may_wait_for_route {
        return GapAction::Break;
    }
    if candidates.wait_for_recovery(tried, affinity_key).await {
        return GapAction::Continue;
    }
    if wait_for_candidate_availability {
        if !candidates
            .wait_for_candidate_retry(tried, affinity_key)
            .await
        {
            *retry_window_expired = true;
            return GapAction::Break;
        }
        return GapAction::Continue;
    }
    GapAction::Break
}

fn candidate_recovery<'a>(
    runtime: &'a GatewayRuntime,
    key: &'a AuthenticatedKey,
    model: &'a str,
    exclusions: &'a HashSet<String>,
    budget: &'a SharedRequestBudget,
) -> CandidateRecovery<'a> {
    CandidateRecovery {
        runtime,
        key,
        resolved_model: model,
        protocols: WEBSOCKET_PROTOCOLS,
        operation: RotationOperation::Text,
        exclusions,
        budget,
    }
}
