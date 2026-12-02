use crate::gateway::request::{
    apply_account_prompt_cache_key, validate_responses_lite_parallel_tool_calls,
};
use crate::runtime::{AccountTransport, ExecutorRoute};
use crate::{AdapterError, WireApi};
use axum::http::HeaderValue;
use serde_json::Value;

#[cfg(test)]
mod tests;

pub(super) fn responses_lite_header(
    route: &ExecutorRoute,
    request: &Value,
    client_header: Option<&HeaderValue>,
) -> Result<Option<HeaderValue>, &'static str> {
    let Some(header) = client_header.filter(|_| route.client_wire_api == WireApi::Responses) else {
        return Ok(None);
    };
    let native = match route.account_transport {
        AccountTransport::NativeResponses => true,
        AccountTransport::ExcelBasisPoints => false,
        AccountTransport::Siwc => return Ok(None),
    };
    let fields = request
        .as_object()
        .ok_or("request body must be a JSON object")?;
    // BPS reads the Lite tool catalog without using native Lite transport.
    // A Lite marker also cannot impose serial calls on an API source.
    validate_responses_lite_parallel_tool_calls(
        fields.get("parallel_tool_calls"),
        native && route.account_id.is_some(),
    )?;
    Ok(native.then(|| header.clone()))
}

pub(super) fn prepare_siwc_body(
    body: &mut Value,
    local_key_id: &str,
    model: &str,
    client_context_id: Option<&str>,
) -> Result<Option<bool>, AdapterError> {
    let limit_omitted = crate::providers::chatgpt::prepare_siwc_request(body)?;
    apply_account_prompt_cache_key(
        body.as_object_mut().expect("validated SIWC request"),
        local_key_id,
        model,
        client_context_id,
    );
    Ok(limit_omitted.then_some(true))
}
