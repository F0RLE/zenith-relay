use super::*;
use serde_json::{Map, json};

mod tool_discovery;

pub(super) fn chat_tool_turn(message: &Message) -> AdapterResult<Vec<Value>> {
    parts::message_value(message, WireApi::ChatCompletions)
}

pub(super) fn request(
    request: &Request,
    protocol: WireApi,
    model: &str,
    stream: bool,
    native_turns: &BTreeMap<usize, Vec<Value>>,
    reasoning_mode: MessagesReasoningMode,
    capabilities: Option<&crate::model_metadata::ModelCapabilities>,
) -> AdapterResult<Value> {
    let mut request_fields = Map::new();
    options::write_metadata(
        &mut request_fields,
        &request.metadata,
        protocol,
        request.origin,
    )?;
    if protocol != WireApi::Gemini {
        request_fields.insert("model".into(), model.into());
        request_fields.insert("stream".into(), stream.into());
    }
    let additions = if protocol == WireApi::Responses {
        tool_discovery::additions(request)?
    } else {
        BTreeMap::new()
    };
    let mut references =
        super::tool_search::MessagesReferences::for_request(request, protocol, capabilities);
    let (history, system) = conversation(
        request,
        protocol,
        native_turns,
        capabilities,
        &additions,
        references.as_mut(),
    )?;
    request_fields.insert(
        match protocol {
            WireApi::Responses | WireApi::GeminiInteractions => "input",
            WireApi::Gemini => "contents",
            _ => "messages",
        }
        .into(),
        history.into(),
    );
    if !system.is_empty() {
        match protocol {
            WireApi::Messages => {
                request_fields.insert("system".into(), system.into());
            }
            WireApi::Gemini => {
                request_fields.insert("systemInstruction".into(), json!({"parts": system}));
            }
            WireApi::GeminiInteractions => {
                let text = system.iter().filter_map(Value::as_str).collect::<Vec<_>>();
                request_fields.insert("system_instruction".into(), text.join("\n\n").into());
            }
            _ => {}
        }
    }
    let mut generation = Map::new();
    {
        let controls = if matches!(protocol, WireApi::Gemini | WireApi::GeminiInteractions) {
            &mut generation
        } else {
            &mut request_fields
        };
        write_sampling(controls, request, protocol, capabilities)?;
    }
    write_tools(&mut request_fields, &mut generation, request, protocol)?;
    if let Some(references) = references {
        references.apply(&mut request_fields, request);
    }
    if let Some(format) = &request.output_format {
        parts::output_format(&mut request_fields, &mut generation, format, protocol)?;
    }
    write_reasoning(
        &mut request_fields,
        &mut generation,
        request,
        protocol,
        reasoning_mode,
        capabilities,
    )?;
    if !generation.is_empty() {
        let field = match protocol {
            WireApi::Gemini => "generationConfig",
            WireApi::GeminiInteractions => "generation_config",
            _ => unreachable!("only Gemini protocols nest generation controls"),
        };
        request_fields.insert(field.into(), generation.into());
    }
    if protocol == WireApi::ChatCompletions && stream {
        request_fields.insert("stream_options".into(), json!({"include_usage": true}));
    }
    if matches!(protocol, WireApi::Responses | WireApi::GeminiInteractions) {
        request_fields.insert("store".into(), false.into());
    }
    Ok(request_fields.into())
}

fn conversation(
    request: &Request,
    protocol: WireApi,
    native_turns: &BTreeMap<usize, Vec<Value>>,
    capabilities: Option<&crate::model_metadata::ModelCapabilities>,
    additions: &BTreeMap<usize, Value>,
    mut references: Option<&mut super::tool_search::MessagesReferences>,
) -> AdapterResult<(Vec<Value>, Vec<Value>)> {
    let mut history: Vec<Value> = Vec::new();
    let mut system = Vec::new();
    let mut assistant_started = false;
    let mut last_conversation_role = None;
    let mut inline_system_pending = false;
    let mut gemini_call_ids = BTreeMap::new();
    let portable_messages_end = request
        .messages
        .iter()
        .rposition(|message| {
            message.role == Role::User
                && !message.blocks.is_empty()
                && message.blocks.iter().all(|block| {
                    matches!(
                        block,
                        Block::Text(_) | Block::Image { .. } | Block::Document { .. }
                    )
                })
        })
        .map(|index| index + usize::from(request.instructions.is_some()));
    let interleaved_system = protocol == WireApi::Messages
        && capabilities.is_some_and(|capability| capability.interleaved_system == Some(true));
    let instruction_parameter = match request.origin {
        Some(WireApi::Responses) => "input[].role",
        Some(WireApi::GeminiInteractions) => "system_instruction",
        Some(WireApi::Gemini) => "contents[].role",
        _ => "messages[].role",
    };
    for (position, message) in request
        .instructions
        .iter()
        .chain(&request.messages)
        .enumerate()
    {
        if let Some(addition) = position
            .checked_sub(usize::from(request.instructions.is_some()))
            .and_then(|index| additions.get(&index))
        {
            history.push(addition.clone());
        }
        if matches!(message.role, Role::System | Role::Developer)
            && matches!(
                protocol,
                WireApi::Messages | WireApi::Gemini | WireApi::GeminiInteractions
            )
        {
            let inline = interleaved_system && !history.is_empty();
            let invalid_inline = inline
                && (message.role != Role::System
                    || message.blocks.is_empty()
                    || last_conversation_role != Some(Role::User));
            if invalid_inline || (!inline && assistant_started) {
                // Hoisting an unrepresentable instruction changes earlier turns.
                return Err(AdapterError::parameter_unsupported_for(
                    instruction_parameter,
                ));
            }
            let mut content = Vec::new();
            for block in &message.blocks {
                let Block::Text(text) = block else {
                    return Err(AdapterError::parameter_unsupported());
                };
                content.push(match protocol {
                    WireApi::Messages => json!({"type": "text", "text": text}),
                    WireApi::GeminiInteractions => json!(text),
                    _ => json!({"text": text}),
                });
            }
            if inline {
                history.push(json!({"role":"system", "content":content}));
                inline_system_pending = true;
            } else {
                system.extend(content);
            }
            continue;
        }
        if inline_system_pending && message.role != Role::Assistant {
            return Err(AdapterError::parameter_unsupported_for(
                instruction_parameter,
            ));
        }
        inline_system_pending = false;
        last_conversation_role = Some(message.role);
        assistant_started |= message.role == Role::Assistant;
        let native = position
            .checked_sub(usize::from(request.instructions.is_some()))
            .and_then(|index| native_turns.get(&index));
        let items = if let Some(native) = native {
            if message.role != Role::Assistant {
                return Err(AdapterError::continuation_mismatch());
            }
            if protocol == WireApi::Gemini {
                let client_calls = message
                    .blocks
                    .iter()
                    .filter_map(|block| match block {
                        Block::ToolCall { id, name, .. } => Some((id, name)),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                let provider_calls = native
                    .iter()
                    .filter_map(|part| part.get("functionCall"))
                    .collect::<Vec<_>>();
                if client_calls.len() != provider_calls.len() {
                    return Err(AdapterError::continuation_mismatch());
                }
                for ((id, name), call) in client_calls.into_iter().zip(provider_calls) {
                    if call.get("name").and_then(Value::as_str) != Some(name) {
                        return Err(AdapterError::continuation_mismatch());
                    }
                    gemini_call_ids.insert(
                        id.clone(),
                        call.get("id").and_then(Value::as_str).map(str::to_owned),
                    );
                }
            }
            continuation::replay_items(protocol, native)
        } else {
            let mut visible = message.clone();
            for block in &mut visible.blocks {
                super::tool_search::lower_result(
                    block,
                    &request.client_tools,
                    references.as_deref_mut(),
                )?;
            }
            if (request.origin == Some(WireApi::Responses)
                && matches!(
                    protocol,
                    WireApi::Messages | WireApi::Gemini | WireApi::GeminiInteractions
                ))
                || (matches!(
                    request.origin,
                    Some(WireApi::Messages | WireApi::GeminiInteractions)
                ) && message.role == Role::Assistant
                    && matches!(protocol, WireApi::Responses | WireApi::Gemini)
                    && portable_messages_end.is_some_and(|end| position < end))
            {
                // A public summary is visible history, not a fabricated
                // signature. Messages requires a new user turn; original
                // signed turns always take the native branch above.
                for block in &mut visible.blocks {
                    if let Block::Reasoning(text) = block {
                        *block = Block::Text(std::mem::take(text));
                    }
                }
            }
            let items = parts::message_value(&visible, protocol)?;
            if protocol == WireApi::Gemini {
                let mut items = Value::Array(items);
                super::super::gemini::restore_provider_call_ids(&mut items, &gemini_call_ids)?;
                items.as_array().expect("encoded history").clone()
            } else {
                items
            }
        };
        for item in items {
            if matches!(protocol, WireApi::Messages | WireApi::Gemini) {
                let content_key = if protocol == WireApi::Messages {
                    "content"
                } else {
                    "parts"
                };
                if let Some(previous_content) = history
                    .last_mut()
                    .filter(|previous| previous.get("role") == item.get("role"))
                    .and_then(|previous| previous.get_mut(content_key))
                    .and_then(Value::as_array_mut)
                {
                    previous_content.extend(
                        item.get(content_key)
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .cloned(),
                    );
                    continue;
                }
            }
            history.push(item);
        }
    }
    if let Some(addition) = additions.get(&request.messages.len()) {
        history.push(addition.clone());
    }
    Ok((history, system))
}

fn write_sampling(
    controls: &mut Map<String, Value>,
    request: &Request,
    protocol: WireApi,
    capabilities: Option<&crate::model_metadata::ModelCapabilities>,
) -> AdapterResult<()> {
    let max_tokens = if protocol == WireApi::Messages {
        Some(super::super::messages::message_max_output_tokens(
            request.max_tokens,
            capabilities,
        )?)
    } else {
        request.max_tokens
    };
    if let Some(tokens) = max_tokens {
        controls.insert(
            match protocol {
                WireApi::Responses | WireApi::GeminiInteractions => "max_output_tokens",
                WireApi::ChatCompletions => "max_completion_tokens",
                WireApi::Messages => "max_tokens",
                WireApi::Gemini => "maxOutputTokens",
            }
            .into(),
            tokens.into(),
        );
    }
    if let Some(temperature_value) = request.temperature {
        controls.insert("temperature".into(), temperature_value.into());
    }
    if let Some(top_p_value) = request.top_p {
        controls.insert(
            if protocol == WireApi::Gemini {
                "topP"
            } else {
                "top_p"
            }
            .into(),
            top_p_value.into(),
        );
    }
    if !request.stop.is_empty() {
        if protocol == WireApi::Responses {
            return Err(AdapterError::parameter_unsupported());
        }
        controls.insert(
            match protocol {
                WireApi::Messages | WireApi::GeminiInteractions => "stop_sequences",
                WireApi::Gemini => "stopSequences",
                _ => "stop",
            }
            .into(),
            json!(request.stop),
        );
    }
    if let Some(top_k) = request.top_k {
        let field = match protocol {
            WireApi::Messages => "top_k",
            WireApi::Gemini => "topK",
            _ => return Err(AdapterError::parameter_unsupported_for("top_k")),
        };
        controls.insert(field.into(), top_k.into());
    }
    for (field, gemini_field, value) in [
        (
            "presence_penalty",
            "presencePenalty",
            request.presence_penalty,
        ),
        (
            "frequency_penalty",
            "frequencyPenalty",
            request.frequency_penalty,
        ),
    ] {
        if let Some(value) = value {
            if !matches!(protocol, WireApi::ChatCompletions | WireApi::Gemini) {
                return Err(AdapterError::parameter_unsupported_for(field));
            }
            controls.insert(
                if protocol == WireApi::Gemini {
                    gemini_field
                } else {
                    field
                }
                .into(),
                value.into(),
            );
        }
    }
    if let Some(seed) = request.seed {
        if !matches!(
            protocol,
            WireApi::ChatCompletions | WireApi::Gemini | WireApi::GeminiInteractions
        ) {
            return Err(AdapterError::parameter_unsupported_for("seed"));
        }
        controls.insert("seed".into(), seed.into());
    }
    Ok(())
}

fn write_tools(
    request_fields: &mut Map<String, Value>,
    generation: &mut Map<String, Value>,
    request: &Request,
    protocol: WireApi,
) -> AdapterResult<()> {
    if request.web_search.is_some() && protocol != WireApi::Messages {
        return Err(AdapterError::unsupported_tool().with_parameter("tools.web_search"));
    }
    if protocol == WireApi::GeminiInteractions && request.deferred_tools.is_some() {
        return Err(AdapterError::unsupported_tool().with_parameter("tools.defer_loading"));
    }
    if request.web_search.is_some() && request.tools.iter().any(|tool| tool.name == "web_search") {
        return Err(AdapterError::invalid_request().with_parameter("tools.name"));
    }
    if request.tools.is_empty() && request.web_search.is_none() {
        return if matches!(
            request.tool_choice,
            Some(ToolChoice::Required | ToolChoice::Function(_))
        ) {
            Err(AdapterError::parameter_unsupported_for("tool_choice"))
        } else {
            Ok(())
        };
    }
    // Deferred Responses catalogs are declared incrementally in input. A root
    // `tools: []` would revoke those declarations rather than leave them active.
    if protocol != WireApi::Responses || request.deferred_tools.is_none() {
        let mut declarations = request
            .tools
            .iter()
            .map(|tool| parts::function(tool, protocol))
            .collect::<AdapterResult<Vec<_>>>()?;
        if let Some(search) = &request.web_search {
            declarations.push(search.clone());
        }
        request_fields.insert(
            "tools".into(),
            if protocol == WireApi::Gemini {
                json!([{"functionDeclarations": declarations}])
            } else {
                declarations.into()
            },
        );
    }
    if let Some(choice) = &request.tool_choice {
        let choice_fields = if protocol == WireApi::GeminiInteractions {
            generation
        } else {
            &mut *request_fields
        };
        choice_fields.insert(
            if protocol == WireApi::Gemini {
                "toolConfig"
            } else {
                "tool_choice"
            }
            .into(),
            parts::tool_choice(choice, protocol)?,
        );
    }
    if let Some(parallel) = request.parallel_tools {
        match protocol {
            WireApi::Responses | WireApi::ChatCompletions => {
                request_fields.insert("parallel_tool_calls".into(), parallel.into());
            }
            WireApi::Messages => {
                if !matches!(request.tool_choice, Some(ToolChoice::None)) {
                    let choice = request_fields
                        .entry("tool_choice")
                        .or_insert_with(|| json!({"type": "auto"}));
                    choice["disable_parallel_tool_use"] = (!parallel).into();
                }
            }
            WireApi::Gemini | WireApi::GeminiInteractions => {
                // Gemini has no native toggle. JSON and stream translation
                // enforce the client's limit before forwarding tool calls.
            }
        }
    }
    Ok(())
}

fn write_reasoning(
    request_fields: &mut Map<String, Value>,
    generation: &mut Map<String, Value>,
    request: &Request,
    protocol: WireApi,
    mode: MessagesReasoningMode,
    capabilities: Option<&crate::model_metadata::ModelCapabilities>,
) -> AdapterResult<()> {
    let default_budget = capabilities
        .filter(|caps| caps.reasoning != Some(false))
        .and_then(|caps| caps.profile_budget_tokens)
        .map(Reasoning::Budget);
    if let Some(reasoning) = request.reasoning.as_ref().or(default_budget.as_ref()) {
        parts::thinking(
            request_fields,
            generation,
            reasoning,
            protocol,
            mode,
            request.max_tokens.is_some(),
            capabilities,
        )?;
    }
    // An availability-only display request never enables a disabled or known
    // non-reasoning model, nor creates an unsupported control for it.
    if matches!(&request.reasoning, Some(Reasoning::Effort(effort)) if crate::catalog::canonical_reasoning_level(effort) == "none")
        || capabilities.is_some_and(|capabilities| capabilities.reasoning == Some(false))
    {
        return Ok(());
    }
    parts::thinking_display(
        request_fields,
        generation,
        request.reasoning_display,
        protocol,
        match request.origin {
            Some(WireApi::Gemini) => "generationConfig.thinkingConfig.includeThoughts",
            Some(WireApi::GeminiInteractions) => "generation_config.thinking_summaries",
            _ => "thinking.display",
        },
    )
}

mod parts;
