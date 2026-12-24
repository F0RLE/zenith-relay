use super::{Deserialize, Message, Result, UNSUPPORTED, Value, id, metadata, next_turn_index};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    model: String,
    messages: Vec<Turn>,
    #[serde(default)]
    stream: bool,
    stream_options: Option<StreamOptions>,
    max_tokens: Option<u32>,
    max_completion_tokens: Option<u32>,
    temperature: Option<f64>,
    top_p: Option<f64>,
    tools: Option<Vec<Tool>>,
    tool_choice: Option<String>,
    n: Option<u32>,
    store: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Turn {
    role: String,
    content: Option<Value>,
    tool_calls: Option<Vec<Invocation>>,
    tool_call_id: Option<String>,
    reasoning_content: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invocation {
    id: String,
    r#type: String,
    function: Arguments,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    name: String,
    arguments: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tool {
    r#type: String,
    function: Definition,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    name: String,
    description: Option<String>,
    parameters: Value,
}

fn content(turn: &Turn) -> Result<String> {
    match &turn.content {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(Value::Array(parts)) => {
            let mut text = String::new();
            for part in parts {
                if part["type"] != "text" || part.as_object().is_none_or(|m| m.len() != 2) {
                    return Err(UNSUPPORTED);
                }
                text.push_str(part["text"].as_str().ok_or(UNSUPPORTED)?);
            }
            Ok(text)
        }
        None if turn.tool_calls.as_ref().is_some_and(|c| !c.is_empty()) => Ok(String::new()),
        _ => Err(UNSUPPORTED),
    }
}

struct PromptSummary {
    last_source: Option<u8>,
    previous_source: Option<u8>,
    prompt_count: usize,
}

fn prompts(request: &mut Message, turns: Vec<Turn>) -> Result<PromptSummary> {
    let mut pending = HashSet::new();
    let mut systems = vec![];
    let mut users = 0;
    let mut summary = PromptSummary {
        last_source: None,
        previous_source: None,
        prompt_count: 0,
    };
    for turn in turns {
        let text = content(&turn)?;
        if (turn.role == "tool") != turn.tool_call_id.is_some()
            || (turn.role != "assistant"
                && (turn.tool_calls.is_some() || turn.reasoning_content.is_some()))
            || (!pending.is_empty() && turn.role != "tool")
        {
            return Err(UNSUPPORTED);
        }
        let mut message = Message::default();
        let role = match turn.role.as_str() {
            "system" | "developer" if users == 0 => {
                systems.push(text);
                continue;
            }
            "user" => {
                users += 1;
                1
            }
            "assistant" => 2,
            "tool" => 4,
            _ => return Err(UNSUPPORTED),
        };
        summary.previous_source = summary.last_source;
        summary.last_source = Some(role);
        summary.prompt_count = summary.prompt_count.saturating_add(1);
        message.bytes(1, id());
        message.number(2, u64::from(role));
        message.bytes(3, text);
        for call in turn.tool_calls.unwrap_or_default() {
            if call.r#type != "function"
                || !crate::is_ascii_token(&call.function.name, 128)
                || !crate::is_ascii_token(&call.id, 256)
                || !super::complete_arguments(&call.function.arguments)
                || !pending.insert(call.id.clone())
            {
                return Err(UNSUPPORTED);
            }
            let mut tool = Message::default();
            tool.bytes(1, call.id);
            tool.bytes(2, call.function.name);
            tool.bytes(3, call.function.arguments);
            message.bytes(6, tool.0);
        }
        if let Some(call) = turn.tool_call_id {
            if !pending.remove(&call) {
                return Err(UNSUPPORTED);
            }
            message.bytes(7, call);
        }
        if let Some(thought) = turn.reasoning_content {
            message.bytes(11, thought);
        }
        request.bytes(3, message.0);
    }
    if users == 0 || !pending.is_empty() {
        return Err(UNSUPPORTED);
    }
    if !systems.is_empty() {
        request.bytes(2, systems.join("\n\n"));
    }
    Ok(summary)
}

fn devin_session_id(grant_session: &str, dialog: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"devin-session\0");
    digest.update(grant_session.as_bytes());
    digest.update([0]);
    digest.update(dialog.as_bytes());
    let digest = digest.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes).to_string()
}

pub(in super::super) fn encode(
    session: &str,
    device_key: &str,
    model: &str,
    body: Value,
    dialog: &str,
) -> Result<(bool, Vec<u8>)> {
    let input: Request = serde_json::from_value(body).map_err(|_| UNSUPPORTED)?;
    let temperature = input.temperature.unwrap_or(1.);
    let top_p = input.top_p.unwrap_or(0.95);
    let cap = input
        .max_tokens
        .or(input.max_completion_tokens)
        .unwrap_or(4096);
    if input.model != model
        || input.n.unwrap_or(1) != 1
        || input.store == Some(true)
        || input
            .stream_options
            .is_some_and(|opt| !input.stream || !opt.include_usage)
        || input
            .tool_choice
            .as_deref()
            .is_some_and(|choice| choice != "auto")
        || input.max_tokens.is_some() && input.max_completion_tokens.is_some()
        || cap == 0
        || !(0.0..=2.0).contains(&temperature)
        || !(0.0..=1.0).contains(&top_p)
    {
        return Err(UNSUPPORTED);
    }
    let mut request = Message(metadata(session, device_key));
    let summary = prompts(&mut request, input.messages)?;
    request.number(7, 5);
    let mut settings = Message::default();
    settings.number(1, 1);
    settings.number(2, cap.into());
    settings.number(3, 400);
    settings.double(5, temperature);
    settings.number(7, 40);
    settings.double(8, top_p);
    request.bytes(8, settings.0);
    for tool in input.tools.unwrap_or_default() {
        let def = tool.function;
        if tool.r#type != "function"
            || !crate::is_ascii_token(&def.name, 128)
            || !def.parameters.is_object()
        {
            return Err(UNSUPPORTED);
        }
        let mut schema = Message::default();
        schema.bytes(1, def.name);
        schema.bytes(2, def.description.unwrap_or_default());
        schema.bytes(3, def.parameters.to_string());
        request.bytes(10, schema.0);
    }
    let session_id = devin_session_id(session, dialog);
    let turn_index = next_turn_index(&session_id);
    let user_turn_boundary = summary.last_source == Some(1)
        && (turn_index == 0 || summary.prompt_count < 2 || summary.previous_source != Some(1));
    let mut info = Message::default();
    info.bytes(1, &session_id);
    if turn_index > 0 {
        info.number(2, turn_index);
    }
    info.number(3, 4);
    if user_turn_boundary {
        info.number(4, 14);
    }
    request.bytes(15, info.0);
    request.bytes(16, &session_id);
    request.number(20, 1);
    request.bytes(21, model);
    Ok((input.stream, request.frame()?))
}
