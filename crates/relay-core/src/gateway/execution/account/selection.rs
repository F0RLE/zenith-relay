use super::super::request::should_wait_for_candidate_availability;
use super::super::state::{AttemptState, HistoryResetAffinity};
use super::super::{CandidateRecovery, RecoveryWait};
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
    if recovery.release_soft_affinity(&mut continuation.ownership) {
        return AccountSelectionMiss::Continue;
    }
    if has_previous_response_id
        && !continuation.ownership.has_unpaired_tool_output
        && !continuation.repairs.model_switch_reset
        && recovery.owner_lacks_route(continuation.ownership.affinity_key.as_deref())
        && continuation.reset_materialized_history(
            recovery.runtime,
            &recovery.key.id,
            request,
            recovery.resolved_model,
            HistoryResetAffinity::Release,
        )
    {
        return AccountSelectionMiss::Continue;
    }
    let allow_persistent_wait = should_wait_for_candidate_availability(
        wait_for_candidate_availability,
        &retry.last_failure,
        has_preparation_error,
        has_previous_response_id,
    );
    match recovery
        .wait_after_miss(
            &mut retry.tried,
            continuation.ownership.affinity_key.as_deref(),
            allow_persistent_wait,
        )
        .await
    {
        RecoveryWait::Retry => AccountSelectionMiss::Continue,
        wait => AccountSelectionMiss::Stop {
            retry_window_expired: matches!(wait, RecoveryWait::Stopped),
        },
    }
}
