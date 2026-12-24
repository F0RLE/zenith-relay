use super::*;
use crate::protocol::token_counts::{
    GeminiTokenFields, cache_write, messages_total_input, output_reasoning_tokens,
    output_with_reasoning,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

mod upstream;

pub(super) use upstream::decode;

pub(super) fn validate_calls(blocks: &[Block], finish: Finish) -> AdapterResult<()> {
    let mut call_ids = std::collections::BTreeSet::new();
    for block in blocks {
        if let Block::ToolCall {
            id,
            name,
            arguments,
        } = block
        {
            if id.trim().is_empty() || !call_ids.insert(id) {
                return Err(
                    AdapterError::upstream_response_invalid().with_parameter("tool_calls.id")
                );
            }
            if name.is_empty() {
                return Err(AdapterError::upstream_response_invalid()
                    .with_parameter("tool_calls.function.name"));
            }
            match serde_json::from_str::<Value>(arguments) {
                Ok(args) if args.is_object() => {}
                Err(error)
                    if finish == Finish::Length
                        && error.is_eof()
                        && (arguments.trim().is_empty()
                            || arguments.trim_start().starts_with('{')) => {}
                _ => {
                    return Err(AdapterError::upstream_response_invalid()
                        .with_parameter("tool_calls.function.arguments"));
                }
            }
        }
    }
    Ok(())
}

pub(super) fn finish(protocol: WireApi, finish_reason: &str) -> AdapterResult<Finish> {
    match (protocol, finish_reason) {
        (WireApi::ChatCompletions, "stop")
        | (WireApi::Messages, "end_turn" | "stop_sequence")
        | (WireApi::Gemini, "STOP") => Ok(Finish::Stop),
        (WireApi::ChatCompletions, "tool_calls") | (WireApi::Messages, "tool_use") => {
            Ok(Finish::Tools)
        }
        (WireApi::ChatCompletions, "length")
        | (WireApi::Messages, "max_tokens" | "model_context_window_exceeded")
        | (WireApi::Gemini, "MAX_TOKENS") => Ok(Finish::Length),
        (WireApi::Messages, "pause_turn") => {
            Err(AdapterError::upstream_response_invalid().with_parameter("stop_reason"))
        }
        (WireApi::Messages, "refusal") => Ok(Finish::Refusal),
        (WireApi::ChatCompletions, "content_filter")
        | (
            WireApi::Gemini,
            "SAFETY"
            | "RECITATION"
            | "LANGUAGE"
            | "BLOCKLIST"
            | "PROHIBITED_CONTENT"
            | "SPII"
            | "IMAGE_SAFETY"
            | "IMAGE_PROHIBITED_CONTENT"
            | "IMAGE_RECITATION"
            | "ESCALATION",
        ) => Ok(Finish::Filter),
        _ => Err(AdapterError::upstream_response_invalid()),
    }
}

pub(super) fn usage_field(protocol: WireApi) -> &'static str {
    if protocol == WireApi::Gemini {
        "usageMetadata"
    } else {
        "usage"
    }
}

pub(super) fn usage(protocol: WireApi, response_payload: &Value) -> Usage {
    let response_payload = if protocol == WireApi::GeminiInteractions {
        crate::protocol::interactions::resource(response_payload)
    } else {
        response_payload
    };
    usage_from_counters(
        protocol,
        response_payload
            .get(usage_field(protocol))
            .unwrap_or(&Value::Null),
    )
}

pub(super) fn usage_from_counters(protocol: WireApi, usage_payload: &Value) -> Usage {
    let counter = |field_name: &str| usage_payload.get(field_name).and_then(Value::as_u64);
    match protocol {
        WireApi::GeminiInteractions => {
            let reasoning = counter("total_thought_tokens");
            Usage {
                input: counter("total_input_tokens"),
                output: output_with_reasoning(counter("total_output_tokens"), reasoning),
                total: counter("total_tokens"),
                cached: counter("total_cached_tokens"),
                reasoning,
                ..Usage::default()
            }
        }
        WireApi::Responses | WireApi::ChatCompletions => {
            let chat = protocol == WireApi::ChatCompletions;
            let (input, output, details_field) = if chat {
                (
                    "prompt_tokens",
                    "completion_tokens",
                    cache_write::CHAT_INPUT_DETAILS,
                )
            } else {
                (
                    "input_tokens",
                    "output_tokens",
                    cache_write::RESPONSES_INPUT_DETAILS,
                )
            };
            let details = &usage_payload[details_field];
            let cached = details["cached_tokens"].as_u64();
            Usage {
                input: counter(input),
                output: counter(output),
                total: counter("total_tokens"),
                cached: if chat {
                    cached
                        .or_else(|| {
                            counter("cached_tokens")
                                .filter(|&n| counter(input).is_some_and(|total| n <= total))
                        })
                        .or_else(|| counter("prompt_cache_hit_tokens"))
                } else {
                    cached
                },
                reasoning: if chat {
                    usage_payload
                        .pointer("/completion_tokens_details/reasoning_tokens")
                        .and_then(Value::as_u64)
                } else {
                    output_reasoning_tokens(usage_payload)
                },
                ..compatible_cache_writes(&cache_write::RESPONSES, details)
            }
        }
        WireApi::Messages => {
            let cached = counter("cache_read_input_tokens");
            let writes = compatible_cache_writes(&cache_write::MESSAGES, usage_payload);
            let input = messages_total_input(counter("input_tokens"), cached, writes.cache_write);
            let output = counter("output_tokens");
            Usage {
                input,
                output,
                // Messages splits reads/writes out of input, but thinking is already in output.
                total: counter("total_tokens").or_else(|| input?.checked_add(output?)),
                cached,
                reasoning: output_reasoning_tokens(usage_payload),
                ..writes
            }
        }
        WireApi::Gemini => {
            let fields = GeminiTokenFields::read(usage_payload);
            let reasoning = fields.thoughts.and_then(Value::as_u64);
            Usage {
                input: fields.input.and_then(Value::as_u64),
                output: output_with_reasoning(fields.candidates.and_then(Value::as_u64), reasoning),
                total: fields.total.and_then(Value::as_u64),
                cached: fields.cached.and_then(Value::as_u64),
                reasoning,
                ..Usage::default()
            }
        }
    }
}

fn compatible_cache_writes(layout: &cache_write::Layout, owner: &Value) -> Usage {
    // The adapter preserves Messages lifetimes on converted responses as well.
    let messages = &cache_write::MESSAGES;
    let buckets = &owner[messages.buckets_field];
    Usage {
        cache_write: layout.total(owner),
        cache_write_5m: buckets[messages.short.field].as_u64(),
        cache_write_1h: buckets[messages.long.field].as_u64(),
        ..Usage::default()
    }
}

pub(super) fn usage_value(protocol: WireApi, usage: &Usage) -> Value {
    let mut usage_payload = Map::new();
    let (input, output, total, cached, reasoning) = match protocol {
        WireApi::GeminiInteractions => (
            "total_input_tokens",
            "total_output_tokens",
            "total_tokens",
            "total_cached_tokens",
            "total_thought_tokens",
        ),
        WireApi::Responses => (
            "input_tokens",
            "output_tokens",
            "total_tokens",
            cache_write::RESPONSES_INPUT_DETAILS,
            "output_tokens_details",
        ),
        WireApi::ChatCompletions => (
            "prompt_tokens",
            "completion_tokens",
            "total_tokens",
            cache_write::CHAT_INPUT_DETAILS,
            "completion_tokens_details",
        ),
        WireApi::Messages => (
            "input_tokens",
            "output_tokens",
            "",
            "cache_read_input_tokens",
            "output_tokens_details",
        ),
        WireApi::Gemini => (
            "promptTokenCount",
            "candidatesTokenCount",
            "totalTokenCount",
            "cachedContentTokenCount",
            "thoughtsTokenCount",
        ),
    };
    let input_count = if protocol == WireApi::Messages {
        usage
            .input
            .and_then(|count| count.checked_sub(usage.cached.unwrap_or_default()))
            .and_then(|count| count.checked_sub(usage.cache_write.unwrap_or_default()))
    } else {
        usage.input
    };
    if let Some(count) = input_count {
        usage_payload.insert(input.into(), count.into());
    }
    let separate_thoughts = matches!(protocol, WireApi::Gemini | WireApi::GeminiInteractions);
    let output_count = if separate_thoughts {
        usage
            .output
            .and_then(|count| count.checked_sub(usage.reasoning.unwrap_or_default()))
    } else {
        usage.output
    };
    if let Some(count) = output_count {
        usage_payload.insert(output.into(), count.into());
    }
    if !total.is_empty()
        && let Some(count) = usage.total
    {
        usage_payload.insert(total.into(), count.into());
    }
    if let Some(count) = usage.cached {
        usage_payload.insert(
            cached.into(),
            if matches!(
                protocol,
                WireApi::Messages | WireApi::Gemini | WireApi::GeminiInteractions
            ) {
                count.into()
            } else {
                json!({"cached_tokens":count})
            },
        );
    }
    // Messages reports thinking only as a subset of the inclusive output.
    if let Some(count) = usage.reasoning
        && (protocol != WireApi::Messages || output_count.is_some_and(|output| count <= output))
    {
        usage_payload.insert(
            reasoning.into(),
            if separate_thoughts {
                count.into()
            } else if protocol == WireApi::Messages {
                json!({"thinking_tokens":count})
            } else {
                json!({"reasoning_tokens":count})
            },
        );
    }
    if matches!(
        protocol,
        WireApi::Messages | WireApi::ChatCompletions | WireApi::Responses
    ) {
        let mut details = if protocol == WireApi::Messages {
            Map::new()
        } else {
            usage_payload
                .remove(cached)
                .and_then(|value| value.as_object().cloned())
                .unwrap_or_default()
        };
        if let Some(count) = usage.cache_write {
            details.insert(
                if protocol == WireApi::Messages {
                    cache_write::MESSAGES.total_field
                } else {
                    cache_write::RESPONSES.total_field
                }
                .into(),
                count.into(),
            );
        }
        let messages = &cache_write::MESSAGES;
        let creation: Map<String, Value> = [
            (messages.short.field, usage.cache_write_5m),
            (messages.long.field, usage.cache_write_1h),
        ]
        .into_iter()
        .filter_map(|(field, count)| Some((field.into(), count?.into())))
        .collect();
        if !creation.is_empty() {
            details.insert(messages.buckets_field.into(), creation.into());
        }
        if protocol == WireApi::Messages {
            usage_payload.extend(details);
        } else if !details.is_empty() {
            usage_payload.insert(cached.into(), details.into());
        }
    }
    usage_payload.into()
}

pub(super) fn encode(
    protocol: WireApi,
    response: &Response,
    model: &str,
    client_tools: &BTreeMap<String, ClientToolTarget>,
    reasoning_display: Option<ReasoningDisplay>,
) -> AdapterResult<Value> {
    if !response.citations.is_empty()
        && !matches!(protocol, WireApi::ChatCompletions | WireApi::Responses)
    {
        return Err(AdapterError::upstream_response_invalid());
    }
    if protocol == WireApi::GeminiInteractions {
        return interactions::response(response, model, reasoning_display);
    }
    let usage = generation_usage(protocol, &response.usage);
    let mut content = Vec::new();
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut refusal = String::new();
    let mut calls = Vec::new();
    for (block_index, block) in response.blocks.iter().enumerate() {
        // Display changes the public projection, never the retained conversation.
        // Chat reasoning also needs replay even though it has no opaque native item.
        if reasoning_display == Some(ReasoningDisplay::Omitted)
            && matches!(block, Block::Reasoning(_))
        {
            continue;
        }
        // Responses IDs follow the dense public output, not hidden supplier blocks.
        let index = content.len();
        match (protocol, block) {
            (WireApi::Responses, Block::WebSearch(search)) => content.push(search.item(true)?),
            (WireApi::Responses, Block::Text(text)) => {
                let annotations = response.citations.get(&block_index).map(|items| {
                    items.iter().map(citations::UrlCitation::responses_value).collect::<Vec<_>>()
                }).unwrap_or_default();
                content.push(json!({"type":"message","id":format!("msg_{}_{index}",response.id),"role":"assistant","status":"completed","content":[output_text(text, annotations)]}));
            }
            (WireApi::Responses, Block::Refusal(text)) => content.push(json!({"type":"message","id":format!("msg_{}_{index}",response.id),"role":"assistant","status":"completed","content":[{"type":"refusal","refusal":text}]})),
            (WireApi::Responses, Block::ToolCall { id, name, arguments }) => {
                let target = client_tools.get(name);
                let client_name = target.map_or(name.as_str(), |target| target.name.as_str());
                let mut item = if target.is_some_and(|target| target.kind == ResponsesToolKind::ToolSearch) {
                    json!({"type":"tool_search_call","id":format!("tsc_{}_{index}",response.id),"call_id":id,
                        "execution":"client","arguments":serde_json::from_str::<Value>(arguments).map_err(|_| AdapterError::upstream_response_invalid())?,"status":"completed"})
                } else if target.is_some_and(|target| target.kind == ResponsesToolKind::Custom) {
                    json!({
                        "type": "custom_tool_call",
                        "id": super::super::contracts::custom_tool_item_id(id),
                        "call_id": id,
                        "name": client_name,
                        "input": custom_tool_input(arguments)?,
                        "status": "completed"
                    })
                } else {
                    json!({"type":"function_call","id":format!("fc_{}_{index}",response.id),"call_id":id,"name":client_name,"arguments":arguments,"status":if serde_json::from_str::<Value>(arguments).is_err() { "incomplete" } else { "completed" }})
                };
                if let Some(namespace) = target.and_then(|target| target.namespace.as_deref()) {
                    item["namespace"] = namespace.into();
                }
                content.push(item);
            }
            (WireApi::Responses, Block::Reasoning(reasoning)) => content.push(json!({"type":"reasoning","id":format!("rs_{}_{index}",response.id),"summary":[{"type":"summary_text","text":reasoning}]})),
            (WireApi::ChatCompletions, Block::Text(text_value)) => text.push_str(text_value),
            (WireApi::ChatCompletions, Block::Reasoning(reasoning_value)) => {
                reasoning.push_str(reasoning_value)
            }
            (WireApi::ChatCompletions, Block::Refusal(text)) => refusal.push_str(text),
            (WireApi::ChatCompletions, Block::ToolCall { id, name, arguments }) => calls.push(json!({"id":id,"type":"function","function":{"name":name,"arguments":arguments}})),
            (WireApi::Messages, Block::Text(text)) => content.push(json!({"type":"text","text":text})),
            (WireApi::Messages, Block::Refusal(text)) => content.push(json!({"type":"text","text":text})),
            // This is a public summary for the client, not signed Anthropic
            // state. Original upstream blocks stay in the scoped continuation.
            (WireApi::Messages, Block::Reasoning(text)) => content.push(json!({"type":"thinking","thinking":text})),
            (WireApi::Messages, Block::ToolCall { id, name, arguments }) => content.push(json!({"type":"tool_use","id":id,"name":name,"input":serde_json::from_str::<Value>(arguments).map_err(|_| AdapterError::upstream_response_invalid())?})),
            (WireApi::Gemini, Block::Text(text)) => content.push(json!({"text":text})),
            (WireApi::Gemini, Block::Refusal(text)) => content.push(json!({"text":text})),
            (WireApi::Gemini, Block::Reasoning(text)) => content.push(json!({"text":text,"thought":true})),
            (WireApi::Gemini, Block::ToolCall { id, name, arguments }) => content.push(json!({"functionCall":{"id":id,"name":name,"args":serde_json::from_str::<Value>(arguments).map_err(|_| AdapterError::upstream_response_invalid())?}})),
            _ => return Err(AdapterError::upstream_response_invalid()),
        }
    }
    Ok(match protocol {
        WireApi::GeminiInteractions => unreachable!("rendered as steps above"),
        WireApi::Responses => {
            let incomplete = matches!(response.finish, Finish::Length | Finish::Filter);
            json!({"id":response.id,"object":"response","model":model,"status":if incomplete { "incomplete" } else { "completed" },
                "output":content,"usage":usage,"error":null,"incomplete_details":if incomplete { json!({"reason":if response.finish == Finish::Length { "max_output_tokens" } else { "content_filter" }}) } else { Value::Null }})
        }
        WireApi::ChatCompletions => {
            let mut message = json!({"role":"assistant","content":if text.is_empty() && (!calls.is_empty() || response.finish == Finish::Filter) { Value::Null } else { text.into() }});
            if !calls.is_empty() {
                message["tool_calls"] = calls.into();
            }
            if !reasoning.is_empty() {
                message["reasoning_content"] = reasoning.into();
            }
            if response.finish == Finish::Refusal || !refusal.is_empty() {
                message["refusal"] = refusal.into();
            }
            let annotations = citations::chat_annotations(response)?;
            if !annotations.is_empty() {
                message["annotations"] = annotations.into();
            }
            json!({"id":response.id,"object":"chat.completion","model":model,"choices":[{"index":0,"message":message,"finish_reason":finish_value(protocol,response.finish),"logprobs":null}],"usage":usage})
        }
        WireApi::Messages => {
            json!({"id":response.id,"type":"message","role":"assistant","model":model,"content":content,"stop_reason":finish_value(protocol,response.finish),"stop_sequence":null,"usage":usage})
        }
        WireApi::Gemini => {
            json!({"responseId":response.id,"modelVersion":model,"candidates":[{"index":0,"content":{"role":"model","parts":content},"finishReason":finish_value(protocol,response.finish)}],"usageMetadata":usage})
        }
    })
}

pub(super) fn output_text(text: &str, annotations: Vec<Value>) -> Value {
    json!({"type":"output_text","text":text,"annotations":annotations,"logprobs":[]})
}

fn generation_usage(protocol: WireApi, usage: &Usage) -> Value {
    if !matches!(protocol, WireApi::Responses | WireApi::ChatCompletions) {
        return usage_value(protocol, usage);
    }
    // OpenAI clients require the three totals together. Do not manufacture
    // missing observations or change a total reported by the upstream.
    let Some((input, output)) = usage.input.zip(usage.output) else {
        return Value::Null;
    };
    let Some(total) = usage.total.or_else(|| input.checked_add(output)) else {
        return Value::Null;
    };
    let mut value = usage_value(protocol, usage);
    value["total_tokens"] = total.into();
    value
}

fn custom_tool_input(arguments: &str) -> AdapterResult<String> {
    let input: Value =
        serde_json::from_str(arguments).map_err(|_| AdapterError::upstream_response_invalid())?;
    super::super::messages::custom_tool_input(&input).map(str::to_owned)
}

pub(super) fn finish_value(protocol: WireApi, finish: Finish) -> &'static str {
    match (protocol, finish) {
        (WireApi::GeminiInteractions, finish) => interactions::status(finish),
        (WireApi::ChatCompletions, Finish::Stop | Finish::Refusal) => "stop",
        (WireApi::ChatCompletions, Finish::Tools) => "tool_calls",
        (WireApi::ChatCompletions, Finish::Length) => "length",
        (WireApi::ChatCompletions, Finish::Filter) => "content_filter",
        (WireApi::Messages, Finish::Stop) => "end_turn",
        (WireApi::Messages, Finish::Tools) => "tool_use",
        (WireApi::Messages, Finish::Length) => "max_tokens",
        (WireApi::Messages, Finish::Filter | Finish::Refusal) => "refusal",
        (WireApi::Gemini, Finish::Stop | Finish::Tools) => "STOP",
        (WireApi::Gemini, Finish::Length) => "MAX_TOKENS",
        (WireApi::Gemini, Finish::Filter | Finish::Refusal) => "SAFETY",
        (WireApi::Responses, _) => "completed",
    }
}
