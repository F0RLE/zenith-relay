use super::super::interactions as wire;
use super::*;

pub(super) fn decode(body: &Value) -> AdapterResult<Request> {
    for field in ["cached_content", "continuation_token"] {
        if body.get(field).is_some_and(|value| !value.is_null()) {
            return Err(AdapterError::parameter_unsupported_for(field));
        }
    }
    checked(
        body,
        &[
            "model",
            "input",
            "system_instruction",
            "previous_interaction_id",
            "background",
            "store",
            "stream",
            "tools",
            "generation_config",
            "response_format",
        ],
    )?;
    if optional_bool(body, "background")? == Some(true) {
        return Err(AdapterError::parameter_unsupported_for("background"));
    }
    let mut request = Request {
        reasoning_display: Some(ReasoningDisplay::Omitted),
        ..Default::default()
    };
    if let Some(system) = body.get("system_instruction").filter(|v| !v.is_null()) {
        request.instructions = Some(Message {
            role: Role::System,
            blocks: vec![Block::Text(
                system
                    .as_str()
                    .ok_or_else(|| {
                        AdapterError::invalid_request().with_parameter("system_instruction")
                    })?
                    .into(),
            )],
        });
    }
    let input = &body["input"];
    if let Some(text) = input.as_str() {
        push(
            &mut request.messages,
            Role::User,
            [Block::Text(text.into())],
        );
    } else {
        let items = if input.is_object() {
            std::slice::from_ref(input)
        } else {
            input.as_array().ok_or_else(invalid_input)?.as_slice()
        };
        for item in items {
            match item.get("type").and_then(Value::as_str) {
                Some(kind @ ("user_input" | "model_output")) => {
                    checked(item, &["type", "content"])?;
                    let role = if kind == "user_input" {
                        Role::User
                    } else {
                        Role::Assistant
                    };
                    let parts = &item["content"];
                    let blocks = if let (Role::User, Some(text)) = (role, parts.as_str()) {
                        vec![Block::Text(text.into())]
                    } else {
                        content_list(parts)?
                    };
                    push(&mut request.messages, role, blocks);
                }
                Some("function_call") => {
                    checked(item, &["type", "id", "name", "arguments", "signature"])?;
                    unsigned(item)?;
                    push(&mut request.messages, Role::Assistant, [wire::call(item)?]);
                }
                Some("thought") => {
                    checked(item, &["type", "summary", "signature"])?;
                    unsigned(item)?;
                    push(&mut request.messages, Role::Assistant, wire::summary(item)?);
                }
                Some("function_result") => {
                    checked(item, &["type", "name", "call_id", "result", "is_error"])?;
                    let result = &item["result"];
                    let (content, format) = if let Some(text) = result.as_str() {
                        (vec![Block::Text(text.into())], ToolResultFormat::Text)
                    } else if result.is_array() {
                        (content_list(result)?, ToolResultFormat::Parts)
                    } else if result.is_object() {
                        (
                            vec![Block::Text(result.to_string())],
                            ToolResultFormat::JsonObject,
                        )
                    } else {
                        return Err(invalid_input().with_parameter("input.result"));
                    };
                    let name = item
                        .get("name")
                        .filter(|value| !value.is_null())
                        .map(|_| required_text(item, "name").map(str::to_owned))
                        .transpose()?
                        .unwrap_or_default();
                    push(
                        &mut request.messages,
                        Role::User,
                        [Block::ToolResult {
                            id: required_text(item, "call_id")?.into(),
                            name,
                            content,
                            is_error: optional_bool(item, "is_error")?.unwrap_or_default(),
                            format,
                        }],
                    );
                }
                None if item.get("role").is_some() => {
                    checked(item, &["role", "content"])?;
                    let role = match item["role"].as_str() {
                        Some("user") => Role::User,
                        Some("model") => Role::Assistant,
                        _ => return Err(invalid_input()),
                    };
                    let content = &item["content"];
                    let blocks = if let Some(text) = content.as_str() {
                        vec![Block::Text(text.into())]
                    } else {
                        content_list(content)?
                    };
                    push(&mut request.messages, role, blocks);
                }
                _ => push(&mut request.messages, Role::User, [content(item)?]),
            }
        }
    }
    request.tools = tools(body.get("tools"))?;
    if let Some(config) = body.get("generation_config").filter(|v| !v.is_null()) {
        checked(
            config,
            &[
                "max_output_tokens",
                "temperature",
                "top_p",
                "stop_sequences",
                "seed",
                "tool_choice",
                "thinking_level",
                "thinking_summaries",
            ],
        )?;
        super::content::common(
            &mut request,
            config,
            "max_output_tokens",
            "top_p",
            "stop_sequences",
        )?;
        super::content::sampling_extensions(&mut request, config, false)?;
        request.tool_choice = choice(config.get("tool_choice"))?;
        if let Some(level) = config.get("thinking_level").filter(|v| !v.is_null()) {
            let level = level
                .as_str()
                .filter(|level| crate::protocol::interactions::supports_thinking_level(level))
                .ok_or_else(|| {
                    AdapterError::reasoning_unsupported()
                        .with_parameter("generation_config.thinking_level")
                })?;
            request.reasoning = Some(Reasoning::Effort(level.into()));
        }
        if let Some(summaries) = config.get("thinking_summaries").filter(|v| !v.is_null()) {
            request.reasoning_display = Some(match summaries.as_str() {
                Some("auto") => ReasoningDisplay::Summarized,
                Some("none") => ReasoningDisplay::Omitted,
                _ => {
                    return Err(AdapterError::invalid_request()
                        .with_parameter("generation_config.thinking_summaries"));
                }
            });
        }
    }
    request.output_format = body
        .get("response_format")
        .filter(|v| !v.is_null())
        .map(format)
        .transpose()?
        .flatten();
    Ok(request)
}

fn invalid_input() -> AdapterError {
    AdapterError::invalid_request().with_parameter("input")
}

fn push(messages: &mut Vec<Message>, role: Role, blocks: impl IntoIterator<Item = Block>) {
    if let Some(last) = messages.last_mut().filter(|last| last.role == role) {
        last.blocks.extend(blocks);
    } else {
        messages.push(Message {
            role,
            blocks: blocks.into_iter().collect(),
        });
    }
}

fn unsigned(item: &Value) -> AdapterResult<()> {
    match item.get("signature") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(signature)) if signature.is_empty() => Ok(()),
        _ => Err(AdapterError::parameter_unsupported_for("input.signature")),
    }
}

fn content_list(items: &Value) -> AdapterResult<Vec<Block>> {
    items
        .as_array()
        .ok_or_else(invalid_input)?
        .iter()
        .map(content)
        .collect()
}

fn content(item: &Value) -> AdapterResult<Block> {
    match required_text(item, "type")? {
        "text" => wire::text(item).map(|text| Block::Text(text.into())),
        kind @ ("image" | "document") => {
            checked(item, &["type", "mime_type", "data", "uri"])?;
            let data = item.get("data").filter(|v| !v.is_null());
            let uri = item.get("uri").filter(|v| !v.is_null());
            let mime = item
                .get("mime_type")
                .filter(|v| !v.is_null())
                .map(|value| value.as_str().ok_or_else(invalid_input))
                .transpose()?;
            match (kind, data, uri, mime) {
                ("image", Some(data), None, Some(mime)) => super::content::image(
                    format!(
                        "data:{mime};base64,{}",
                        data.as_str().ok_or_else(invalid_input)?
                    ),
                    None,
                ),
                ("image", None, Some(uri), mime)
                    if mime.is_none_or(|mime| mime.starts_with("image/")) =>
                {
                    let uri = uri.as_str().ok_or_else(invalid_input)?;
                    super::content::validate_media_url(uri, true, "input.uri")?;
                    Ok(Block::Image {
                        url: uri.into(),
                        detail: None,
                    })
                }
                ("document", Some(data), None, Some("application/pdf")) => {
                    super::content::document(
                        super::content::PdfSource::Inline(data.as_str().ok_or_else(invalid_input)?),
                        None,
                        None,
                    )
                }
                ("document", None, Some(uri), None | Some("application/pdf")) => {
                    super::content::document(
                        super::content::PdfSource::Url(uri.as_str().ok_or_else(invalid_input)?),
                        None,
                        None,
                    )
                }
                (_, Some(_), None, _) | (_, None, Some(_), _) => {
                    Err(AdapterError::parameter_unsupported_for("input.mime_type"))
                }
                _ => Err(invalid_input()),
            }
        }
        _ => Err(AdapterError::parameter_unsupported_for("input.type")),
    }
}

fn tools(tools: Option<&Value>) -> AdapterResult<Vec<Function>> {
    let Some(tools) = tools.filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let tools = tools.as_array().ok_or_else(AdapterError::invalid_request)?;
    for tool in tools {
        if tool.get("type").and_then(Value::as_str) != Some("function") {
            return Err(AdapterError::unsupported_tool().with_parameter("tools.type"));
        }
        checked(
            tool,
            &["type", "name", "description", "parameters", "defer_loading"],
        )?;
        if optional_bool(tool, "defer_loading")? == Some(true) {
            return Err(AdapterError::unsupported_tool().with_parameter("tools.defer_loading"));
        }
    }
    Ok(super::content::responses_tools(tools)?.functions)
}

fn choice(value: Option<&Value>) -> AdapterResult<Option<ToolChoice>> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let invalid =
        || AdapterError::invalid_request().with_parameter("generation_config.tool_choice");
    let unsupported = || AdapterError::parameter_unsupported_for("generation_config.tool_choice");
    let (mode, names) = if let Some(mode) = value.as_str() {
        (mode, &[][..])
    } else {
        checked(value, &["allowed_tools"])?;
        let allowed = &value["allowed_tools"];
        checked(allowed, &["mode", "tools"])?;
        let names = allowed
            .get("tools")
            .filter(|v| !v.is_null())
            .map(|names| names.as_array().map(Vec::as_slice).ok_or_else(invalid))
            .transpose()?
            .unwrap_or_default();
        (required_text(allowed, "mode")?, names)
    };
    Ok(Some(match (mode, names) {
        ("auto", []) => ToolChoice::Auto,
        ("none", []) => ToolChoice::None,
        ("any", []) => ToolChoice::Required,
        ("any", [name]) => ToolChoice::Function(
            name.as_str()
                .filter(|name| !name.is_empty())
                .ok_or_else(invalid)?
                .into(),
        ),
        _ => return Err(unsupported()),
    }))
}

fn format(value: &Value) -> AdapterResult<Option<OutputFormat>> {
    let error = || AdapterError::parameter_unsupported_for("response_format");
    let value = match value.as_array().map(Vec::as_slice) {
        Some([value]) => value,
        Some(_) => return Err(error()),
        None => value,
    };
    checked(value, &["type", "mime_type", "schema"])?;
    let mime = value
        .get("mime_type")
        .filter(|mime| !mime.is_null())
        .map(|mime| mime.as_str().ok_or_else(error))
        .transpose()?;
    let schema = value.get("schema").filter(|schema| !schema.is_null());
    match (value["type"].as_str(), mime, schema) {
        (Some("text"), None | Some("text/plain"), None) => Ok(None),
        (Some("text"), Some("application/json"), None) => Ok(Some(OutputFormat::JsonObject)),
        (Some("text"), Some("application/json"), Some(schema)) if schema.is_object() => {
            Ok(Some(OutputFormat::JsonSchema {
                name: "response".into(),
                description: None,
                schema: schema.clone(),
                strict: Some(false),
            }))
        }
        _ => Err(error()),
    }
}
