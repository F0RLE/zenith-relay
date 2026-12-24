//! Native Interactions IDs remain bound to their caller and exact source route.
use crate::{GatewayRuntime, WireApi};
use serde_json::Value;

use crate::protocol::completion::ResponseCompletion;
use crate::protocol::interactions::{
    completion, reference, resource, resumable_checkpoint_id, resume_reference,
};

pub(in crate::gateway) fn prepare(
    runtime: &GatewayRuntime,
    local_key: &str,
    request: &Value,
    now_ms: u64,
) -> Result<super::ContinuationOwnership, ()> {
    let resume = resume_reference(local_key, request)?;
    let previous = crate::protocol::interactions::previous_id(request)
        .map_err(|_| ())?
        .map(|id| reference(local_key, id))
        .transpose()?;
    let previous = super::prepare_native_reference(runtime, previous, now_ms)?;
    match resume {
        Some(resume) => super::prepare_native_reference(runtime, Some(resume), now_ms),
        None => Ok(previous),
    }
}

pub(in crate::gateway) fn bind_response(
    runtime: &GatewayRuntime,
    local_key: &str,
    route: &crate::runtime::ExecutorRoute,
    store: bool,
    response: &Value,
    now_ms: u64,
) {
    if route.client_wire_api != WireApi::GeminiInteractions || !route.adapter.is_passthrough() {
        return;
    }
    let interaction = resource(response);
    // A checkpoint can resume decoding even if no terminal arrives.
    let checkpoint = resumable_checkpoint_id(response);
    let outcome = completion(response);
    let mut resumable = false;
    if (checkpoint.is_some()
        || outcome == ResponseCompletion::Incomplete
            && matches!(
                interaction["status"].as_str(),
                Some("requires_continuation" | "incomplete")
            ))
        && let Ok(Some(reference)) = resume_reference(local_key, interaction)
    {
        runtime.bind_response_route_affinity(Some(&reference), route, now_ms);
        resumable = true;
    }
    // Stored long-decode hops resume with both their ID and their token.
    if store
        && (outcome == ResponseCompletion::Completed || resumable)
        && let Some(id) = checkpoint.or_else(|| interaction["id"].as_str())
        && let Ok(reference) = reference(local_key, id)
    {
        runtime.bind_response_route_affinity(Some(&reference), route, now_ms);
    }
}
