use super::*;
use serde_json::json;

pub(super) fn timestamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub(super) fn predecessor(request: &Value) -> AdapterResult<Option<&str>> {
    crate::protocol::interactions::previous_id(request)
        .map_err(|_| AdapterError::invalid_request().with_parameter("previous_interaction_id"))
}

pub(super) fn call(item: &Value) -> AdapterResult<Block> {
    Ok(Block::ToolCall {
        id: required_text(item, "id")?.into(),
        name: required_text(item, "name")?.into(),
        arguments: item
            .get("arguments")
            .filter(|v| v.is_object())
            .ok_or_else(AdapterError::invalid_request)?
            .to_string(),
    })
}

pub(super) fn text(item: &Value) -> AdapterResult<&str> {
    checked(item, &["type", "text", "annotations"])?;
    if item["type"] != "text"
        || item
            .get("annotations")
            .is_some_and(|v| !v.is_null() && !v.as_array().is_some_and(Vec::is_empty))
    {
        return Err(AdapterError::parameter_unsupported_for("content.type"));
    }
    item["text"]
        .as_str()
        .ok_or_else(AdapterError::invalid_request)
}

pub(super) fn summary(item: &Value) -> AdapterResult<Vec<Block>> {
    match item.get("summary") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(value) => value
            .as_array()
            .ok_or_else(AdapterError::invalid_request)?
            .iter()
            .map(|part| text(part).map(|text| Block::Reasoning(text.into())))
            .collect(),
    }
}

pub(super) fn output_step(item: &Value) -> AdapterResult<Vec<Block>> {
    let invalid = || AdapterError::upstream_response_invalid().with_parameter("interaction.steps");
    match item["type"].as_str() {
        Some("model_output") => {
            checked(item, &["type", "content"]).map_err(|_| invalid())?;
            if item["content"].is_null() {
                return Ok(Vec::new());
            }
            item["content"]
                .as_array()
                .ok_or_else(invalid)?
                .iter()
                .map(|part| {
                    text(part)
                        .map(|text| Block::Text(text.into()))
                        .map_err(|_| invalid())
                })
                .collect()
        }
        Some("text") => Ok(vec![Block::Text(text(item).map_err(|_| invalid())?.into())]),
        Some("thought") => {
            checked(item, &["type", "summary", "signature"]).map_err(|_| invalid())?;
            if item
                .get("signature")
                .is_some_and(|v| !v.is_null() && !v.is_string())
            {
                return Err(invalid());
            }
            summary(item).map_err(|_| invalid())
        }
        Some("function_call") => {
            checked(item, &["type", "id", "name", "arguments", "signature"])
                .map_err(|_| invalid())?;
            if item
                .get("signature")
                .is_some_and(|v| !v.is_null() && !v.is_string())
            {
                return Err(invalid());
            }
            Ok(vec![call(item).map_err(|_| invalid())?])
        }
        _ => Err(invalid()),
    }
}

pub(super) fn output_finish(status: &Value, blocks: &[Block]) -> AdapterResult<Finish> {
    let calls = blocks
        .iter()
        .any(|block| matches!(block, Block::ToolCall { .. }));
    match (status.as_str(), calls) {
        (Some("completed"), false) => Ok(Finish::Stop),
        (Some("requires_action"), true) => Ok(Finish::Tools),
        (Some("incomplete"), _) => Ok(Finish::Length),
        (Some("requires_continuation"), _) => Err(AdapterError::upstream_response_invalid()
            .with_parameter("interaction.continuation_token")),
        _ => Err(AdapterError::upstream_response_invalid().with_parameter("interaction.status")),
    }
}

pub(super) fn step(block: &Block) -> AdapterResult<Value> {
    Ok(match block {
        Block::Text(text) | Block::Refusal(text) => {
            json!({"type":"model_output","content":[{"type":"text","text":text}]})
        }
        Block::Reasoning(text) => json!({"type":"thought","summary":[{"type":"text","text":text}]}),
        Block::ToolCall {
            id,
            name,
            arguments,
        } => {
            let args = arguments_object(arguments)?;
            json!({"type":"function_call","id":id,"name":name,"arguments":args})
        }
        _ => {
            return Err(
                AdapterError::upstream_response_invalid().with_parameter("interaction.steps")
            );
        }
    })
}

pub(super) fn replay_step(item: &Value) -> Value {
    if item["type"] == "text" {
        json!({"type":"model_output","content":[item]})
    } else {
        item.clone()
    }
}

/// Compare optional wire fields without changing the snapshot used for replay.
pub(super) fn comparable_step(item: &Value) -> Value {
    let mut step = replay_step(item);
    let Some(fields) = step.as_object_mut() else {
        return step;
    };
    if fields
        .get("signature")
        .is_some_and(|value| value.is_null() || value == "")
    {
        fields.remove("signature");
    }
    for name in ["content", "summary"] {
        if fields
            .get(name)
            .is_some_and(|v| v.is_null() || v.as_array().is_some_and(Vec::is_empty))
        {
            fields.remove(name);
        }
        if let Some(parts) = fields.get_mut(name).and_then(Value::as_array_mut) {
            for part in parts.iter_mut().filter_map(Value::as_object_mut) {
                if part
                    .get("annotations")
                    .is_some_and(|v| v.is_null() || v.as_array().is_some_and(Vec::is_empty))
                {
                    part.remove("annotations");
                }
            }
        }
    }
    step
}

pub(super) fn arguments_object(arguments: &str) -> AdapterResult<Value> {
    serde_json::from_str::<Value>(arguments)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| AdapterError::upstream_response_invalid().with_parameter("arguments"))
}

pub(super) fn status(finish: Finish) -> &'static str {
    match finish {
        Finish::Tools => "requires_action",
        Finish::Length | Finish::Filter => "incomplete",
        Finish::Stop | Finish::Refusal => "completed",
    }
}

pub(super) fn response(
    response: &Response,
    model: &str,
    display: Option<ReasoningDisplay>,
) -> AdapterResult<Value> {
    let steps = response
        .blocks
        .iter()
        .filter(|block| {
            display != Some(ReasoningDisplay::Omitted) || !matches!(block, Block::Reasoning(_))
        })
        .map(step)
        .collect::<AdapterResult<Vec<_>>>()?;
    Ok(json!({
        "id":response.id,
        "object":"interaction",
        "model":model,
        "status":status(response.finish),
        "steps":steps,
        "usage":super::response::usage_value(WireApi::GeminiInteractions, &response.usage),
    }))
}
