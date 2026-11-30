use crate::error_codes;
mod compacted;
pub(in crate::gateway) mod gemini;
pub(in crate::gateway) mod interactions;
pub(in crate::gateway) mod messages;
mod replay;

pub(super) use replay::{drop_materialized_previous_response_id, recover_stale_tool_history};

use super::request::{ResponsesToolHistory, has_unpaired_responses_output};
use crate::GatewayRuntime;
use crate::protocol::previous_response_id;
use serde_json::Value;

pub(super) const RESPONSE_CONTINUATION_UNAVAILABLE_CODE: &str =
    error_codes::RESPONSE_CONTINUATION_UNAVAILABLE;
pub(super) const RESPONSE_CONTINUATION_UNAVAILABLE_MESSAGE: &str = "response continuation is unavailable; resume with its original owner and context or start a new conversation";

/// A paired tool history already carries its call and result, so its saved
/// route is only a warm-cache preference. It needs no predecessor replay to
/// yield to a healthier quota. Opaque references and unpaired results still
/// require validated local replay before their owner can be released. Use the
/// native same-model replay here, not the plaintext-only model-switch repair.
pub(super) fn prepare_response_owner_change(
    runtime: &GatewayRuntime,
    local_key_id: &str,
    request: &mut Value,
    model: &str,
    requires_affinity_owner: bool,
    now_ms: u64,
) -> bool {
    if ["previous_interaction_id", "continuation_token"]
        .into_iter()
        .any(|field| request.get(field).is_some_and(|value| !value.is_null()))
    {
        return false;
    }
    if request.get("contents").is_some()
        && previous_response_id(request).is_none()
        && request
            .get("continuationToken")
            .is_some_and(|value| !value.is_null())
    {
        return false;
    }
    if !requires_affinity_owner
        && previous_response_id(request).is_none()
        && !has_unpaired_responses_output(request)
    {
        return true;
    }
    replay::materialize_response_owner_change(runtime, local_key_id, request, model, now_ms)
}

/// Drops the opaque continuation binding after its history has been materialized.
///
/// Retry bookkeeping stays with the caller. Account-only execution does not
/// settle a rotation repair on the same paths as an ordinary request.
pub(super) fn clear_materialized_continuation(
    response_affinity_key: &mut Option<String>,
    requires_affinity_owner: &mut bool,
    has_unpaired_tool_output: &mut bool,
) {
    *response_affinity_key = None;
    *requires_affinity_owner = false;
    *has_unpaired_tool_output = false;
}

/// Drops the opaque continuation requirement after replay while retaining the
/// saved owner binding for one same-provider repair attempt.
pub(super) fn retain_materialized_continuation_owner(
    requires_affinity_owner: &mut bool,
    has_unpaired_tool_output: &mut bool,
) {
    *requires_affinity_owner = false;
    *has_unpaired_tool_output = false;
}

/// Shared ownership facts for HTTP, WebSocket, and account-only execution.
#[derive(Debug, Default, Eq, PartialEq)]
pub(super) struct ContinuationState {
    pub(super) response_affinity_key: Option<String>,
    pub(super) requires_affinity_owner: bool,
    pub(super) has_unpaired_tool_output: bool,
}

fn prepare_native_reference(
    runtime: &GatewayRuntime,
    reference: Option<String>,
    now_ms: u64,
) -> Result<ContinuationState, ()> {
    let key = reference
        .map(|id| runtime.response_affinity_key(Some(&id)).ok_or(()))
        .transpose()?;
    let response_affinity_key = require_known_affinity(runtime, key, now_ms)?;
    Ok(ContinuationState {
        requires_affinity_owner: response_affinity_key.is_some(),
        response_affinity_key,
        ..Default::default()
    })
}

fn require_known_affinity(
    runtime: &GatewayRuntime,
    key: Option<String>,
    now_ms: u64,
) -> Result<Option<String>, ()> {
    if key
        .as_deref()
        .is_some_and(|key| !runtime.has_response_affinity_binding(key, now_ms))
    {
        return Err(());
    }
    Ok(key)
}

/// Classifies an incoming Responses continuation before candidate selection.
///
/// An opaque ID created outside this Relay instance has no known owner. It
/// must never be forwarded to an arbitrary candidate. The shape of incoming
/// messages cannot establish that the client included all earlier context.
pub(super) fn prepare_response_continuation(
    runtime: &GatewayRuntime,
    local_key_id: &str,
    request: &mut Value,
    now_ms: u64,
    connection_affinity_key: Option<&str>,
) -> Result<ContinuationState, ()> {
    if compacted::reset_compacted_history(request) {
        return Ok(ContinuationState::default());
    }
    let predecessor_key = connection_affinity_key
        .map(str::to_string)
        .or_else(|| runtime.response_affinity_key(previous_response_id(request)));
    let response_affinity_key = require_known_affinity(runtime, predecessor_key, now_ms)?;

    let history = ResponsesToolHistory::inspect(request);
    let mut unpaired = history.unpaired_output_ids().peekable();
    let has_unpaired_tool_output = unpaired.peek().is_some();
    let requires_affinity_owner = response_affinity_key.is_some() || has_unpaired_tool_output;
    let response_affinity_key = match response_affinity_key {
        // The predecessor owns the turn. Result hints cannot override it.
        Some(key) => Some(key),
        None if has_unpaired_tool_output => {
            let mut owner = None;
            // Every unpaired output must resolve to the same known candidate.
            for call_id in unpaired {
                let affinity_key = runtime
                    .tool_call_affinity_key(local_key_id, call_id)
                    .ok_or(())?;
                let candidate = runtime
                    .response_affinity_candidate(&affinity_key, now_ms)
                    .ok_or(())?;
                if owner.as_ref().is_some_and(|(_, owner)| owner != &candidate) {
                    return Err(());
                }
                owner = Some((affinity_key, candidate));
            }
            owner.map(|(affinity_key, _)| affinity_key)
        }
        // Paired history can keep the route warm without pinning it.
        None => history.output_ids().find_map(|call_id| {
            let affinity_key = runtime.tool_call_affinity_key(local_key_id, call_id)?;
            runtime
                .has_response_affinity_binding(&affinity_key, now_ms)
                .then_some(affinity_key)
        }),
    };
    Ok(ContinuationState {
        requires_affinity_owner,
        response_affinity_key,
        has_unpaired_tool_output,
    })
}

/// Materializes the saved predecessor before releasing its owner. Plaintext
/// replay can change models; tool and encrypted state use the stricter native
/// replay path. Missing, evicted or differently scoped state stays owner-bound.
#[cfg(test)]
mod tests;
