use super::super::request::should_wait_for_candidate_availability;
use super::super::state::AttemptState;
use super::super::{CandidateRecovery, ContinuationReset, reset_materialized_continuation};
use axum::body::Body;
use axum::http::Response;
use serde_json::Value;

pub(super) enum AccountSelectionMiss {
    Continue,
    Stop { retry_window_expired: bool },
    Respond(Response<Body>),
}

pub(super) struct AccountSelectionMissInput<'a> {
    pub(super) request: &'a mut Value,
    pub(super) state: &'a mut AttemptState,
    pub(super) has_previous_response_id: bool,
    pub(super) recovery: CandidateRecovery<'a>,
    pub(super) has_preparation_error: bool,
    pub(super) wait_for_candidate_availability: bool,
}

pub(super) async fn handle_account_selection_miss(
    input: AccountSelectionMissInput<'_>,
) -> AccountSelectionMiss {
    let AccountSelectionMissInput {
        request,
        state,
        has_previous_response_id,
        recovery,
        has_preparation_error,
        wait_for_candidate_availability,
    } = input;
    let AttemptState {
        retry,
        continuation,
    } = state;
    if let Some(error) = crate::gateway::errors::admission_error(recovery.budget) {
        return AccountSelectionMiss::Respond(error);
    }
    if recovery.release_soft_affinity(
        continuation.requires_affinity_owner,
        &mut continuation.response_affinity_key,
    ) {
        return AccountSelectionMiss::Continue;
    }
    if has_previous_response_id
        && !continuation.has_unpaired_tool_output
        && !continuation.repairs.model_switch_reset
        && recovery.owner_lacks_route(continuation.response_affinity_key.as_deref())
        && reset_materialized_continuation(
            &mut ContinuationReset {
                attempted: &mut continuation.repairs.model_switch_reset,
                response_affinity_key: &mut continuation.response_affinity_key,
                requires_affinity_owner: &mut continuation.requires_affinity_owner,
            },
            true,
            recovery.runtime,
            &recovery.key.id,
            request,
            recovery.resolved_model,
        )
    {
        return AccountSelectionMiss::Continue;
    }
    let affinity_key = continuation.response_affinity_key.as_deref();
    if recovery
        .wait_for_recovery(&mut retry.tried, affinity_key)
        .await
    {
        return AccountSelectionMiss::Continue;
    }
    if should_wait_for_candidate_availability(
        wait_for_candidate_availability,
        &retry.last_failure,
        has_preparation_error,
        has_previous_response_id,
    ) {
        if !recovery
            .wait_for_candidate_retry(&mut retry.tried, affinity_key)
            .await
        {
            return AccountSelectionMiss::Stop {
                retry_window_expired: true,
            };
        }
        return AccountSelectionMiss::Continue;
    }
    AccountSelectionMiss::Stop {
        retry_window_expired: false,
    }
}
