use super::super::prelude::*;
use super::super::recovery::replay_native_on_selected_route;
use super::{CollectedRejection, FailureStep};

pub(super) enum Repair {
    Identifiers,
    History,
    ModelSwitch,
}

pub(super) fn try_repair(
    rejection: &mut CollectedRejection<'_>,
) -> Result<Option<Repair>, AdapterError> {
    let failure = rejection.failure;
    let carry = &mut rejection.carry;
    if failure.execution.certainty != ExecutionCertainty::NotSent
        || carry.client_wire_api != WireApi::Responses
    {
        return Ok(None);
    }
    let continuation = &mut carry.state.continuation;
    let request = &mut *carry.request;
    let bytes = rejection.bytes.as_slice();
    let status = rejection.status;
    let runtime = rejection.runtime;
    let local_key_id = rejection.local_key_id;
    let route = rejection.route;
    if carry.adapter_is_passthrough
        && (continuation.repairs.repair_legacy_tool_links(
            request,
            || status.is_client_error() && responses_tool_call_links_rejected(bytes),
            &mut continuation.has_unpaired_tool_output,
            &mut continuation.requires_affinity_owner,
        ) || continuation.repairs.repair_item_ids(request, bytes))
    {
        return Ok(Some(Repair::Identifiers));
    }
    if carry.has_previous_response_id {
        let replay_needed = carry.adapter_is_passthrough
            && !continuation.repairs.native_replay
            && (previous_response_requires_websocket(bytes)
                || (status == StatusCode::BAD_REQUEST
                    && contains_tool_call_output(request)
                    && responses_function_call_output_has_invalid_call_id(bytes)));
        let replayed = replay_needed
            && replay_native_on_selected_route(
                runtime,
                local_key_id,
                request,
                route,
                carry.stream,
                &mut continuation.repairs.native_replay,
            )?;
        if replayed
            || continuation.repairs.recover_stale_tool_history(
                runtime,
                local_key_id,
                request,
                carry.resolved_model,
                bytes,
                HistoryStream::FromRequest,
            )
        {
            continuation.clear_materialized();
            return Ok(Some(Repair::History));
        }
    }
    if carry.allow_previous_response_reset
        && !continuation.repairs.model_switch_reset
        && reset_materialized_continuation(
            &mut ContinuationReset {
                attempted: &mut continuation.repairs.model_switch_reset,
                response_affinity_key: &mut continuation.response_affinity_key,
                requires_affinity_owner: &mut continuation.requires_affinity_owner,
            },
            recoverable_response_model_switch(
                status,
                failure.category,
                carry.has_previous_response_id,
                continuation.has_unpaired_tool_output,
                bytes,
            ),
            runtime,
            local_key_id,
            request,
            carry.resolved_model,
        )
    {
        return Ok(Some(Repair::ModelSwitch));
    }
    // An explicit account rejection permits one cleanup retry. Compaction
    // blocks this repair; visible summaries remain.
    if route.account_id.is_some()
        && failure.category == error_codes::UPSTREAM_ENCRYPTED_CONTENT_INVALID
        && continuation
            .repairs
            .repair_encrypted_context(request, bytes)
    {
        bind_encrypted_context_repair_owner(
            &mut continuation.repairs,
            &mut continuation.response_affinity_key,
            &mut continuation.requires_affinity_owner,
            runtime,
            rejection.request_id,
            &route.candidate_id,
        );
        return Ok(Some(Repair::History));
    }
    Ok(None)
}

pub(super) fn settle_repair(rejection: CollectedRejection<'_>, repair: Repair) -> FailureStep {
    let CollectedRejection {
        runtime,
        lease,
        carry,
        event,
        failure,
        ..
    } = rejection;
    let retry = &mut carry.state.retry;
    match repair {
        Repair::Identifiers => {
            settle_repaired_candidate(&mut retry.tried, lease);
            emit_repair(runtime, event);
        }
        Repair::History | Repair::ModelSwitch => {
            emit_repair(runtime, event);
            retry.remember_failure(failure, carry.selected_error_origin);
            if matches!(repair, Repair::History) {
                settle_repaired_candidate(&mut retry.tried, lease);
            } else {
                lease.settle_rotation_repair(now_ms());
            }
        }
    }
    FailureStep::Continue
}
