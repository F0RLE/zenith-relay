use super::super::RecoveryWait;
use super::super::state::{AttemptState, HistoryResetAffinity};
use super::prelude::*;
use super::recovery::should_wait_for_candidate_availability;
use crate::gateway::errors::api_error_with_origin;

pub(super) enum SelectionMiss {
    Continue,
    Stop { retry_window_expired: bool },
    AdapterError(AdapterError),
    Respond(Response<Body>),
}

pub(super) struct SelectionMissInput<'a> {
    pub(super) request_id: &'a str,
    pub(super) recovery: CandidateRecovery<'a>,
    pub(super) client_wire_api: WireApi,
    pub(super) stream: bool,
    pub(super) request_json: &'a mut Value,
    pub(super) state: &'a mut AttemptState,
    pub(super) allow_previous_response_reset: bool,
    pub(super) has_previous_response_id: bool,
    pub(super) retry_until_available: bool,
    pub(super) has_compatible_route: bool,
}

pub(super) async fn handle_selection_miss(mut input: SelectionMissInput<'_>) -> SelectionMiss {
    if let Some(error) = crate::gateway::errors::admission_error(input.recovery.budget) {
        return SelectionMiss::Respond(error);
    }
    if input
        .recovery
        .release_soft_affinity(&mut input.state.continuation.ownership)
    {
        return SelectionMiss::Continue;
    }
    // A model change requires plaintext replay. For a scope change, give
    // native replay a chance to retain the original blocks before resetting.
    if reset_pinned_continuation(&mut input, CandidateRecovery::owner_lacks_model) {
        return SelectionMiss::Continue;
    }
    if let Some(step) = replay_pinned_continuation(&mut input) {
        return step;
    }
    if reset_pinned_continuation(&mut input, CandidateRecovery::owner_lacks_route) {
        return SelectionMiss::Continue;
    }
    if let Some(step) = reject_unavailable_pinned_owner(&input) {
        return step;
    }
    let allow_persistent_wait = should_wait_for_candidate_availability(
        input.retry_until_available,
        &input.state.retry.last_failure,
        !input.has_compatible_route
            && (!input.state.retry.preparation_exclusions.is_empty()
                || input.state.retry.last_adapter_error.is_some()),
        input.has_previous_response_id,
    );
    match input
        .recovery
        .wait_after_miss(
            &mut input.state.retry.tried,
            input.state.continuation.ownership.affinity_key.as_deref(),
            allow_persistent_wait,
        )
        .await
    {
        RecoveryWait::Retry => return SelectionMiss::Continue,
        RecoveryWait::Stopped => {
            return SelectionMiss::Stop {
                retry_window_expired: true,
            };
        }
        RecoveryWait::NotWaiting => {}
    }
    if let Some(step) = first_attempt_cooldown(&input) {
        return step;
    }
    stop_without_candidate(&mut input)
}

/// Materialize the pinned turn before selecting another owner.
fn replay_pinned_continuation(input: &mut SelectionMissInput<'_>) -> Option<SelectionMiss> {
    let continuation = &mut input.state.continuation;
    if input.client_wire_api != WireApi::Responses
        || !input.has_previous_response_id
        || !continuation.ownership.requires_owner
        || continuation.repairs.native_replay
    {
        return None;
    }
    let recovery = &input.recovery;
    let now = now_ms();
    let candidate_id = continuation
        .ownership
        .affinity_key
        .as_deref()
        .and_then(|affinity| recovery.runtime.response_affinity_candidate(affinity, now))?;
    match recovery.runtime.materialize_native_with_origin(
        &recovery.key.id,
        &candidate_id,
        input.request_json,
        recovery.resolved_model,
        input.stream,
        now,
    ) {
        Ok(Some((materialized, origin))) => {
            *input.request_json = materialized;
            continuation.repairs.native_replay = true;
            continuation.repairs.siwc_origin = origin;
            continuation.ownership.clear_materialized();
            Some(SelectionMiss::Continue)
        }
        Ok(None) => None,
        Err(error) if error.code() == error_codes::ADAPTER_CONTINUATION_MISMATCH => None,
        Err(error) => Some(SelectionMiss::AdapterError(error)),
    }
}

fn reject_unavailable_pinned_owner(input: &SelectionMissInput<'_>) -> Option<SelectionMiss> {
    let ownership = &input.state.continuation.ownership;
    let unavailable = ownership.requires_owner
        && input
            .recovery
            .owner_lacks_route(ownership.affinity_key.as_deref());
    if !unavailable {
        return None;
    }
    Some(SelectionMiss::Respond(api_error_with_origin(
        StatusCode::CONFLICT,
        RESPONSE_CONTINUATION_UNAVAILABLE_MESSAGE,
        RESPONSE_CONTINUATION_UNAVAILABLE_CODE,
        crate::ErrorOrigin::Relay,
        Some(input.request_id),
    )))
}

fn first_attempt_cooldown(input: &SelectionMissInput<'_>) -> Option<SelectionMiss> {
    if input.state.retry.attempt != 0 {
        return None;
    }
    let recovery = &input.recovery;
    let (retry_at, reason) = recovery.runtime.all_applicable_cooldown(
        recovery.route(
            &input.state.retry.tried,
            input.state.continuation.ownership.affinity_key.as_deref(),
        ),
        now_ms(),
    )?;
    Some(SelectionMiss::Respond(cooldown_error(
        retry_at,
        None,
        reason,
        crate::ErrorOrigin::Relay,
        Some(input.request_id),
    )))
}

fn stop_without_candidate(input: &mut SelectionMissInput<'_>) -> SelectionMiss {
    if input.state.retry.last_failure.is_none()
        && let Some(error) = input.state.retry.last_adapter_error.take()
    {
        return SelectionMiss::AdapterError(error);
    }
    SelectionMiss::Stop {
        retry_window_expired: input.state.retry.window_expired,
    }
}

fn reset_pinned_continuation<'a>(
    input: &mut SelectionMissInput<'a>,
    owner_lacks_support: impl FnOnce(&CandidateRecovery<'a>, Option<&str>) -> bool,
) -> bool {
    let continuation = &mut input.state.continuation;
    if input.client_wire_api != WireApi::Responses
        || !input.allow_previous_response_reset
        || !input.has_previous_response_id
        || !continuation.ownership.requires_owner
        || continuation.ownership.has_unpaired_tool_output
        || continuation.repairs.model_switch_reset
    {
        return false;
    }
    let recovery = &input.recovery;
    owner_lacks_support(recovery, continuation.ownership.affinity_key.as_deref())
        && continuation.reset_materialized_history(
            recovery.runtime,
            &recovery.key.id,
            input.request_json,
            recovery.resolved_model,
            HistoryResetAffinity::Release,
        )
}
