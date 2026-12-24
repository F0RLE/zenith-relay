use crate::error_codes;
mod compacted;
pub(in crate::gateway) mod gemini;
pub(in crate::gateway) mod interactions;
pub(in crate::gateway) mod messages;
mod replay;

pub(super) use replay::{drop_materialized_previous_response_id, recover_stale_tool_history};

use super::request::{ResponsesToolHistory, has_unpaired_responses_output};
use crate::GatewayRuntime;
use crate::protocol::{NativeReplayOrigin, previous_response_id};
use crate::runtime::{AdmissionRoute, CandidateLease};
use serde_json::Value;

pub(super) const RESPONSE_CONTINUATION_UNAVAILABLE_CODE: &str =
    error_codes::RESPONSE_CONTINUATION_UNAVAILABLE;
pub(super) const RESPONSE_CONTINUATION_UNAVAILABLE_MESSAGE: &str = "response continuation is unavailable; resume with its original owner and context or start a new conversation";

/// Retired worker IDs cannot continue upstream, even with a saved owner binding.
pub(super) fn is_retired_response_id(id: &str) -> bool {
    id.trim().starts_with("resp_relay_app_")
}

/// A continuation's routing requirements, independent of transport and retries.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct ContinuationOwnership {
    pub(super) affinity_key: Option<String>,
    pub(super) requires_owner: bool,
    pub(super) has_unpaired_tool_output: bool,
}

impl ContinuationOwnership {
    pub(super) fn quota_prefers_another_owner(
        &self,
        runtime: &GatewayRuntime,
        route: AdmissionRoute<'_>,
        prompt: Option<&str>,
        budget: &crate::scheduler::rotation::SharedRequestBudget,
    ) -> bool {
        self.affinity_key.as_deref().is_some_and(|affinity_key| {
            runtime.automatic_response_owner_should_yield(route, affinity_key, prompt, budget)
        })
    }

    /// Paired history can move unchanged. Opaque Responses references and
    /// unpaired tool results need validated same-model replay first.
    pub(super) fn release_for_handoff(
        &mut self,
        runtime: &GatewayRuntime,
        local_key_id: &str,
        request: &mut Value,
        model: &str,
        now_ms: u64,
    ) -> bool {
        self.release_with_origin(runtime, local_key_id, request, model, now_ms)
            .is_some()
    }

    pub(super) fn release_with_origin(
        &mut self,
        runtime: &GatewayRuntime,
        local_key_id: &str,
        request: &mut Value,
        model: &str,
        now_ms: u64,
    ) -> Option<NativeReplayOrigin> {
        let has_predecessor = previous_response_id(request).is_some();
        if ["previous_interaction_id", "continuation_token"]
            .into_iter()
            .any(|field| request.get(field).is_some_and(|value| !value.is_null()))
            || (request.get("contents").is_some()
                && !has_predecessor
                && request
                    .get("continuationToken")
                    .is_some_and(|value| !value.is_null()))
        {
            return None;
        }
        let portable =
            !self.requires_owner && !has_predecessor && !has_unpaired_responses_output(request);
        let origin = if portable {
            NativeReplayOrigin::default()
        } else {
            replay::materialize_response_owner_change(
                runtime,
                local_key_id,
                request,
                model,
                now_ms,
            )?
        };
        self.clear_materialized();
        Some(origin)
    }

    pub(super) fn clear_materialized(&mut self) {
        *self = Self::default();
    }

    /// Replayed history can use the original owner without requiring it.
    pub(super) fn retain_materialized_owner(&mut self) {
        self.requires_owner = false;
        self.has_unpaired_tool_output = false;
    }

    pub(super) fn release_failed_preference(&mut self, affinity_hit: bool, lease: &CandidateLease) {
        if affinity_hit && !self.requires_owner && !lease.has_transient_retry() {
            self.affinity_key = None;
        }
    }
}

fn prepare_native_reference(
    runtime: &GatewayRuntime,
    reference: Option<String>,
    now_ms: u64,
) -> Result<ContinuationOwnership, ()> {
    let key = reference
        .map(|id| runtime.response_affinity_key(Some(&id)).ok_or(()))
        .transpose()?;
    let affinity_key = require_known_affinity(runtime, key, now_ms)?;
    Ok(ContinuationOwnership {
        requires_owner: affinity_key.is_some(),
        affinity_key,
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
) -> Result<ContinuationOwnership, ()> {
    if previous_response_id(request).is_some_and(is_retired_response_id) {
        return Err(());
    }
    if compacted::reset_compacted_history(request) {
        return Ok(ContinuationOwnership::default());
    }
    let predecessor_key = connection_affinity_key
        .map(str::to_string)
        .or_else(|| runtime.response_affinity_key(previous_response_id(request)));
    let affinity_key = require_known_affinity(runtime, predecessor_key, now_ms)?;

    let history = ResponsesToolHistory::inspect(request);
    let mut unpaired = history.unpaired_output_ids().peekable();
    let has_unpaired_tool_output = unpaired.peek().is_some();
    let requires_owner = affinity_key.is_some() || has_unpaired_tool_output;
    let affinity_key = match affinity_key {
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
    Ok(ContinuationOwnership {
        requires_owner,
        affinity_key,
        has_unpaired_tool_output,
    })
}

/// Materializes the saved predecessor before releasing its owner. Plaintext
/// replay can change models; tool and encrypted state use the stricter native
/// replay path. Missing, evicted or differently scoped state stays owner-bound.
#[cfg(test)]
mod tests;
