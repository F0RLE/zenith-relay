use super::{
    BTreeSet, ClaudeCache, GeminiText, HostedRequestError, ResponsesCache, Uri, Value, WireApi,
    each, gemini_content, hosted_text_path, http_features::Extensions, json, messages,
    nonempty_text, only, request_json, responses_message,
};
use crate::{
    ProtocolFeature, is_hosted_bare_model_id, is_hosted_model_id,
    protocol::token_counts::{native_input_token_count, native_input_token_count_url},
    providers::claude,
};
use reqwest::header;
use url::Url;

/// Keep the validated bytes and their required capabilities together until
/// the host claims the read. A count can never become a generation.
pub struct HostedTokenCount {
    model: String,
    message_features: Option<BTreeSet<ProtocolFeature>>,
    wire: WireApi,
    body: axum::body::Bytes,
    input_bytes: usize,
    claude: claude::Generation,
}

fn validate<'a>(
    wire: WireApi,
    uri: &'a Uri,
    body: &'a Value,
    beta: Option<&str>,
) -> Option<(&'a str, Option<Extensions>)> {
    match (wire, uri.path(), uri.query()) {
        (WireApi::Responses, "/v1/responses/input_tokens", None) => Some((responses(body)?, None)),
        (WireApi::Messages, "/v1/messages/count_tokens", None | Some("beta=true")) => {
            if uri.query().is_some() && beta.is_none() {
                return None;
            }
            let (model, features, marked) = messages_count(body)?;
            let direct = beta.is_some() || marked || !features.required.is_empty();
            Some((model, direct.then_some(features)))
        }
        (WireApi::Gemini, path, None) => Some((gemini(path, body)?, None)),
        _ => None,
    }
}

impl HostedTokenCount {
    pub fn parse(
        wire: WireApi,
        uri: &Uri,
        body: axum::body::Bytes,
        beta: Option<&str>,
    ) -> Result<Self, HostedRequestError> {
        let value = request_json(&body)?;
        let (model, message_features) =
            validate(wire, uri, &value, beta).ok_or(HostedRequestError::Invalid)?;
        let input_bytes = body
            .len()
            .checked_add(message_features.as_ref().map_or(0, |v| v.reserve_padding))
            .ok_or(HostedRequestError::Invalid)?;
        let claude = if message_features.is_some() {
            let flags = claude::Generation::for_count(&value);
            if beta.is_some_and(|header| !flags.accepts_count_beta(header)) {
                return Err(HostedRequestError::Invalid);
            }
            flags
        } else {
            claude::Generation::default()
        };
        Ok(Self {
            wire,
            model: model.into(),
            message_features: message_features.map(|v| v.required),
            input_bytes,
            claude,
            body,
        })
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn input_bytes(&self) -> usize {
        self.input_bytes
    }

    /// Some(empty) requires a direct route, but no tool or thinking support.
    pub fn message_features(&self) -> Option<&BTreeSet<ProtocolFeature>> {
        self.message_features.as_ref()
    }

    pub fn request(
        &self,
        client: &reqwest::Client,
        supplier: &crate::ProviderSource,
    ) -> Option<reqwest::Request> {
        let wire = supplier.wire_api;
        if wire != self.wire || !supplier.models.contains(&self.model) {
            return None;
        }
        let base = &supplier.base_url;
        let endpoint = hosted_token_count_url(wire, base, &self.model)?;
        let direct =
            wire == WireApi::Messages && claude::is_messages_endpoint(&Url::parse(base).ok()?);
        if !direct && self.message_features.is_some() {
            return None;
        }
        let (name, credential) =
            crate::source_api_key_header_for(base, wire, &supplier.api_key).ok()?;
        let mut headers = header::HeaderMap::new();
        super::super::apply_hosted_text_headers(wire, &mut headers);
        if direct {
            self.claude.apply(&mut headers);
        }
        let mut request = client
            .post(endpoint)
            .headers(headers)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json")
            .body(self.body.clone());
        if direct {
            // Token counts never return tool calls to decode.
            (request, _) =
                claude::Executor::native(name == header::AUTHORIZATION).prepare(request)?;
        }
        request.header(name, credential).build().ok()
    }
}

/// Use the qualified endpoint without applying Desktop source URL overrides.
pub fn hosted_token_count_url(wire: WireApi, qualified_endpoint: &str, model: &str) -> Option<Url> {
    let mut endpoint = Url::parse(qualified_endpoint).ok()?;
    if wire == WireApi::Gemini && crate::providers::vertex::is_root(qualified_endpoint) {
        if !is_hosted_bare_model_id(model) {
            return None;
        }
        endpoint
            .path_segments_mut()
            .ok()?
            .pop_if_empty()
            .push("models")
            .push(&format!("{model}:generateContent"));
        return native_input_token_count_url(wire, endpoint);
    }
    match (wire, endpoint.path()) {
        (WireApi::Responses, "/v1")
        | (WireApi::Messages, "/v1/messages")
        | (WireApi::Gemini, "/v1beta") => {}
        _ => return None,
    }
    endpoint.set_path(&hosted_text_path(wire, model, false)?);
    native_input_token_count_url(wire, endpoint)
}

/// Validate the native text body before forwarding its original bytes.
pub fn hosted_token_count_model(
    wire: WireApi,
    uri: &Uri,
    raw: &[u8],
) -> Result<String, HostedRequestError> {
    validate(wire, uri, &request_json(raw)?, None)
        .map(|(model, _)| model.to_owned())
        .ok_or(HostedRequestError::Invalid)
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

fn messages_count(value: &Value) -> Option<(&str, Extensions, bool)> {
    messages::fields(value, &[])?;
    let model = value["model"]
        .as_str()
        .filter(|id| is_hosted_bare_model_id(id))?;
    let mut cache = ClaudeCache::default();
    let features = messages::history(value, &mut cache)?;
    let marked = cache.policy(value.get("cache_control"))? != 0;
    Some((model, features, marked))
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
    let reply = crate::strict_json::parse_slice(raw).ok()?;
    if reply.get("error").is_some() {
        return None;
    }
    let (field, count) = native_input_token_count(wire, &reply)?;
    let count = i32::try_from(count).ok()?;
    if wire == WireApi::Responses {
        return (reply["object"] == "response.input_tokens")
            .then(|| json!({"object":"response.input_tokens",(field):count}));
    }
    Some(json!({(field):count}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosted_token_count_url_keeps_the_qualified_origin_and_protocol() {
        let origin = "http://127.0.0.1:8000";
        for (wire, path, count) in [
            (WireApi::Responses, "/v1", "/v1/responses/input_tokens"),
            (
                WireApi::Messages,
                "/v1/messages",
                "/v1/messages/count_tokens",
            ),
            (
                WireApi::Gemini,
                "/v1beta",
                "/v1beta/models/fixture:countTokens",
            ),
        ] {
            assert_eq!(
                hosted_token_count_url(wire, &format!("{origin}{path}"), "fixture")
                    .unwrap()
                    .as_str(),
                format!("{origin}{count}")
            );
        }
        for (wire, path, model) in [
            (WireApi::Responses, "/v1/messages", "fixture"),
            (WireApi::Messages, "/v1", "fixture"),
            (WireApi::Gemini, "/v1beta", "../fixture"),
            (WireApi::Gemini, "/v1", "fixture"),
            (WireApi::GeminiInteractions, "/v1/interactions", "fixture"),
        ] {
            assert!(hosted_token_count_url(wire, &format!("{origin}{path}"), model).is_none());
        }
    }

    #[test]
    fn hosted_token_count_projects_only_the_bounded_count() {
        for (wire, raw, expected) in [
            (
                WireApi::Responses,
                r#"{"object":"response.input_tokens","input_tokens":0,"extra":true}"#,
                json!({"object":"response.input_tokens","input_tokens":0}),
            ),
            (
                WireApi::Messages,
                r#"{"input_tokens":2147483647,"extra":true}"#,
                json!({"input_tokens": i32::MAX}),
            ),
            (
                WireApi::Gemini,
                r#"{"totalTokens":0,"cachedContentTokenCount":0}"#,
                json!({"totalTokens":0}),
            ),
        ] {
            assert_eq!(
                hosted_token_count_reply(wire, raw.as_bytes()),
                Some(expected)
            );
        }
    }

    #[test]
    fn hosted_token_count_rejects_ambiguous_or_out_of_range_replies() {
        for (wire, raw) in [
            (
                WireApi::Responses,
                r#"{"object":"response","input_tokens":1}"#,
            ),
            (WireApi::Responses, r#"{"input_tokens":1}"#),
            (WireApi::Messages, r#"{"input_tokens":2147483648}"#),
            (WireApi::Messages, r#"{"input_tokens":1,"error":null}"#),
            (WireApi::Gemini, r#"{"totalTokens":1,"totalTokens":2}"#),
        ] {
            assert_eq!(hosted_token_count_reply(wire, raw.as_bytes()), None);
        }
    }
}
