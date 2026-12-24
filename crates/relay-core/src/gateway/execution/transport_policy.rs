use crate::gateway::request::{
    apply_account_prompt_cache_key, validate_responses_lite_parallel_tool_calls,
};
use crate::protocol::BridgedCompaction;
use crate::runtime::{AccountTransport, ExecutorRoute};
use crate::scheduler::rotation::SharedRequestBudget;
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
    route: &mut ExecutorRoute,
    local_key_id: &str,
    model: &str,
    summary_budget: Option<&SharedRequestBudget>,
) -> Result<Option<bool>, AdapterError> {
    let summary = if let Some(budget) = summary_budget {
        let instruction = body["input"]
            .as_array_mut()
            .and_then(Vec::pop)
            .ok_or_else(AdapterError::invalid_request)?;
        route.cache_context_relay_prefix =
            0..super::basis_points::discovery::native::prepare_summary_prefix(body, budget);
        let has_tools = |container: &Value| {
            container["tools"]
                .as_array()
                .is_some_and(|tools| !tools.is_empty())
        };
        if has_tools(body)
            || body["input"].as_array().is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item["type"] == "additional_tools" && has_tools(item))
            })
        {
            // Responses' `none` disables all tool calls, including declarations
            // in input. Their definitions still belong to the cache prefix.
            body["tool_choice"] = Value::String("none".into());
        } else {
            body.as_object_mut().unwrap().remove("tool_choice");
        }
        Some(instruction)
    } else {
        None
    };
    let prepared = crate::providers::chatgpt::prepare_siwc_request(body)?;
    if summary.is_none() && route.client_wire_api == WireApi::Responses {
        route.attempt.siwc_tool_turn = prepared.tool_turn;
    }
    if let Some(instruction) = summary {
        body["input"].as_array_mut().unwrap().push(instruction);
    }
    apply_account_prompt_cache_key(
        body.as_object_mut().expect("validated SIWC request"),
        local_key_id,
        model,
        route.attempt.client_context_id.as_deref(),
    );
    Ok(prepared.limit_omitted.then_some(true))
}

pub(super) fn prepare_siwc_compaction(body: &Value) -> Result<BridgedCompaction, AdapterError> {
    let prepared = if body
        .get("tools")
        .is_none_or(|tools| crate::providers::chatgpt::validate_siwc_tools(tools).is_ok())
        && body
            .get("parallel_tool_calls")
            .is_none_or(Value::is_boolean)
    {
        crate::protocol::prepare_compaction_with_tool_declarations(body)
    } else {
        crate::protocol::prepare_bridged_compaction(body)
    }?;
    if prepared.summarize()
        && prepared.request(body)["input"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|item| {
                item["type"] == "configuration_update"
                    && item.as_object().is_some_and(|update| {
                        update.keys().any(|key| {
                            !matches!(key.as_str(), "type" | "id" | "reasoning" | "text")
                        })
                    })
            })
    {
        // Keep documented reasoning/text updates. Unknown updates cannot be
        // assumed to leave the summary's tool restriction in effect.
        return Err(AdapterError::siwc_parameter_unsupported_for(
            "input.configuration_update",
        ));
    }
    Ok(prepared)
}
