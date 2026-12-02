use super::{
    ClaudeCache, GeminiText, HostedRequestError, ResponsesCache, Uri, Value, WireApi, each,
    gemini_content, json, message_history, nonempty_text, only, request_json, responses_message,
};
use crate::{is_hosted_bare_model_id, is_hosted_model_id};

/// Validate the native text body before forwarding its original bytes.
pub fn hosted_token_count_model(
    wire: WireApi,
    uri: &Uri,
    raw: &[u8],
) -> Result<String, HostedRequestError> {
    if uri.query().is_some() {
        return Err(HostedRequestError::Invalid);
    }
    let value = request_json(raw)?;
    let model = match wire {
        WireApi::Responses if uri.path() == "/v1/responses/input_tokens" => responses(&value),
        WireApi::Messages if uri.path() == "/v1/messages/count_tokens" => claude(&value),
        WireApi::Gemini => gemini(uri.path(), &value),
        _ => None,
    };
    model.map(str::to_owned).ok_or(HostedRequestError::Invalid)
}

fn responses(value: &Value) -> Option<&str> {
    only(value, &["model", "input", "instructions"])?;
    let model = value["model"]
        .as_str()
        .filter(|id| is_hosted_model_id(id))?;
    let instructions = &value["instructions"];
    (instructions.is_string() || instructions.is_null()).then_some(())?;
    let input = &value["input"];
    if input.is_string() {
        nonempty_text(input)?;
    } else {
        let mut cache = ResponsesCache::new(None)?;
        each(input, |item| responses_message(item, &mut cache))?;
        (cache.policy() == 0).then_some(())?;
    }
    Some(model)
}

fn claude(value: &Value) -> Option<&str> {
    only(value, &["model", "messages", "system", "cache_control"])?;
    let model = value["model"]
        .as_str()
        .filter(|id| is_hosted_bare_model_id(id))?;
    let mut cache = ClaudeCache::default();
    message_history(value, &mut cache)?;
    (!cache.has_breakpoints() && value["cache_control"].is_null()).then_some(model)
}

fn gemini<'a>(path: &'a str, value: &Value) -> Option<&'a str> {
    let model = path
        .strip_prefix("/v1beta/models/")?
        .strip_suffix(":countTokens")
        .filter(|id| is_hosted_bare_model_id(id))?;
    let request = if let Some(request) = value.get("generateContentRequest") {
        only(value, &["generateContentRequest"])?;
        only(request, &["model", "contents", "systemInstruction"])?;
        (request["model"].as_str()?.strip_prefix("models/")? == model).then_some(())?;
        if let Some(system) = request.get("systemInstruction") {
            gemini_content(system, GeminiText::Instruction)?;
        }
        request
    } else {
        only(value, &["contents"])?;
        value
    };
    each(&request["contents"], |value| {
        gemini_content(value, GeminiText::Conversation)
    })?;
    Some(model)
}

/// Return only the documented count, never supplier metadata or echoed input.
pub fn hosted_token_count_reply(wire: WireApi, raw: &[u8]) -> Option<Value> {
    let field = match wire {
        WireApi::Responses | WireApi::Messages => "input_tokens",
        WireApi::Gemini => "totalTokens",
        _ => return None,
    };
    let reply = crate::strict_json::parse_slice(raw).ok()?;
    if reply.get("error").is_some() {
        return None;
    }
    let count = i32::try_from(reply.get(field)?.as_u64()?).ok()?;
    if wire == WireApi::Responses {
        return (reply["object"] == "response.input_tokens")
            .then(|| json!({"object":"response.input_tokens","input_tokens":count}));
    }
    Some(json!({(field):count}))
}
