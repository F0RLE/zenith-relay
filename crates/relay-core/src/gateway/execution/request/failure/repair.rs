use super::super::super::state::HistoryResetAffinity;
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
        && continuation.repair_http_identifiers(request, bytes, status.is_client_error())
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
            continuation.ownership.clear_materialized();
            return Ok(Some(Repair::History));
        }
    }
    if carry.allow_previous_response_reset
        && !continuation.repairs.model_switch_reset
        && recoverable_response_model_switch(
            status,
            failure.category,
            carry.has_previous_response_id,
            continuation.ownership.has_unpaired_tool_output,
            bytes,
        )
        && continuation.reset_materialized_history(
            runtime,
            local_key_id,
            request,
            carry.resolved_model,
            HistoryResetAffinity::Release,
        )
    {
        return Ok(Some(Repair::ModelSwitch));
    }
    if route.account_id.is_some()
        && continuation.repair_encrypted_history(
            runtime,
            rejection.request_id,
            &route.candidate_id,
            request,
            failure.category,
            bytes,
        )
    {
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
