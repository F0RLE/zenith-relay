use crate::{GatewayRuntime, WireApi};
use serde_json::Value;

fn reference(local_key: &str, request: &Value, token: &str) -> Result<String, ()> {
    if token.is_empty() || !request.get("contents").is_some_and(Value::is_array) {
        return Err(());
    }
    // The token stays opaque; bind its owner to the caller, model and exact original contents.
    let digest = crate::json_fingerprint::sha256(&(
        "gemini-continuation",
        local_key,
        request.get("model"),
        request.get("contents"),
        token,
    ))
    .map_err(|_| ())?;
    Ok(format!("gemini-continuation:{}", hex::encode(digest)))
}

pub(in crate::gateway) fn request_reference(
    local_key: &str,
    request: &Value,
) -> Result<Option<String>, ()> {
    request
        .get("continuationToken")
        .filter(|token| !token.is_null())
        .map(|token| reference(local_key, request, token.as_str().ok_or(())?))
        .transpose()
}

pub(in crate::gateway) fn prepare(
    runtime: &GatewayRuntime,
    local_key: &str,
    request: &Value,
    now_ms: u64,
) -> Result<super::ContinuationOwnership, ()> {
    super::prepare_native_reference(runtime, request_reference(local_key, request)?, now_ms)
}

pub(in crate::gateway) fn bind_response(
    runtime: &GatewayRuntime,
    local_key: &str,
    route: &crate::runtime::ExecutorRoute,
    request: &Value,
    response: &Value,
    now_ms: u64,
) {
    if !route.adapter.is_passthrough()
        || route.client_wire_api != WireApi::Gemini
        || crate::protocol::completion::ResponseCompletion::for_protocol(WireApi::Gemini, response)
            != crate::protocol::completion::ResponseCompletion::Incomplete
    {
        return;
    }
    for candidate in response
        .get("candidates")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if candidate["finishReason"] == "CONTINUATION"
            && let Some(token) = candidate.get("continuationToken").and_then(Value::as_str)
            && let Ok(reference) = reference(local_key, request, token)
        {
            runtime.bind_response_route_affinity(Some(&reference), route, now_ms);
        }
    }
}
