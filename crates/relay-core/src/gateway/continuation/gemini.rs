use crate::{GatewayRuntime, WireApi};
use serde_json::Value;

/// The transport and the next turn's output budget can change. Instructions,
/// tools, safety settings and the rest of the context must not. Hash selected
/// fields without copying or reordering the forwarded history.
pub(in crate::gateway) fn context_digest(request: &Value) -> Option<([u8; 32], [u8; 32])> {
    let fields = request.as_object()?;
    let context =
        crate::json_fingerprint::canonical_fields_sha256(fields.iter().filter(|(name, _)| {
            !matches!(
                name.as_str(),
                "continuationToken" | "generationConfig" | "stream" | "model"
            )
        }))
        .ok()?;
    let config = match fields.get("generationConfig") {
        Some(value) => Some(value.as_object()?),
        None => None,
    };
    let config = crate::json_fingerprint::canonical_fields_sha256(
        config
            .into_iter()
            .flatten()
            .filter(|(name, _)| name.as_str() != "maxOutputTokens"),
    )
    .ok()?;
    Some((context, config))
}

fn reference(local_key: &str, request: &Value, token: &str) -> Result<String, ()> {
    if local_key.trim().is_empty()
        || token.trim().is_empty()
        || !request.get("contents").is_some_and(Value::is_array)
    {
        return Err(());
    }
    let model = request["model"]
        .as_str()
        .filter(|m| !m.trim().is_empty())
        .ok_or(())?;
    let digest = crate::json_fingerprint::sha256(&(
        "gemini-continuation-v2",
        local_key,
        model,
        context_digest(request).ok_or(())?,
        token,
    ))
    .map_err(|_| ())?;
    Ok(format!("gemini-continuation:{}", hex::encode(digest)))
}

pub(crate) fn request_reference(local_key: &str, request: &Value) -> Result<Option<String>, ()> {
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
