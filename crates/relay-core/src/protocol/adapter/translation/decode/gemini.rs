use super::super::{
    AdapterError, AdapterResult, Message, OutputFormat, Reasoning, ReasoningDisplay, Request, Role,
    ToolChoice, checked, optional_bool, optional_u64, required_text,
};
use crate::WireApi;
use serde_json::Value;

pub(super) fn decode(request_body: &Value) -> AdapterResult<Request> {
    for parameter in ["cachedContent", "continuationToken"] {
        if request_body
            .get(parameter)
            .is_some_and(|value| !value.is_null())
        {
            return Err(AdapterError::parameter_unsupported_for(parameter));
        }
    }
    checked(
        request_body,
        &[
            "model",
            "stream",
            "contents",
            "systemInstruction",
            "tools",
            "toolConfig",
            "generationConfig",
        ],
    )?;
    let mut decoded_request = Request::default();
    if let Some(system) = request_body.get("systemInstruction") {
        checked(system, &["role", "parts"])?;
        decoded_request.messages.push(Message {
            role: Role::System,
            blocks: super::content::text_blocks(
                system
                    .get("parts")
                    .ok_or_else(AdapterError::invalid_request)?,
                WireApi::Gemini,
            )?,
        });
    }
    for content in request_body
        .get("contents")
        .and_then(Value::as_array)
        .ok_or_else(AdapterError::invalid_request)?
    {
        checked(content, &["role", "parts"])?;
        decoded_request.messages.push(Message {
            role: super::content::role(content, WireApi::Gemini)?,
            blocks: super::content::text_blocks(
                content
                    .get("parts")
                    .ok_or_else(AdapterError::invalid_request)?,
                WireApi::Gemini,
            )?,
        });
    }
    decoded_request.tools = super::content::tools(request_body.get("tools"), WireApi::Gemini)?;
    decoded_request.tool_choice = tool_choice(request_body)?;
    if let Some(generation_config) = request_body
        .get("generationConfig")
        .filter(|generation_config_value| !generation_config_value.is_null())
    {
        checked(
            generation_config,
            &[
                "maxOutputTokens",
                "temperature",
                "topP",
                "topK",
                "presencePenalty",
                "frequencyPenalty",
                "seed",
                "stopSequences",
                "responseMimeType",
                "responseSchema",
                "responseJsonSchema",
                "responseFormat",
                "thinkingConfig",
                "candidateCount",
            ],
        )?;
        if optional_u64(generation_config, "candidateCount")?.is_some_and(|n| n != 1) {
            return Err(AdapterError::parameter_unsupported());
        }
        super::content::sampling_extensions(&mut decoded_request, generation_config, true)?;
        super::content::common(
            &mut decoded_request,
            generation_config,
            "maxOutputTokens",
            "topP",
            "stopSequences",
        )?;
        decoded_request.output_format = output_format(generation_config)?;
        if let Some(thinking) = generation_config
            .get("thinkingConfig")
            .filter(|thinking| !thinking.is_null())
        {
            checked(
                thinking,
                &["thinkingLevel", "thinkingBudget", "includeThoughts"],
            )?;
            decoded_request.reasoning_display = optional_bool(thinking, "includeThoughts")
                .map_err(|error| {
                    error.with_parameter("generationConfig.thinkingConfig.includeThoughts")
                })?
                .map(|include| {
                    if include {
                        ReasoningDisplay::Summarized
                    } else {
                        ReasoningDisplay::Omitted
                    }
                });
            let budget = thinking
                .get("thinkingBudget")
                .filter(|value| !value.is_null());
            if budget.is_some_and(|budget| budget.as_u64().is_none() && budget.as_i64() != Some(-1))
            {
                return Err(AdapterError::invalid_request()
                    .with_parameter("generationConfig.thinkingConfig.thinkingBudget"));
            }
            decoded_request.reasoning = if thinking
                .get("thinkingLevel")
                .is_some_and(|level| !level.is_null())
            {
                if budget.is_some() {
                    return Err(AdapterError::reasoning_unsupported());
                }
                Some(Reasoning::Effort(
                    required_text(thinking, "thinkingLevel")?.into(),
                ))
            } else {
                budget.map(|budget| match budget.as_u64() {
                    Some(0) => Reasoning::Effort("none".into()),
                    Some(budget) => Reasoning::Budget(budget),
                    None => Reasoning::DynamicBudget,
                })
            };
        }
    }
    Ok(decoded_request)
}

fn output_format(config: &Value) -> AdapterResult<Option<OutputFormat>> {
    let mut mime_path = "generationConfig.responseMimeType";
    let (mime, schema) = if let Some(format) = config.get("responseFormat").filter(|v| !v.is_null())
    {
        let path = "generationConfig.responseFormat";
        if ["responseMimeType", "responseJsonSchema", "responseSchema"]
            .into_iter()
            .any(|key| config.get(key).is_some_and(|v| !v.is_null()))
        {
            return Err(AdapterError::invalid_request().with_parameter(path));
        }
        checked(format, &["text"]).map_err(|err| err.with_parameter(path))?;
        let Some(text) = format.get("text").filter(|v| !v.is_null()) else {
            return Ok(None);
        };
        checked(text, &["mimeType", "schema"])
            .map_err(|err| err.with_parameter("generationConfig.responseFormat.text"))?;
        mime_path = "generationConfig.responseFormat.text.mimeType";
        let mime = match text.get("mimeType").filter(|v| !v.is_null()) {
            None => None,
            Some(value) => match value.as_str() {
                Some("MIME_TYPE_UNSPECIFIED") => None,
                Some("TEXT_PLAIN") => Some("text/plain"),
                Some("APPLICATION_JSON") => Some("application/json"),
                _ => return Err(AdapterError::invalid_request().with_parameter(mime_path)),
            },
        };
        let schema = text.get("schema").filter(|v| !v.is_null());
        if schema.is_some_and(|value| !value.is_object()) {
            return Err(AdapterError::invalid_request()
                .with_parameter("generationConfig.responseFormat.text.schema"));
        }
        (mime, schema.cloned())
    } else {
        let mime = config
            .get("responseMimeType")
            .filter(|value| !value.is_null())
            .map(|value| {
                value
                    .as_str()
                    .ok_or_else(|| AdapterError::invalid_request().with_parameter(mime_path))
            })
            .transpose()?;
        let schema = super::content::schema_field(config, "responseJsonSchema", "responseSchema")?;
        (mime, schema)
    };
    match (mime, schema) {
        (Some("application/json"), Some(schema)) => Ok(Some(OutputFormat::JsonSchema {
            name: "response".into(),
            description: None,
            schema,
            strict: None,
        })),
        (Some("application/json"), None) => Ok(Some(OutputFormat::JsonObject)),
        (None | Some("text/plain"), None) => Ok(None),
        (_, Some(_)) => Err(AdapterError::invalid_request().with_parameter(mime_path)),
        _ => Err(AdapterError::parameter_unsupported_for(mime_path)),
    }
}

fn tool_choice(request_body: &Value) -> AdapterResult<Option<ToolChoice>> {
    let Some(tool_config) = request_body
        .get("toolConfig")
        .filter(|value| !value.is_null())
    else {
        return Ok(None);
    };
    checked(tool_config, &["functionCallingConfig"])?;
    let Some(choice) = tool_config
        .get("functionCallingConfig")
        .filter(|value| !value.is_null())
    else {
        return Ok(None);
    };
    checked(choice, &["mode", "allowedFunctionNames"])?;
    let mode = choice
        .get("mode")
        .filter(|value| !value.is_null())
        .map(|_| required_text(choice, "mode"))
        .transpose()?
        .unwrap_or("AUTO");
    let names = choice
        .get("allowedFunctionNames")
        .filter(|value| !value.is_null())
        .map(|value| value.as_array().ok_or_else(AdapterError::invalid_request))
        .transpose()?;
    if mode != "ANY" && names.is_some_and(|names| !names.is_empty()) {
        return Err(AdapterError::parameter_unsupported_for(
            "toolConfig.functionCallingConfig.allowedFunctionNames",
        ));
    }
    Ok(Some(match mode {
        "AUTO" => ToolChoice::Auto,
        "NONE" => ToolChoice::None,
        "ANY" => match names.map(Vec::as_slice).unwrap_or_default() {
            [] => ToolChoice::Required,
            [name] => ToolChoice::Function(
                name.as_str()
                    .filter(|name| !name.trim().is_empty())
                    .ok_or_else(AdapterError::invalid_request)?
                    .into(),
            ),
            _ => {
                return Err(AdapterError::parameter_unsupported_for(
                    "toolConfig.functionCallingConfig.allowedFunctionNames",
                ));
            }
        },
        _ => return Err(AdapterError::unsupported_tool()),
    }))
}
