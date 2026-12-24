use super::{HOSTED_TEXT_BODY_BYTES, HostedGeminiContinuation};
use crate::{WireApi, is_hosted_bare_model_id, is_hosted_model_id, protocol::message_threads};
use axum::http::{HeaderMap, Uri};
use ring::hmac;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

mod cache;
mod default_limit;
mod gemini_tools;
mod history;
mod http_features;
mod messages;
mod replay;
mod socket;
mod text_modes;
mod token_count;
use cache::{ClaudeCache, ResponsesCache, scope_key};
pub use history::HostedResponsesHistory;
pub use replay::{HostedResponsesPrefix, HostedResponsesReplay};
pub use token_count::{
    HostedTokenCount, hosted_token_count_model, hosted_token_count_reply, hosted_token_count_url,
};

pub const MESSAGES_DEFAULT_VERSION: &str = crate::providers::claude::DEFAULT_VERSION;
pub const MESSAGES_VERSION: &str = message_threads::VERSION;
pub const MESSAGES_THREAD_BETA: &str = message_threads::BETA;

// Bound the allocation for dense arrays and tool schemas before building a DOM.
const MAX_JSON_VALUES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostedRequestError {
    Invalid,
    TooLarge,
}

impl HostedRequestError {
    pub const fn wire_failure(self) -> (u16, &'static str) {
        match self {
            Self::Invalid => (400, "relay_invalid_request"),
            Self::TooLarge => (413, "relay_request_too_large"),
        }
    }
}

fn check_size(body: &[u8]) -> Result<(), HostedRequestError> {
    if body.len() > HOSTED_TEXT_BODY_BYTES {
        return Err(HostedRequestError::TooLarge);
    }
    Ok(())
}

fn request_json(raw: &[u8]) -> Result<Value, HostedRequestError> {
    check_size(raw)?;
    crate::strict_json::parse_bounded_slice(raw, MAX_JSON_VALUES)
        .map_err(|_| HostedRequestError::Invalid)
}

fn check_normalized(body: &[u8]) -> Result<(), HostedRequestError> {
    check_size(body)?;
    // A JSON tree with N values takes at least 2*N-1 bytes. Skip the walk for
    // short, already-serialized requests.
    if body.len() > 2 * MAX_JSON_VALUES {
        crate::strict_json::validate_bounded_slice(body, MAX_JSON_VALUES)
            .map_err(|_| HostedRequestError::Invalid)?;
    }
    Ok(())
}

/// Hosted uses a bounded subset of each native body, not the LAN adapters'
/// full request surface. The same parser guards admission and the send fence.
pub struct HostedTextRequest {
    pub wire: WireApi,
    pub reasoning: Option<crate::usage::ReasoningLevel>,
    pub model: String,
    pub input_bytes: usize,
    http_features: BTreeSet<crate::ProtocolFeature>,
    http_conversion: bool,
    pub(super) tool_history: bool,
    /// The billable output bound. Zero for a qualified generation-free turn.
    pub max_output_tokens: u32,
    pub stream: bool,
    /// Zero for legacy requests; 1/2 for short/long writes, OR-able. 4 means
    /// explicit cache controls with no writable breakpoint.
    pub cache_policy: i16,
    pub(super) cache_prewarm: bool,
    pub(super) gemini_can_stop_empty: bool,
    cache_routing_key: Option<[u8; 32]>,
    pub(super) dialog: Option<[u8; 32]>,
    gemini_cache: Option<String>,
    gemini_continuation: Option<HostedGeminiContinuation>,
    stored_interaction: bool,
    message_thread: Option<HostedMessageThread>,
    pub(super) claude: crate::providers::claude::Generation,
    body: Vec<u8>,
}

pub enum HostedMessageThread {
    Create,
    Continue(String),
}

impl HostedMessageThread {
    pub fn previous(&self) -> Option<&str> {
        match self {
            Self::Create => None,
            Self::Continue(id) => Some(id),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Responses {
    model: String,
    input: ResponsesInput,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<u32>,
    #[serde(default)]
    stream: bool,
    #[serde(default)]
    store: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_options: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parallel_tool_calls: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    include: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum ResponsesInput {
    Text(#[serde(serialize_with = "serialize_input_text")] String),
    History(Vec<Value>),
}

fn serialize_input_text<S: serde::Serializer>(text: &str, out: S) -> Result<S::Ok, S::Error> {
    // Large plain inputs need not go through the serializer's per-byte escape
    // loop. Reject escapes up front and let serde_json validate the entire
    // literal, including control characters. Never forward a client fragment.
    if text.len() >= 64 * 1024 && memchr::memchr3(b'\\', b'"', b'\n', text.as_bytes()).is_none() {
        let quoted = format!("\"{text}\"");
        if let Ok(literal) = serde_json::from_str::<&serde_json::value::RawValue>(&quoted) {
            return literal.serialize(out);
        }
    }
    out.serialize_str(text)
}

/// Transport fields are consumed here and never forwarded to the HTTP source.
pub struct HostedSocketTurn {
    pub text: HostedTextRequest,
    pub stream_id: Option<String>,
    pub operation: Option<String>,
    pub previous_response_id: Option<String>,
    pub previous_response_id_omitted: bool,
}

impl HostedTextRequest {
    /// Transport qualification flags: continuation, client tools, native
    /// reasoning features, and connection warmup.
    pub fn websocket_terms(&self, key: &hmac::Key) -> Option<(i16, hmac::Tag)> {
        let body: Value = serde_json::from_slice(self.body()).ok()?;
        if body["type"] != "response.create" {
            return None;
        }
        let options = &body["prompt_cache_options"];
        let bytes = canonical(json!([
            body["prompt_cache_key"],
            options["mode"].as_str().unwrap_or("implicit"),
            options["ttl"].as_str().unwrap_or("30m")
        ]))?;
        let mut mac = hmac::Context::with_key(key);
        mac.update(b"responses-websocket-namespace-v1\0");
        mac.update(&bytes);
        Some((socket::features(&body), mac.sign()))
    }
}

pub struct HostedSocketRejection {
    pub stream_id: Option<String>,
    pub status: u16,
    pub code: &'static str,
    pub param: Option<&'static str>,
}

impl HostedSocketRejection {
    fn body(error: HostedRequestError, stream_id: Option<String>) -> Self {
        let (status, code) = error.wire_failure();
        Self {
            stream_id,
            status,
            code,
            param: None,
        }
    }
}

impl HostedSocketTurn {
    pub fn parse(raw: &[u8], key: &hmac::Key) -> Result<Self, HostedSocketRejection> {
        Self::parse_mode(raw, Some(key), false)
    }

    pub fn parse_native(raw: &[u8], key: &hmac::Key) -> Result<Self, HostedSocketRejection> {
        Self::parse_mode(raw, Some(key), true)
    }

    pub(super) fn revalidate_native(raw: &[u8]) -> Option<Self> {
        Self::parse_mode(raw, None, true)
            .ok()
            .filter(|turn| turn.operation.is_none())
    }

    fn parse_mode(
        raw: &[u8],
        key: Option<&hmac::Key>,
        native: bool,
    ) -> Result<Self, HostedSocketRejection> {
        let invalid = || HostedSocketRejection::body(HostedRequestError::Invalid, None);
        let mut value =
            request_json(raw).map_err(|error| HostedSocketRejection::body(error, None))?;
        let fields = value.as_object_mut().ok_or_else(invalid)?;
        let stream_id = match fields.shift_remove("stream_id") {
            None => None,
            Some(Value::String(id))
                if (1..=256).contains(&id.len())
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b)) =>
            {
                Some(id)
            }
            _ => {
                return Err(HostedSocketRejection {
                    code: "invalid_stream_id",
                    param: Some("stream_id"),
                    ..invalid()
                });
            }
        };
        let reject = |code, param| HostedSocketRejection {
            stream_id: stream_id.clone(),
            status: 400,
            code,
            param,
        };
        if fields.shift_remove("type").as_ref().and_then(Value::as_str) != Some("response.create") {
            return Err(reject("relay_invalid_request", Some("type")));
        }
        if fields.contains_key("stream") || fields.contains_key("background") {
            return Err(reject("relay_invalid_request", None));
        }
        let previous_response_id_omitted = !fields.contains_key("previous_response_id");
        let previous_response_id = match fields.shift_remove("previous_response_id") {
            None | Some(Value::Null) => None,
            Some(Value::String(id)) if crate::is_ascii_token(&id, 256) => Some(id),
            _ => {
                return Err(reject(
                    "relay_invalid_request",
                    Some("previous_response_id"),
                ));
            }
        };
        let generate = match fields.shift_remove("generate") {
            None => None,
            Some(Value::Bool(generate)) if native || generate => Some(generate),
            _ => return Err(reject("relay_invalid_request", Some("generate"))),
        };
        let operation = match fields.shift_remove("relay_idempotency_key") {
            None => None,
            Some(Value::String(key)) if hosted_operation_key(&key) => Some(key),
            _ => {
                return Err(reject(
                    "relay_invalid_request",
                    Some("relay_idempotency_key"),
                ));
            }
        };
        let text = if native {
            socket::body(value, key, generate, previous_response_id.as_deref())
        } else {
            // The HTTP bridge only supports text and an empty tool declaration.
            if ["tool_choice", "parallel_tool_calls", "reasoning", "include"]
                .iter()
                .any(|field| fields.contains_key(*field))
                || fields.get("tools").is_some_and(Value::is_null)
            {
                return Err(reject("relay_invalid_request", None));
            }
            fields.insert("stream".into(), Value::Bool(true));
            HostedTextRequest::responses_for_key(value, key)
                .filter(|request| request.http_features.is_empty())
        }
        .ok_or_else(|| reject("relay_invalid_request", None))?;
        check_normalized(text.body())
            .map_err(|error| HostedSocketRejection::body(error, stream_id.clone()))?;
        Ok(Self {
            text,
            stream_id,
            operation,
            previous_response_id,
            previous_response_id_omitted,
        })
    }
}

pub fn hosted_operation_key(value: &str) -> bool {
    (1..=128).contains(&value.len()) && value.bytes().all(|c| c.is_ascii_graphic())
}

impl HostedTextRequest {
    /// Extensions that require a matching HTTP supplier, never a socket profile.
    pub fn http_features(&self) -> &BTreeSet<crate::ProtocolFeature> {
        &self.http_features
    }

    /// Request-side eligibility only. No source, credential or capability
    /// is inferred from the client payload.
    pub fn supports_http_conversion(&self) -> bool {
        self.http_conversion
    }

    /// Beta headers are assertions about the bound body, not additional
    /// authority. The worker derives the upstream flags from that same body.
    pub fn accepts_messages_beta(&self, beta: Option<&str>) -> bool {
        if self.message_thread.is_some() {
            return beta == Some(MESSAGES_THREAD_BETA);
        }
        beta.is_none_or(|value| {
            value
                .split(',')
                .all(|flag| self.claude.accepts(flag.trim()))
        })
    }

    pub fn parse(uri: &Uri, raw: &[u8]) -> Option<Self> {
        Self::parse_with_namespace(uri, raw, None, &HeaderMap::new()).ok()
    }

    /// Scope a caller's cache label to its authenticated API key before binding
    /// the payload. Revalidation of the prepared bytes must not scope it again.
    pub fn parse_for_key(
        uri: &Uri,
        raw: &[u8],
        key: &hmac::Key,
    ) -> Result<Self, HostedRequestError> {
        Self::parse_http(uri, raw, key, &HeaderMap::new())
    }

    pub fn parse_http(
        uri: &Uri,
        raw: &[u8],
        key: &hmac::Key,
        headers: &HeaderMap,
    ) -> Result<Self, HostedRequestError> {
        let text = Self::parse_with_namespace(uri, raw, Some(key), headers)?;
        Self::bind_http(text, key, headers)
    }

    /// For installations that explicitly publish a default. The chosen cap
    /// enters the native body *before* validation, sizing and the send seal.
    pub fn parse_http_with_default(
        uri: &Uri,
        raw: &[u8],
        key: &hmac::Key,
        headers: &HeaderMap,
        choose: impl FnOnce(WireApi, &str, bool, Option<crate::usage::ReasoningLevel>) -> u32,
    ) -> Result<(Self, bool), HostedRequestError> {
        let mut value = request_json(raw)?;
        let applied = default_limit::fill(uri, &mut value, choose);
        let text = Self::validate_body(uri, value, Some(key), headers)?;
        Ok((Self::bind_http(text, key, headers)?, applied))
    }

    fn bind_http(
        mut text: Self,
        key: &hmac::Key,
        headers: &HeaderMap,
    ) -> Result<Self, HostedRequestError> {
        if matches!(text.wire, WireApi::Gemini | WireApi::GeminiInteractions)
            || text.supports_http_conversion()
        {
            let identity = crate::gateway::request::client_request_identity(headers, &Value::Null);
            if let Some(context) = identity.context_id.filter(|_| identity.explicit_dialog) {
                let mut mac = hmac::Context::with_key(key);
                if text.wire == WireApi::Gemini {
                    mac.update(b"hosted-gemini-dialog-v1\0");
                } else {
                    mac.update(b"hosted-converted-dialog-v1\0");
                    mac.update(text.wire.as_str().as_bytes());
                    mac.update(b"\0");
                }
                mac.update(context.as_bytes());
                text.dialog = Some(
                    mac.sign()
                        .as_ref()
                        .try_into()
                        .map_err(|_| HostedRequestError::Invalid)?,
                );
            }
        }
        if text.stored_interaction {
            let dialog = text.dialog.ok_or(HostedRequestError::Invalid)?;
            let body = request_json(text.body())?;
            text.gemini_continuation = Some(
                HostedGeminiContinuation::interaction(&body, dialog, key)
                    .ok_or(HostedRequestError::Invalid)?,
            );
        }
        Ok(text)
    }

    fn parse_with_namespace(
        uri: &Uri,
        raw: &[u8],
        key: Option<&hmac::Key>,
        headers: &HeaderMap,
    ) -> Result<Self, HostedRequestError> {
        Self::validate_body(uri, request_json(raw)?, key, headers)
    }

    fn validate_body(
        uri: &Uri,
        value: Value,
        key: Option<&hmac::Key>,
        headers: &HeaderMap,
    ) -> Result<Self, HostedRequestError> {
        let text = Self::normalize(uri, value, key, headers).ok_or(HostedRequestError::Invalid)?;
        check_normalized(text.body())?;
        Ok(text)
    }

    fn normalize(
        uri: &Uri,
        mut value: Value,
        key: Option<&hmac::Key>,
        headers: &HeaderMap,
    ) -> Option<Self> {
        let mut gemini_cache = None;
        let mut gemini_continuation = None;
        let mut stored_interaction = false;
        let mut gemini_can_stop_empty = false;
        let mut message_thread = None;
        let mut claude = Default::default();
        let mut extensions = http_features::Extensions::default();
        let mut routing_key = None;
        let http_conversion;
        let mut tool_history = false;
        let reasoning;
        let (wire, model, input_bytes, max_output_tokens, stream, cache_policy, body) =
            match (uri.path(), uri.query()) {
                ("/v1/responses", None) => return Self::responses_for_key(value, key),
                ("/v1/chat/completions", None) => {
                    let chat = text_modes::chat(&value, &mut extensions)?;
                    let stream = chat.stream;
                    http_conversion = chat.convertible;
                    tool_history = chat.tool_history;
                    reasoning = crate::gateway::request::latency_reasoning(
                        &value,
                        WireApi::ChatCompletions,
                    );
                    let input_bytes = if stream {
                        // Reserve for the metered upstream request even when the
                        // caller doesn't want the extra usage event.
                        text_modes::metered_chat(value.clone())?.len()
                    } else {
                        0
                    };
                    let body = text_modes::chat_body(value)?;
                    (
                        WireApi::ChatCompletions,
                        chat.model,
                        input_bytes.max(body.len()),
                        chat.cap,
                        stream,
                        0,
                        body,
                    )
                }
                ("/v1/interactions" | "/v1beta/interactions", None) => {
                    let mode = text_modes::interactions(&mut value, &mut extensions)?;
                    stored_interaction = value["store"] == true;
                    http_conversion = mode.convertible;
                    tool_history = mode.tool_history;
                    reasoning = crate::gateway::request::latency_reasoning(
                        &value,
                        WireApi::GeminiInteractions,
                    );
                    let body = if extensions.required.is_empty() {
                        canonical(value)?
                    } else {
                        serde_json::to_vec(&value).ok()?
                    };
                    (
                        WireApi::GeminiInteractions,
                        mode.model,
                        body.len(),
                        mode.cap,
                        mode.stream,
                        0,
                        body,
                    )
                }
                ("/v1/messages", query @ (None | Some("beta=true"))) => {
                    if let Some(fields) = value.get("thread") {
                        message_thread = Some(parse_message_thread(fields)?);
                    }
                    let (model, cap, stream, policy) = messages(&mut value, &mut extensions)?;
                    http_conversion = cap > 0
                        && message_thread.is_none()
                        && policy == 0
                        && value.get("stop_sequences").is_none()
                        && value["tool_choice"]
                            .get("disable_parallel_tool_use")
                            .is_none()
                        && extensions.required.iter().all(|feature| {
                            matches!(
                                feature,
                                crate::ProtocolFeature::FunctionTools
                                    | crate::ProtocolFeature::ToolChoice
                            )
                        });
                    // history() already paired every result with its unique
                    // preceding call. A converted turn also needs its issuer.
                    tool_history = value["messages"].as_array()?.iter().any(|message| {
                        message["content"].as_array().is_some_and(|parts| {
                            parts.iter().any(|part| part["type"] == "tool_result")
                        })
                    });
                    if let Some(key) = key
                        && message_thread.is_none()
                        && cap > 0
                    {
                        routing_key = cache::messages_routing_key(key, headers, &value);
                    }
                    // A session hint is local to this key, not provider identity.
                    value.as_object_mut()?.shift_remove("metadata");
                    if query.is_some()
                        && message_thread.is_none()
                        && extensions.required.is_empty()
                        && policy & cache::LONG == 0
                    {
                        return None;
                    }
                    claude = crate::providers::claude::Generation::with_cache_policy(
                        &value,
                        policy & cache::LONG != 0,
                    );
                    reasoning =
                        crate::gateway::request::latency_reasoning(&value, WireApi::Messages);
                    // A tool schema and signed assistant prefix are order-sensitive.
                    let body = if extensions.required.is_empty() {
                        canonical(value)?
                    } else {
                        serde_json::to_vec(&value).ok()?
                    };
                    (
                        WireApi::Messages,
                        model,
                        body.len().checked_add(extensions.reserve_padding)?,
                        cap,
                        stream,
                        policy,
                        body,
                    )
                }
                (path, query) => {
                    let (model, action) = path.strip_prefix("/v1beta/models/")?.split_once(':')?;
                    let stream = match (action, query) {
                        ("generateContent", None) => false,
                        ("streamGenerateContent", Some("alt=sse")) => true,
                        _ => return None,
                    };
                    if !is_hosted_bare_model_id(model) {
                        return None;
                    }
                    let (cap, can_stop_empty) = gemini(&mut value, &mut extensions)?;
                    http_conversion = gemini_tools::portable(&value);
                    if !extensions.required.is_empty() {
                        if !http_conversion {
                            return None;
                        }
                        tool_history = gemini_tools::history(&value)?;
                    }
                    reasoning = crate::gateway::request::latency_reasoning(&value, WireApi::Gemini);
                    gemini_can_stop_empty = can_stop_empty;
                    gemini_cache = value["cachedContent"].as_str().map(str::to_owned);
                    if let Some(key) = key {
                        gemini_continuation =
                            Some(HostedGeminiContinuation::new(model, &value, key)?);
                    }
                    let body = if extensions.required.is_empty() {
                        canonical(value)?
                    } else {
                        serde_json::to_vec(&value).ok()?
                    };
                    (
                        WireApi::Gemini,
                        model.to_owned(),
                        body.len(),
                        cap,
                        stream,
                        0,
                        body,
                    )
                }
            };
        let mut request = Self::checked(
            wire,
            model,
            input_bytes,
            max_output_tokens,
            stream,
            cache_policy,
            body,
        )?;
        request.gemini_cache = gemini_cache;
        request.reasoning = reasoning;
        request.gemini_continuation = gemini_continuation;
        request.stored_interaction = stored_interaction;
        request.gemini_can_stop_empty = gemini_can_stop_empty;
        request.message_thread = message_thread;
        request.claude = claude;
        request.http_features = extensions.required;
        request.http_conversion = http_conversion;
        request.tool_history = tool_history;
        request.cache_routing_key = routing_key;
        Some(request)
    }

    fn responses(value: Value) -> Result<Self, HostedRequestError> {
        let text = Self::responses_for_key(value, None).ok_or(HostedRequestError::Invalid)?;
        check_normalized(text.body())?;
        Ok(text)
    }

    fn responses_for_key(mut value: Value, key: Option<&hmac::Key>) -> Option<Self> {
        // Accept the documented reset sent with complete context. A non-null
        // reference is not a serializable piece of text history.
        if value
            .get("previous_response_id")
            .is_some_and(Value::is_null)
        {
            value.as_object_mut()?.shift_remove("previous_response_id");
        }
        if value.get("max_output_tokens").is_some_and(Value::is_null) {
            return None;
        }
        let mut v: Responses = serde_json::from_value(value).ok()?;
        if v.store || !is_hosted_model_id(&v.model) {
            return None;
        }
        if let Some(label) = &mut v.prompt_cache_key
            && let Some(scoped) = scope_key(label, key)?
        {
            *label = scoped;
        }
        let mut cache = ResponsesCache::new(v.prompt_cache_options.as_ref())?;
        let extensions = http_features::validate(&mut v, &mut cache)?;
        let cache_policy = cache.policy();
        if !extensions.required.is_empty() && (cache_policy != 0 || cache.prewarm) {
            return None;
        }
        let max_output_tokens = match (cache.prewarm, v.max_output_tokens) {
            (true, None) => 0,
            (false, Some(n @ 1..=1_000_000)) => n,
            _ => return None,
        };
        if let Some(options) = &mut v.prompt_cache_options {
            options.sort_all_objects();
        }
        let body = serde_json::to_vec(&v).ok()?;
        let input_bytes = match &v.input {
            ResponsesInput::Text(text) if text.is_empty() => return None,
            ResponsesInput::Text(text)
                if v.instructions.is_none()
                    && cache_policy == 0
                    && extensions.required.is_empty() =>
            {
                text.len()
            }
            _ => body.len().checked_add(extensions.reserve_padding)?,
        };
        let routing_key = key
            .zip(v.prompt_cache_key.as_deref())
            .and_then(|(key, label)| cache.routing_key(key, label, &v.model));
        let mut request = Self::checked(
            WireApi::Responses,
            v.model,
            input_bytes,
            max_output_tokens,
            v.stream,
            cache_policy,
            body,
        )?;
        request.cache_routing_key = routing_key;
        request.http_features = extensions.required;
        request.tool_history = matches!(&v.input, ResponsesInput::History(items)
            if items.iter().any(|item| item["type"] == "function_call_output"));
        request.http_conversion = max_output_tokens > 0
            && cache_policy == 0
            && v.prompt_cache_key.is_none()
            && v.prompt_cache_options.is_none()
            && v.parallel_tool_calls.is_none()
            && !v
                .tools
                .as_ref()
                .and_then(Value::as_array)
                .is_some_and(|tools| tools.iter().any(|tool| tool["strict"] == true))
            && request.http_features.iter().all(|feature| {
                matches!(
                    feature,
                    crate::ProtocolFeature::FunctionTools | crate::ProtocolFeature::ToolChoice
                )
            });
        if v.reasoning.is_some() {
            request.reasoning = crate::gateway::request::latency_reasoning(
                &json!({"reasoning":v.reasoning}),
                WireApi::Responses,
            );
        }
        Some(request)
    }

    fn checked(
        wire: WireApi,
        model: String,
        input_bytes: usize,
        max_output_tokens: u32,
        stream: bool,
        cache_policy: i16,
        body: Vec<u8>,
    ) -> Option<Self> {
        let prewarm = max_output_tokens == 0
            && !stream
            && matches!(wire, WireApi::Messages | WireApi::Responses)
            && (1..=3).contains(&cache_policy);
        (input_bytes > 0 && (prewarm || (1..=1_000_000).contains(&max_output_tokens))).then_some(
            Self {
                wire,
                reasoning: None,
                http_features: BTreeSet::new(),
                http_conversion: false,
                tool_history: false,
                model,
                input_bytes,
                max_output_tokens,
                stream,
                cache_policy,
                cache_prewarm: false,
                gemini_can_stop_empty: false,
                cache_routing_key: None,
                dialog: None,
                gemini_cache: None,
                gemini_continuation: None,
                stored_interaction: false,
                message_thread: None,
                claude: Default::default(),
                body,
            },
        )
    }

    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Bind once at admission. Re-parsing the normalized payload on a worker
    /// cannot recover the original headers, nor should it trust new ones.
    pub fn body_binding(&self) -> super::HostedBodyBinding {
        super::HostedBodyBinding {
            dialog: self.dialog,
            ..super::HostedBodyBinding::from_bytes(self.body())
        }
    }

    /// An authenticated HTTP hint scoped to this model, not a continuation.
    pub fn cache_routing_key(&self) -> Option<[u8; 32]> {
        self.cache_routing_key
    }

    pub fn gemini_cache(&self) -> Option<&str> {
        self.gemini_cache.as_deref()
    }

    pub fn gemini_continuation(&self) -> Option<HostedGeminiContinuation> {
        self.gemini_continuation
    }

    pub fn stored_interaction(&self) -> bool {
        self.stored_interaction
    }

    pub fn message_thread(&self) -> Option<&HostedMessageThread> {
        self.message_thread.as_ref()
    }

    pub(super) fn chat_include_usage(&self) -> bool {
        self.wire == WireApi::ChatCompletions
            && self.stream
            && serde_json::from_slice::<Value>(&self.body).is_ok_and(|value| {
                value
                    .pointer("/stream_options/include_usage")
                    .and_then(Value::as_bool)
                    == Some(true)
            })
    }

    pub(super) fn into_supplier_body(
        self,
        supplier_cache: Option<&str>,
        cap: usize,
    ) -> Option<Vec<u8>> {
        match (self.gemini_cache(), supplier_cache) {
            (None, None) if self.wire == WireApi::ChatCompletions && self.stream => {
                let body = text_modes::metered_chat(serde_json::from_slice(&self.body).ok()?)?;
                (body.len() <= cap && body.len() <= HOSTED_TEXT_BODY_BYTES).then_some(body)
            }
            (None, None) => Some(self.body),
            (Some(_), Some(name)) if hosted_gemini_cache_name(name) => {
                let mut value: Value = serde_json::from_slice(&self.body).ok()?;
                value["cachedContent"] = json!(name);
                let body = canonical(value)?;
                (body.len() <= cap && body.len() <= HOSTED_TEXT_BODY_BYTES).then_some(body)
            }
            _ => None,
        }
    }
}

pub fn hosted_text_path(wire: WireApi, model: &str, stream: bool) -> Option<String> {
    match wire {
        WireApi::Responses => Some("/v1/responses".into()),
        WireApi::ChatCompletions => Some("/v1/chat/completions".into()),
        WireApi::Messages => Some("/v1/messages".into()),
        WireApi::GeminiInteractions if is_hosted_bare_model_id(model) => {
            Some("/v1/interactions".into())
        }
        WireApi::Gemini if is_hosted_bare_model_id(model) => Some(format!(
            "/v1beta/models/{model}:{}",
            if stream {
                "streamGenerateContent?alt=sse"
            } else {
                "generateContent"
            }
        )),
        _ => None,
    }
}

pub fn hosted_probe_body(wire: WireApi, model: &str, input: &str, cap: i32, stream: bool) -> Value {
    let mut body = crate::sources::text_probe_body(wire, model, input, cap, stream);
    if wire == WireApi::ChatCompletions {
        // The current field includes reasoning tokens in its ceiling.
        body.as_object_mut().unwrap().shift_remove("max_tokens");
        body["max_completion_tokens"] = json!(cap);
    }
    body
}

fn canonical(mut value: Value) -> Option<Vec<u8>> {
    value.sort_all_objects();
    serde_json::to_vec(&value).ok()
}

fn only(value: &Value, fields: &[&str]) -> Option<()> {
    value
        .as_object()?
        .keys()
        .all(|key| fields.contains(&key.as_str()))
        .then_some(())
}

fn nonempty_text(value: &Value) -> Option<()> {
    (!value.as_str()?.is_empty()).then_some(())
}

fn each<'a>(items: &'a Value, mut valid: impl FnMut(&'a Value) -> Option<()>) -> Option<()> {
    let items = items.as_array()?;
    (!items.is_empty() && items.iter().all(|item| valid(item).is_some())).then_some(())
}

fn stop_sequences(value: Option<&Value>, max_items: usize) -> Option<bool> {
    let Some(value) = value else {
        return Some(false);
    };
    let strings = value.as_array()?;
    (strings.len() <= max_items && strings.iter().all(|v| nonempty_text(v).is_some()))
        .then_some(!strings.is_empty())
}

fn responses_message(item: &Value, cache: &mut ResponsesCache) -> Option<()> {
    if item.get("id").is_some() {
        return history::output_message(item);
    }
    only(item, &["type", "role", "content", "phase"])?;
    if item.get("type").is_some_and(|kind| kind != "message") {
        return None;
    }
    let role = item["role"].as_str()?;
    matches!(role, "user" | "assistant" | "system" | "developer").then_some(())?;
    if let Some(phase) = item.get("phase")
        && (role != "assistant"
            || !(phase.is_null() || matches!(phase.as_str(), Some("commentary" | "final_answer"))))
    {
        return None;
    }
    let content = &item["content"];
    if content.is_string() {
        return nonempty_text(content);
    }
    each(content, |part| responses_text_part(part, cache))
}

fn responses_text_part(part: &Value, cache: &mut ResponsesCache) -> Option<()> {
    only(part, &["type", "text", "prompt_cache_breakpoint"])?;
    (part["type"] == "input_text").then_some(())?;
    if let Some(marker) = part.get("prompt_cache_breakpoint").filter(|v| !v.is_null()) {
        cache.mark(marker)?;
    }
    nonempty_text(&part["text"])
}

fn parse_message_thread(v: &Value) -> Option<HostedMessageThread> {
    match v["type"].as_str()? {
        "create" if only(v, &["type"]).is_some() => Some(HostedMessageThread::Create),
        "continue" if only(v, &["type", "previous_message_id"]).is_some() => {
            v["previous_message_id"]
                .as_str()
                .filter(|id| message_threads::valid_id(id))
                .map(|id| HostedMessageThread::Continue(id.into()))
        }
        _ => None,
    }
}

fn messages(
    v: &mut Value,
    extensions: &mut http_features::Extensions,
) -> Option<(String, u32, bool, i16)> {
    messages::fields(
        v,
        &[
            "max_tokens",
            "stop_sequences",
            "stream",
            "thread",
            "metadata",
        ],
    )?;
    if let Some(metadata) = v.get("metadata") {
        only(metadata, &["user_id"])?;
        let id = metadata["user_id"].as_str()?;
        if id.is_empty()
            || id.len() > crate::protocol::client_metadata::MAX_METADATA_BYTES
            || id.chars().any(char::is_control)
        {
            return None;
        }
    }
    let model = v["model"].as_str()?.to_owned();
    // The ID stays in the body. The selected destination is checked again
    // in HostedTextRuntime before a namespaced ID can reach a router.
    if !is_hosted_model_id(&model) {
        return None;
    }
    let cap = u32::try_from(v["max_tokens"].as_u64()?).ok()?;
    let stream = v.get("stream").map_or(Some(false), Value::as_bool)?;
    stop_sequences(v.get("stop_sequences"), MAX_JSON_VALUES)?;
    let mut cache = ClaudeCache::default();
    let threaded = v.get("thread").is_some();
    if threaded && cap == 0 {
        return None;
    }
    *extensions = messages::history(v, &mut cache)?;
    if cap == 0 && !extensions.required.is_empty() {
        return None;
    }
    if threaded && cache.has_breakpoints() {
        return None;
    }
    let policy = cache.policy(v.get("cache_control"))?;
    v["stream"] = json!(stream);
    Some((model, cap, stream, policy))
}

enum GeminiText {
    Conversation,
    Cache,
    Instruction,
}

fn gemini_content(content: &Value, kind: GeminiText) -> Option<()> {
    only(content, &["role", "parts"])?;
    let model = content["role"] == "model";
    if let Some(role) = content.get("role")
        && !(role == "user" || (model && !matches!(kind, GeminiText::Instruction)))
    {
        return None;
    }
    let replay = model && matches!(kind, GeminiText::Conversation);
    each(&content["parts"], |part| {
        if !replay {
            only(part, &["text"])?;
            return nonempty_text(&part["text"]);
        }
        // The SDK replays native model parts in order, including a final
        // signature with no visible text. Never parse or synthesize it.
        only(part, &["text", "thought", "thoughtSignature"])?;
        if part.get("thought").is_some_and(|value| !value.is_boolean())
            || part.get("text").is_some_and(|text| !text.is_string())
        {
            return None;
        }
        if let Some(signature) = part.get("thoughtSignature") {
            return nonempty_text(signature);
        }
        nonempty_text(&part["text"])
    })
}

fn gemini(v: &mut Value, extensions: &mut http_features::Extensions) -> Option<(u32, bool)> {
    only(
        v,
        &[
            "contents",
            "systemInstruction",
            "generationConfig",
            "tools",
            "toolConfig",
            "cachedContent",
            "continuationToken",
        ],
    )?;
    if v.get("tools").is_some() || v.get("toolConfig").is_some() {
        gemini_tools::declarations(v, extensions)?;
    } else {
        each(&v["contents"], |content| {
            gemini_content(content, GeminiText::Conversation)
        })?;
    }
    if let Some(token) = v.get("continuationToken") {
        (!token.as_str()?.is_empty()).then_some(())?;
    }
    if let Some(name) = v.get("cachedContent") {
        let id = name.as_str()?.strip_prefix("cachedContents/")?;
        if id.len() != 36
            || !id.bytes().enumerate().all(|(i, b)| match i {
                8 | 13 | 18 | 23 => b == b'-',
                _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
            })
            || v.get("systemInstruction").is_some()
        {
            return None;
        }
    }
    if let Some(system) = v.get("systemInstruction") {
        gemini_content(system, GeminiText::Instruction)?;
    }
    let config = &mut v["generationConfig"];
    only(
        config,
        &[
            "maxOutputTokens",
            "candidateCount",
            "responseModalities",
            "stopSequences",
            "thinkingConfig",
        ],
    )?;
    let cap = u32::try_from(config["maxOutputTokens"].as_u64()?).ok()?;
    let can_stop_empty = stop_sequences(config.get("stopSequences"), 5)?;
    if let Some(thinking) = config.get("thinkingConfig") {
        only(thinking, &["thinkingLevel"])?;
        if !matches!(
            thinking["thinkingLevel"].as_str()?,
            "THINKING_LEVEL_UNSPECIFIED"
                | "MINIMAL"
                | "LOW"
                | "MEDIUM"
                | "HIGH"
                | "XHIGH"
                | "thinking_level_unspecified"
                | "minimal"
                | "low"
                | "medium"
                | "high"
                | "xhigh"
        ) {
            return None;
        }
    }
    if let Some(count) = config.get("candidateCount")
        && count.as_u64() != Some(1)
    {
        return None;
    }
    if let Some(modalities) = config.get("responseModalities")
        && !modalities
            .as_array()
            .is_some_and(|modes| modes.is_empty() || (modes.len() == 1 && modes[0] == "TEXT"))
    {
        return None;
    }
    // One candidate is the provider default.
    config.as_object_mut()?.shift_remove("candidateCount");
    // Some Generate Content models default to media even with text input.
    config["responseModalities"] = json!(["TEXT"]);
    Some((cap, can_stop_empty))
}

/// Provider names must be a single safe resource segment, not an arbitrary URL.
pub fn hosted_gemini_cache_name(name: &str) -> bool {
    name.strip_prefix("cachedContents/").is_some_and(|id| {
        (1..=128).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    })
}

/// Native text cache input. Lifecycle, dates and price authority belong to the host.
pub fn hosted_gemini_cache_input(raw: &[u8], create: bool) -> Option<Value> {
    let mut value = request_json(raw).ok()?;
    if create {
        only(
            &value,
            &[
                "model",
                "contents",
                "systemInstruction",
                "displayName",
                "ttl",
                "expireTime",
            ],
        )?;
        let model = value["model"].as_str()?.strip_prefix("models/")?;
        if !is_hosted_bare_model_id(model)
            || (value.get("contents").is_none() && value.get("systemInstruction").is_none())
        {
            return None;
        }
        if let Some(contents) = value.get("contents") {
            each(contents, |content| {
                gemini_content(content, GeminiText::Cache)
            })?;
        }
        if let Some(system) = value.get("systemInstruction") {
            gemini_content(system, GeminiText::Instruction)?;
        }
        if let Some(label) = value.get("displayName") {
            let label = label.as_str()?;
            if label.is_empty()
                || label.chars().count() > 128
                || label.chars().any(char::is_control)
            {
                return None;
            }
        }
    } else {
        only(&value, &["name", "ttl", "expireTime"])?;
    }
    value.sort_all_objects();
    Some(value)
}

#[cfg(test)]
mod tests;
