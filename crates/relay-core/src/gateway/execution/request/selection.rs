use super::super::state::AttemptState;
use super::prelude::*;
use super::recovery::should_wait_for_candidate_availability;

pub(super) enum SelectionMiss {
    Continue,
    Stop { retry_window_expired: bool },
    AdapterError(AdapterError),
    Respond(Response<Body>),
}

pub(super) struct SelectionMissInput<'a> {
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
    if input.recovery.release_soft_affinity(
        input.state.continuation.requires_affinity_owner,
        &mut input.state.continuation.response_affinity_key,
    ) {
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
    if input
        .recovery
        .wait_for_recovery(
            &mut input.state.retry.tried,
            input.state.continuation.response_affinity_key.as_deref(),
        )
        .await
    {
        return SelectionMiss::Continue;
    }
    if let Some(step) = wait_for_candidate_availability(&mut input).await {
        return step;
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
        || !continuation.requires_affinity_owner
        || continuation.repairs.native_replay
    {
        return None;
    }
    let recovery = &input.recovery;
    let now = now_ms();
    let candidate_id = continuation
        .response_affinity_key
        .as_deref()
        .and_then(|affinity| recovery.runtime.response_affinity_candidate(affinity, now))?;
    match recovery.runtime.materialize_native_responses_request(
        &recovery.key.id,
        &candidate_id,
        input.request_json,
        recovery.resolved_model,
        input.stream,
        now,
    ) {
        Ok(Some(materialized)) => {
            *input.request_json = materialized;
            continuation.repairs.native_replay = true;
            continuation.clear_materialized();
            Some(SelectionMiss::Continue)
        }
        Ok(None) => None,
        Err(error) if error.code() == error_codes::ADAPTER_CONTINUATION_MISMATCH => None,
        Err(error) => Some(SelectionMiss::AdapterError(error)),
    }
}

fn reject_unavailable_pinned_owner(input: &SelectionMissInput<'_>) -> Option<SelectionMiss> {
    let continuation = &input.state.continuation;
    let unavailable = continuation.requires_affinity_owner
        && input
            .recovery
            .owner_lacks_route(continuation.response_affinity_key.as_deref());
    if !unavailable {
        return None;
    }
    Some(SelectionMiss::Respond(api_error(
        StatusCode::CONFLICT,
        RESPONSE_CONTINUATION_UNAVAILABLE_MESSAGE,
        RESPONSE_CONTINUATION_UNAVAILABLE_CODE,
    )))
}

async fn wait_for_candidate_availability(
    input: &mut SelectionMissInput<'_>,
) -> Option<SelectionMiss> {
    if !should_wait_for_candidate_availability(
        input.retry_until_available,
        &input.state.retry.last_failure,
        !input.has_compatible_route
            && (!input.state.retry.preparation_exclusions.is_empty()
                || input.state.retry.last_adapter_error.is_some()),
        input.has_previous_response_id,
    ) {
        return None;
    }
    if !input
        .recovery
        .wait_for_candidate_retry(
            &mut input.state.retry.tried,
            input.state.continuation.response_affinity_key.as_deref(),
        )
        .await
    {
        return Some(SelectionMiss::Stop {
            retry_window_expired: true,
        });
    }
    Some(SelectionMiss::Continue)
}

fn first_attempt_cooldown(input: &SelectionMissInput<'_>) -> Option<SelectionMiss> {
    if input.state.retry.attempt != 0 {
        return None;
    }
    let recovery = &input.recovery;
    let (retry_at, reason) = recovery.runtime.all_applicable_cooldown(
        recovery.route(
            &input.state.retry.tried,
            input.state.continuation.response_affinity_key.as_deref(),
        ),
        now_ms(),
    )?;
    Some(SelectionMiss::Respond(cooldown_error(
        retry_at,
        None,
        reason.is_rate_limit(),
        crate::ErrorOrigin::Relay,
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
        || !continuation.requires_affinity_owner
        || continuation.has_unpaired_tool_output
        || continuation.repairs.model_switch_reset
    {
        return false;
    }
    let recovery = &input.recovery;
    let eligible = owner_lacks_support(recovery, continuation.response_affinity_key.as_deref());
    reset_materialized_continuation(
        &mut ContinuationReset {
            attempted: &mut continuation.repairs.model_switch_reset,
            response_affinity_key: &mut continuation.response_affinity_key,
            requires_affinity_owner: &mut continuation.requires_affinity_owner,
        },
        eligible,
        recovery.runtime,
        &recovery.key.id,
        input.request_json,
        recovery.resolved_model,
    )
}
