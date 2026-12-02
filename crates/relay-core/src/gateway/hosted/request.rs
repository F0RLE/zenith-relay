use super::{HOSTED_TEXT_BODY_BYTES, HostedGeminiContinuation};
use crate::{WireApi, is_hosted_bare_model_id, is_hosted_model_id, protocol::message_threads};
use axum::http::Uri;
use ring::hmac;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

mod cache;
mod history;
mod replay;
mod socket;
mod token_count;
use cache::{ClaudeCache, ResponsesCache, scope_key};
pub use history::HostedResponsesHistory;
pub use replay::{HostedResponsesPrefix, HostedResponsesReplay};
pub use token_count::{hosted_token_count_model, hosted_token_count_reply};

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
    pub model: String,
    pub input_bytes: usize,
    /// The billable output bound. Zero for a qualified generation-free turn.
    pub max_output_tokens: u32,
    pub stream: bool,
    /// Zero for legacy requests; 1/2 for short/long writes, OR-able. 4 means
    /// explicit cache controls with no writable breakpoint.
    pub cache_policy: i16,
    pub(super) cache_prewarm: bool,
    pub(super) gemini_can_stop_empty: bool,
    responses_cache_routing_key: Option<[u8; 32]>,
    gemini_cache: Option<String>,
    gemini_continuation: Option<HostedGeminiContinuation>,
    message_thread: Option<HostedMessageThread>,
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
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum ResponsesInput {
    Text(String),
    History(Vec<Value>),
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
            // Native clients can explicitly declare that this text turn has no tools.
            if fields
                .get("tools")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty)
            {
                fields.shift_remove("tools");
            }
            fields.insert("stream".into(), Value::Bool(true));
            HostedTextRequest::responses_for_key(value, key)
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
    pub fn parse(uri: &Uri, raw: &[u8]) -> Option<Self> {
        Self::parse_with_namespace(uri, raw, None).ok()
    }

    /// Scope a caller's cache label to its authenticated API key before binding
    /// the payload. Revalidation of the prepared bytes must not scope it again.
    pub fn parse_for_key(
        uri: &Uri,
        raw: &[u8],
        key: &hmac::Key,
    ) -> Result<Self, HostedRequestError> {
        Self::parse_with_namespace(uri, raw, Some(key))
    }

    fn parse_with_namespace(
        uri: &Uri,
        raw: &[u8],
        key: Option<&hmac::Key>,
    ) -> Result<Self, HostedRequestError> {
        let value = request_json(raw)?;
        let text = Self::normalize(uri, value, key).ok_or(HostedRequestError::Invalid)?;
        check_normalized(text.body())?;
        Ok(text)
    }

    fn normalize(uri: &Uri, mut value: Value, key: Option<&hmac::Key>) -> Option<Self> {
        let mut gemini_cache = None;
        let mut gemini_continuation = None;
        let mut gemini_can_stop_empty = false;
        let mut message_thread = None;
        let (wire, model, input_bytes, max_output_tokens, stream, cache_policy, body) =
            match (uri.path(), uri.query()) {
                ("/v1/responses", None) => return Self::responses_for_key(value, key),
                ("/v1/messages", query @ (None | Some("beta=true"))) => {
                    if let Some(fields) = value.get("thread") {
                        message_thread = Some(parse_message_thread(fields)?);
                    } else if query.is_some() {
                        return None;
                    }
                    let (model, cap, stream, policy) = messages(&mut value)?;
                    let body = canonical(value)?;
                    (
                        WireApi::Messages,
                        model,
                        body.len(),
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
                    let (cap, can_stop_empty) = gemini(&mut value)?;
                    gemini_can_stop_empty = can_stop_empty;
                    gemini_cache = value["cachedContent"].as_str().map(str::to_owned);
                    if let Some(key) = key {
                        gemini_continuation =
                            Some(HostedGeminiContinuation::new(model, &value, key)?);
                    }
                    let body = canonical(value)?;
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
        request.gemini_continuation = gemini_continuation;
        request.gemini_can_stop_empty = gemini_can_stop_empty;
        request.message_thread = message_thread;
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
        if let ResponsesInput::History(items) = &mut v.input {
            if items.is_empty() {
                return None;
            }
            for item in items {
                responses_message(item, &mut cache)?;
                item.sort_all_objects();
            }
        }
        let cache_policy = cache.policy();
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
            ResponsesInput::Text(text) if v.instructions.is_none() && cache_policy == 0 => {
                text.len()
            }
            _ => body.len(),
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
        request.responses_cache_routing_key = routing_key;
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
                model,
                input_bytes,
                max_output_tokens,
                stream,
                cache_policy,
                cache_prewarm: false,
                gemini_can_stop_empty: false,
                responses_cache_routing_key: None,
                gemini_cache: None,
                gemini_continuation: None,
                message_thread: None,
                body,
            },
        )
    }

    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// An authenticated HTTP cache label scoped to this model, not a continuation.
    pub fn responses_cache_routing_key(&self) -> Option<[u8; 32]> {
        self.responses_cache_routing_key
    }

    pub fn gemini_cache(&self) -> Option<&str> {
        self.gemini_cache.as_deref()
    }

    pub fn gemini_continuation(&self) -> Option<HostedGeminiContinuation> {
        self.gemini_continuation
    }

    pub fn message_thread(&self) -> Option<&HostedMessageThread> {
        self.message_thread.as_ref()
    }

    pub(super) fn into_supplier_body(
        self,
        supplier_cache: Option<&str>,
        cap: usize,
    ) -> Option<Vec<u8>> {
        match (self.gemini_cache(), supplier_cache) {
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
        WireApi::Messages => Some("/v1/messages".into()),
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
    match wire {
        WireApi::Responses => json!({
            "model":model,"input":input,"max_output_tokens":cap,"stream":stream,"store":false
        }),
        WireApi::Messages => json!({
            "model":model,"messages":[{"role":"user","content":input}],"max_tokens":cap,"stream":stream
        }),
        WireApi::Gemini => json!({
            "contents":[{"role":"user","parts":[{"text":input}]}],"generationConfig":{"maxOutputTokens":cap}
        }),
        _ => Value::Null,
    }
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

fn each(items: &Value, mut valid: impl FnMut(&Value) -> Option<()>) -> Option<()> {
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

fn message_content(value: &Value, cache: &mut ClaudeCache) -> Option<()> {
    if value.is_string() {
        cache.block(None)?;
        return nonempty_text(value);
    }
    each(value, |block| {
        only(block, &["type", "text", "cache_control", "citations"])?;
        (block["type"] == "text").then_some(())?;
        // Text history can replay a provider block without any citations.
        if block
            .get("citations")
            .is_some_and(|value| !value.is_null() && !value.as_array().is_some_and(Vec::is_empty))
        {
            return None;
        }
        cache.block(block.get("cache_control"))?;
        nonempty_text(&block["text"])
    })
}

fn message_history(v: &Value, cache: &mut ClaudeCache) -> Option<()> {
    if let Some(system) = v.get("system") {
        message_content(system, cache)?;
    }
    each(&v["messages"], |message| {
        only(message, &["role", "content"])?;
        matches!(message["role"].as_str()?, "user" | "assistant").then_some(())?;
        message_content(&message["content"], cache)
    })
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

fn messages(v: &mut Value) -> Option<(String, u32, bool, i16)> {
    only(
        v,
        &[
            "model",
            "messages",
            "system",
            "max_tokens",
            "stop_sequences",
            "stream",
            "cache_control",
            "thread",
        ],
    )?;
    let model = v["model"].as_str()?.to_owned();
    if !is_hosted_bare_model_id(&model) {
        return None;
    }
    let cap = u32::try_from(v["max_tokens"].as_u64()?).ok()?;
    let stream = v.get("stream").map_or(Some(false), Value::as_bool)?;
    stop_sequences(v.get("stop_sequences"), MAX_JSON_VALUES)?;
    let mut cache = ClaudeCache::default();
    let threaded = v.get("thread").is_some();
    if threaded && (cap == 0 || (v["thread"]["type"] == "continue" && v.get("system").is_some())) {
        return None;
    }
    message_history(v, &mut cache)?;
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

fn gemini(v: &mut Value) -> Option<(u32, bool)> {
    only(
        v,
        &[
            "contents",
            "systemInstruction",
            "generationConfig",
            "cachedContent",
            "continuationToken",
        ],
    )?;
    each(&v["contents"], |content| {
        gemini_content(content, GeminiText::Conversation)
    })?;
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
mod tests {
    use super::*;

    #[test]
    fn claude_can_replay_native_text_with_empty_metadata() {
        let uri = "/v1/messages".parse().unwrap();
        let parse = |body: &Value| HostedTextRequest::parse(&uri, body.to_string().as_bytes());
        let mut body = json!({
            "model":"fixture","max_tokens":64,"cache_control":null,
            "thread":{"type":"create"},
            "messages":[
                {"role":"user","content":"Start"},
                {"role":"assistant","content":[{"type":"text","text":"OK","cache_control":null,"citations":null}]},
                {"role":"user","content":"Continue"}
            ]
        });
        for citations in [Value::Null, json!([])] {
            body["messages"][1]["content"][0]["citations"] = citations;
            let prepared = parse(&body).unwrap();
            let wire: Value = serde_json::from_slice(prepared.body()).unwrap();
            assert_eq!(wire["messages"], body["messages"]);
            assert_eq!(prepared.cache_policy, 0);
        }
        body["messages"][1]["content"][0]["citations"] =
            json!([{"type":"char_location","cited_text":"fixture"}]);
        assert!(parse(&body).is_none());
    }

    #[test]
    fn native_stop_sequences_validate_without_rewriting() {
        let stops = json!(["<END>", "  Стоп\n", "a", "b", "c"]);
        for (path, pointer, mut body) in [
            (
                "/v1/messages",
                "/stop_sequences",
                json!({"model":"fixture","messages":[{"role":"user","content":"Start"}],
                    "max_tokens":64,"stream":true,"stop_sequences":stops}),
            ),
            (
                "/v1beta/models/fixture:streamGenerateContent?alt=sse",
                "/generationConfig/stopSequences",
                json!({"contents":[{"parts":[{"text":"Start"}]}],
                    "generationConfig":{"maxOutputTokens":64,"stopSequences":stops}}),
            ),
        ] {
            let uri = path.parse().unwrap();
            let parse = |body: &Value| HostedTextRequest::parse(&uri, body.to_string().as_bytes());
            let prepared = parse(&body).unwrap();
            let wire: Value = serde_json::from_slice(prepared.body()).unwrap();
            assert_eq!(wire.pointer(pointer), Some(&stops));
            assert_eq!(prepared.max_output_tokens, 64);
            let gemini = prepared.wire == WireApi::Gemini;
            assert_eq!(prepared.gemini_can_stop_empty, gemini);
            for invalid in [Value::Null, json!("END"), json!([""]), json!(["END", 1])] {
                *body.pointer_mut(pointer).unwrap() = invalid;
                assert!(parse(&body).is_none());
            }
            *body.pointer_mut(pointer).unwrap() = json!(["a", "b", "c", "d", "e", "f"]);
            assert_eq!(parse(&body).is_some(), !gemini);
            *body.pointer_mut(pointer).unwrap() = json!([]);
            assert!(!parse(&body).unwrap().gemini_can_stop_empty);
        }
    }

    #[test]
    fn long_multiturn_history_fits_all_three_http_protocols() {
        let text = "Тестовая история. ".repeat(3000);
        for (path, value) in [
            (
                "/v1/responses",
                json!({"model":"fixture","input":[{"role":"user","content":text},
                {"role":"assistant","content":"Записано."},{"role":"user","content":"Что дальше?"}],
                "max_output_tokens":1024}),
            ),
            (
                "/v1/messages",
                json!({"model":"fixture","messages":[{"role":"user","content":text},
                {"role":"assistant","content":"Записано."},{"role":"user","content":"Что дальше?"}],
                "max_tokens":1024}),
            ),
            (
                "/v1beta/models/fixture:generateContent",
                json!({"contents":[{"role":"user","parts":[{"text":text}]},
                {"role":"model","parts":[{"text":"Записано."}]},{"role":"user","parts":[{"text":"Что дальше?"}]}],
                "generationConfig":{"maxOutputTokens":1024}}),
            ),
        ] {
            let bytes = serde_json::to_vec(&value).unwrap();
            assert!(bytes.len() > 64 * 1024);
            let text = HostedTextRequest::parse(&path.parse().unwrap(), &bytes).unwrap();
            assert!(text.input_bytes > 64 * 1024);
            assert_eq!(text.max_output_tokens, 1024);
        }
    }

    #[test]
    fn raw_and_normalized_limits_are_inclusive() {
        let uri = "/v1/responses".parse().unwrap();
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
        let request = |suffix: &str| {
            let prefix = r#"{"model":"fixture","input":""#;
            format!(
                "{prefix}{}{suffix}",
                "x".repeat(HOSTED_TEXT_BODY_BYTES - prefix.len() - suffix.len())
            )
        };
        let mut at_cap = request(r#"","max_output_tokens":1024,"stream":false,"store":false}"#);
        let parse = |raw: &str| HostedTextRequest::parse_for_key(&uri, raw.as_bytes(), &key);
        assert_eq!(parse(&at_cap).unwrap().body().len(), HOSTED_TEXT_BODY_BYTES);
        at_cap.push(' ');
        assert_eq!(parse(&at_cap).err(), Some(HostedRequestError::TooLarge));
        let grows_with_defaults = request(r#"","max_output_tokens":1024}"#);
        assert_eq!(
            parse(&grows_with_defaults).err(),
            Some(HostedRequestError::TooLarge)
        );
    }

    #[test]
    fn websocket_reports_normalized_overflow_in_both_modes() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
        let prefix = r#"{"type":"response.create","model":"fixture","input":""#;
        let suffix = r#"","max_output_tokens":1024,"stream_id":"a","prompt_cache_key":"a"}"#;
        let raw = format!(
            "{prefix}{}{suffix}",
            "x".repeat(HOSTED_TEXT_BODY_BYTES - prefix.len() - suffix.len())
        );
        // Defaults and cache-key namespacing can expand an in-limit event.
        for parse in [HostedSocketTurn::parse, HostedSocketTurn::parse_native] {
            let error = parse(raw.as_bytes(), &key).err().unwrap();
            assert_eq!((error.status, error.code), (413, "relay_request_too_large"));
            assert_eq!(error.stream_id.as_deref(), Some("a"));
        }
    }

    #[test]
    fn native_tool_schema_obeys_json_value_budget_even_under_the_byte_limit() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
        let zeros = "0,".repeat(MAX_JSON_VALUES);
        let raw = format!(
            r#"{{"type":"response.create","model":"fixture","input":"Hi",
            "max_output_tokens":8,"tools":[{{"type":"function","name":"fixture",
            "parameters":{{"enum":[{zeros}0]}}}}]}}"#
        );
        assert!(raw.len() < HOSTED_TEXT_BODY_BYTES);
        assert!(HostedSocketTurn::parse_native(raw.as_bytes(), &key).is_err());
    }

    #[test]
    fn hosted_socket_transport_fields_never_reach_the_supplier() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
        let parse = |raw: &[u8]| HostedSocketTurn::parse(raw, &key);
        let raw = br#"{"type":"response.create","stream_id":"a.b","relay_idempotency_key":"once",
            "model":"fixture","max_output_tokens":8,"input":"continue","previous_response_id":null,
            "generate":true,"tools":[]}"#;
        let turn = parse(raw).ok().unwrap();
        assert_eq!(turn.stream_id.as_deref(), Some("a.b"));
        assert_eq!(turn.operation.as_deref(), Some("once"));
        assert!(turn.previous_response_id.is_none());
        let http = br#"{"model":"fixture","input":"continue","max_output_tokens":8,"stream":true,"store":false}"#;
        assert_eq!(turn.text.body(), http);
        let parent = parse(
            br#"{"type":"response.create","model":"fixture",
            "max_output_tokens":8,"input":"continue","previous_response_id":"resp_fixture"}"#,
        )
        .ok()
        .unwrap();
        assert_eq!(parent.previous_response_id.as_deref(), Some("resp_fixture"));
        assert_eq!(parent.text.body(), http);
        assert_eq!(
            parse(br#"{"type":"response.create","stream_id":"a","stream_id":"b"}"#)
                .err()
                .unwrap()
                .stream_id,
            None
        );
        for (extra, param) in [
            (r#""generate":false"#, Some("generate")),
            (
                r#""previous_response_id":123"#,
                Some("previous_response_id"),
            ),
            (
                r#""relay_idempotency_key":"with space""#,
                Some("relay_idempotency_key"),
            ),
            (r#""stream":true"#, None),
            (r#""store":true"#, None),
        ] {
            let raw = format!(
                r#"{{"type":"response.create","model":"fixture","input":"hi",
                "max_output_tokens":8,"stream_id":"lane",{extra}}}"#
            );
            let rejected = parse(raw.as_bytes()).err().unwrap();
            assert_eq!(rejected.stream_id.as_deref(), Some("lane"));
            assert_eq!(rejected.param, param);
        }
    }

    #[test]
    fn hosted_native_socket_warmup_rejects_a_generation_budget() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
        for field in [
            r#""generate":false"#,
            r#""prompt_cache_options":{"prewarm":true}"#,
            r#""prompt_cache_options":{"prewarm":true},"generate":false"#,
        ] {
            let fields =
                format!(r#""type":"response.create","model":"fixture","input":"prefix",{field}"#);
            let warmup = format!("{{{fields}}}");
            let with_budget = format!(r#"{{{fields},"max_output_tokens":8}}"#);
            assert!(HostedSocketTurn::parse_native(with_budget.as_bytes(), &key).is_err());
            assert_eq!(
                HostedSocketTurn::parse_native(warmup.as_bytes(), &key)
                    .ok()
                    .unwrap()
                    .text
                    .max_output_tokens,
                0
            );
        }
        let contradictory = br#"{"type":"response.create","model":"fixture","input":"prefix",
            "prompt_cache_options":{"prewarm":true},"generate":true}"#;
        assert!(HostedSocketTurn::parse_native(contradictory, &key).is_err());
    }

    #[test]
    fn hosted_native_socket_accepts_null_cache_fields_as_omitted() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
        let parse = |raw: &[u8]| HostedSocketTurn::parse_native(raw, &key).ok().unwrap();
        let omitted = parse(
            br#"{"type":"response.create","model":"fixture",
            "input":"Hi","max_output_tokens":8}"#,
        );
        let explicit = parse(
            br#"{"type":"response.create","model":"fixture",
            "input":"Hi","max_output_tokens":8,"generate":true,
            "prompt_cache_options":null,"prompt_cache_key":null}"#,
        );
        assert_eq!(explicit.text.body(), omitted.text.body());
        assert_eq!(explicit.text.cache_policy, 0);
        assert_eq!(explicit.text.max_output_tokens, 8);
    }

    #[test]
    fn hosted_native_socket_can_generate_from_a_parent_without_new_items() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
        let mut body = json!({"type":"response.create","model":"fixture","max_output_tokens":8});
        for input in [false, true] {
            if input {
                body["input"] = json!([]);
            }
            body["previous_response_id"] = Value::Null;
            let payload = serde_json::to_vec(&body).unwrap();
            assert!(HostedSocketTurn::parse_native(&payload, &key).is_err());
            body["previous_response_id"] = json!("resp_fixture");
            let payload = serde_json::to_vec(&body).unwrap();
            let turn = HostedSocketTurn::parse_native(&payload, &key).ok().unwrap();
            assert_eq!(turn.previous_response_id.as_deref(), Some("resp_fixture"));
            assert_eq!(turn.text.max_output_tokens, 8);
        }
    }

    #[test]
    fn hosted_native_socket_replays_direct_call_ids_and_ordered_text_results() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
        let parse =
            |body: &Value| HostedSocketTurn::parse_native(&serde_json::to_vec(body).unwrap(), &key);
        let body = json!({
            "type":"response.create","model":"fixture","max_output_tokens":16,
            "input":[
                {"role":"user","content":"Look up."},
                {"type":"function_call","id":"fc_fixture","call_id":"call_fixture","name":"lookup",
                    "arguments":"{}","status":"completed","caller":{"type":"direct"},"async":false},
                {"type":"function_call_output","id":null,"call_id":"call_fixture","status":"completed",
                    "caller":null,"name":"lookup","output":[
                        {"type":"input_text","text":"First.","prompt_cache_breakpoint":null},
                        {"type":"input_text","text":"Second.",
                            "prompt_cache_breakpoint":{"mode":"explicit","ttl":"12h"}}]}
            ]
        });
        let turn = parse(&body).ok().unwrap();
        let sent: Value = serde_json::from_slice(turn.text.body()).unwrap();
        assert_eq!(sent["input"], body["input"]);
        assert_eq!(turn.text.websocket_terms(&key).unwrap().0, 2);
        assert_eq!(turn.text.cache_policy, 3);
        for (field, invalid) in [
            ("output", json!([])),
            (
                "output",
                json!([{"type":"input_image","image_url":"https://example.invalid"}]),
            ),
            ("call_id", Value::Null),
            (
                "caller",
                json!({"type":"program","caller_id":"prog_fixture"}),
            ),
            ("status", json!("in_progress")),
        ] {
            let mut bad = body.clone();
            bad["input"][2][field] = invalid;
            assert!(parse(&bad).is_err(), "{field}");
        }
        for (field, invalid) in [
            (
                "caller",
                json!({"type":"program","caller_id":"prog_fixture"}),
            ),
            ("async", json!(true)),
        ] {
            let mut bad = body.clone();
            bad["input"][1][field] = invalid;
            assert!(parse(&bad).is_err(), "{field}");
        }
    }

    #[test]
    fn hosted_cache_labels_are_key_scoped_identically_for_http_and_socket() {
        let first = hmac::Key::new(hmac::HMAC_SHA256, &[0x11; 32]);
        let other = hmac::Key::new(hmac::HMAC_SHA256, &[0x22; 32]);
        let uri = "/v1/responses".parse().unwrap();
        let mut value = json!({
            "model":"fixture","input":"Stable prefix.","max_output_tokens":8,
            "prompt_cache_key":"integration/alpha","stream":true
        });
        let http = |key, v: &Value| {
            HostedTextRequest::parse_for_key(&uri, &serde_json::to_vec(v).unwrap(), key)
        };
        let a = http(&first, &value).unwrap();
        let b = http(&other, &value).unwrap();
        assert_ne!(a.body(), b.body());
        let scoped: Value = serde_json::from_slice(a.body()).unwrap();
        assert!(crate::is_ascii_token(
            scoped["prompt_cache_key"].as_str().unwrap(),
            64
        ));
        assert_ne!(scoped["prompt_cache_key"], value["prompt_cache_key"]);
        assert_eq!(
            HostedTextRequest::parse(&uri, a.body()).unwrap().body(),
            a.body()
        );
        value.as_object_mut().unwrap().shift_remove("stream");
        value["type"] = json!("response.create");
        let turn = HostedSocketTurn::parse(&serde_json::to_vec(&value).unwrap(), &first)
            .ok()
            .unwrap();
        assert_eq!(turn.text.body(), a.body());
        value.as_object_mut().unwrap().shift_remove("type");
        for invalid in [
            json!(""),
            json!("\n"),
            json!("\u{0085}"),
            json!("é".repeat(33)),
            json!({}),
        ] {
            value["prompt_cache_key"] = invalid;
            assert_eq!(
                http(&first, &value).err(),
                Some(HostedRequestError::Invalid)
            );
        }
    }

    #[test]
    fn hosted_responses_routing_key_is_scoped_and_only_for_generation() {
        let first = hmac::Key::new(hmac::HMAC_SHA256, &[0x11; 32]);
        let other = hmac::Key::new(hmac::HMAC_SHA256, &[0x22; 32]);
        let uri = Uri::from_static("/v1/responses");
        let mut body = json!({
            "model":"fixture","input":"Stable prefix.","max_output_tokens":8,
            "prompt_cache_key":"integration/alpha"
        });
        let routing_key = |key, body: &Value| {
            HostedTextRequest::parse_for_key(&uri, &serde_json::to_vec(body).unwrap(), key)
                .unwrap()
                .responses_cache_routing_key()
        };
        let matched = routing_key(&first, &body);
        assert!(matched.is_some());
        assert_ne!(matched, routing_key(&other, &body));
        let mut stream = body.clone();
        stream["stream"] = json!(true);
        assert_eq!(matched, routing_key(&first, &stream));
        stream["model"] = json!("other-model");
        assert_ne!(matched, routing_key(&first, &stream));
        stream["model"] = body["model"].clone();
        stream["prompt_cache_key"] = json!("different-label");
        assert_ne!(matched, routing_key(&first, &stream));
        stream["prompt_cache_key"] = Value::Null;
        assert_eq!(routing_key(&first, &stream), None);

        body["prompt_cache_options"] = json!({"mode":"explicit"});
        assert_eq!(routing_key(&first, &body), None);
        body.as_object_mut()
            .unwrap()
            .shift_remove("max_output_tokens");
        body["prompt_cache_options"] = json!({"prewarm":true});
        assert_eq!(routing_key(&first, &body), None);
    }

    #[test]
    fn hosted_responses_uses_published_model_ids_in_all_transports() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
        let uri = Uri::from_static("/v1/responses");
        let count_uri = Uri::from_static("/v1/responses/input_tokens");
        for (model, valid) in [
            ("fixture/model:variant", true),
            ("", false),
            ("/fixture", false),
            ("fixture with spaces", false),
            ("fixture\n", false),
        ] {
            let mut body = json!({"model":model,"input":"Hi","max_output_tokens":8});
            let payload = serde_json::to_vec(&body).unwrap();
            assert_eq!(HostedTextRequest::parse(&uri, &payload).is_some(), valid);
            let count = serde_json::to_vec(&json!({"model":model,"input":"Hi"})).unwrap();
            assert_eq!(
                hosted_token_count_model(WireApi::Responses, &count_uri, &count).is_ok(),
                valid
            );
            body["type"] = json!("response.create");
            let payload = serde_json::to_vec(&body).unwrap();
            assert_eq!(HostedSocketTurn::parse(&payload, &key).is_ok(), valid);
            assert_eq!(
                HostedSocketTurn::parse_native(&payload, &key).is_ok(),
                valid
            );
        }
    }

    #[test]
    fn hosted_responses_sizes_full_history_and_preserves_the_legacy_body() {
        let uri = "/v1/responses".parse().unwrap();
        let raw = br#"{"model":"fixture","input":"hi","max_output_tokens":16,"stream":false,"store":false}"#;
        let prior = HostedTextRequest::parse(&uri, raw).unwrap();
        assert_eq!(prior.body(), raw);
        assert_eq!(prior.input_bytes, 2);
        let reset = br#"{"model":"fixture","input":"hi","max_output_tokens":16,"previous_response_id":null}"#;
        assert_eq!(HostedTextRequest::parse(&uri, reset).unwrap().body(), raw);

        let history = json!({
            "model":"fixture","stream":true,"max_output_tokens":16,"instructions":"Be brief. ✓",
            "input":[
                {"role":"user","content":[{"type":"input_text","text":"Hi"}]},
                {"type":"message","role":"assistant","content":"Ready ✓","phase":"final_answer"},
                {"role":"user","content":"Continue."}
            ]
        });
        let request =
            HostedTextRequest::parse(&uri, &serde_json::to_vec(&history).unwrap()).unwrap();
        assert_eq!(request.input_bytes, request.body().len());
        assert!(request.stream);
        let body: Value = serde_json::from_slice(request.body()).unwrap();
        assert_eq!(body["input"], history["input"]);
        assert_eq!(body["instructions"], history["instructions"]);
        assert_eq!(body["store"], false);

        let with_instruction = br#"{"model":"fixture","input":"hi","max_output_tokens":16,"instructions":"qualify all instructions"}"#;
        let request = HostedTextRequest::parse(&uri, with_instruction).unwrap();
        assert_eq!(request.input_bytes, request.body().len());
    }

    #[test]
    fn hosted_responses_replays_native_refusal_parts_in_order() {
        let uri = "/v1/responses".parse().unwrap();
        let count = "/v1/responses/input_tokens".parse().unwrap();
        let input = json!([
            {"role":"user","content":"Hello."},
            {"type":"message","id":"msg_fixture","role":"assistant","status":"completed",
                "phase":"final_answer","content":[
                    {"type":"output_text","text":"I can explain.","annotations":[]},
                    {"type":"refusal","refusal":"Не могу выполнить эту просьбу."}]},
            {"role":"user","content":"Continue."}
        ]);
        let assert_input = |request: HostedTextRequest| {
            let sent: Value = serde_json::from_slice(request.body()).unwrap();
            assert_eq!(sent["input"], input);
        };
        let mut body = json!({"model":"fixture","input":input});
        let raw = serde_json::to_vec(&body).unwrap();
        assert_eq!(
            hosted_token_count_model(WireApi::Responses, &count, &raw).as_deref(),
            Ok("fixture")
        );
        body["max_output_tokens"] = json!(16);
        for stream in [false, true] {
            body["stream"] = json!(stream);
            assert_input(
                HostedTextRequest::parse(&uri, &serde_json::to_vec(&body).unwrap()).unwrap(),
            );
        }
        body.as_object_mut().unwrap().shift_remove("stream");
        body["type"] = json!("response.create");
        let frame = serde_json::to_vec(&body).unwrap();
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[0x5a; 32]);
        assert_input(HostedSocketTurn::parse(&frame, &key).ok().unwrap().text);
        let native = HostedSocketTurn::parse_native(&frame, &key).ok().unwrap();
        assert_input(native.text);
    }

    #[test]
    fn hosted_responses_does_not_accept_provider_state_or_media() {
        let uri = "/v1/responses".parse().unwrap();
        for extra in [
            json!({"previous_response_id":"resp_foreign"}),
            json!({"store":true}),
            json!({"input":[{"type":"item_reference","id":"msg_foreign"}]}),
            json!({"input":[{"role":"user","content":[{"type":"input_image","image_url":"https://example.test"}]}]}),
            json!({"input":[{"role":"user","content":[{"type":"output_text","text":"wrong role","annotations":[]}]}]}),
            json!({"input":[{"role":"user","content":"Hi","phase":null}]}),
            json!({"input":[]}),
        ] {
            let mut body = hosted_probe_body(WireApi::Responses, "fixture", "hi", 8, false);
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert!(
                HostedTextRequest::parse(&uri, &serde_json::to_vec(&body).unwrap()).is_none(),
                "{extra}"
            );
        }
        assert!(HostedTextRequest::parse(&uri,
            br#"{"model":"fixture","max_output_tokens":8,"input":[{"role":"user","content":"first","content":"second"}]}"#
        ).is_none());
    }

    #[test]
    fn hosted_prewarm_is_json_only_and_requires_writable_cache() {
        let parse = |path: &str, body: &Value| {
            HostedTextRequest::parse(&path.parse().unwrap(), &serde_json::to_vec(body).unwrap())
        };
        let mut responses = json!({
            "model":"fixture","input":"Stable prefix.","prompt_cache_options":{"prewarm":true,"ttl":"12h"}
        });
        let request = parse("/v1/responses", &responses).unwrap();
        assert_eq!((request.max_output_tokens, request.cache_policy), (0, 2));
        let body: Value = serde_json::from_slice(request.body()).unwrap();
        assert_eq!(
            body["prompt_cache_options"],
            responses["prompt_cache_options"]
        );
        assert!(body.get("max_output_tokens").is_none());

        for budget in [json!(8), Value::Null] {
            responses["max_output_tokens"] = budget;
            assert!(parse("/v1/responses", &responses).is_none());
        }
        responses
            .as_object_mut()
            .unwrap()
            .remove("max_output_tokens");
        responses["stream"] = json!(true);
        assert!(parse("/v1/responses", &responses).is_none());
        responses["stream"] = json!(false);
        responses["prompt_cache_options"]["mode"] = json!("explicit");
        assert!(parse("/v1/responses", &responses).is_none());
        responses["prompt_cache_options"] = json!({"prewarm":false});
        assert!(parse("/v1/responses", &responses).is_none());

        let mut messages = json!({
            "model":"fixture","messages":[{"role":"user","content":"Warm up."}],"max_tokens":0
        });
        assert!(parse("/v1/messages", &messages).is_none());
        messages["cache_control"] = json!({"type":"ephemeral"});
        let request = parse("/v1/messages", &messages).unwrap();
        assert_eq!((request.max_output_tokens, request.cache_policy), (0, 1));
        messages["stream"] = json!(true);
        assert!(parse("/v1/messages", &messages).is_none());
        assert!(parse("/v1beta/models/fixture:generateContent", &json!({
            "contents":[{"parts":[{"text":"Warm up."}]}],"generationConfig":{"maxOutputTokens":0}
        })).is_none());
    }

    #[test]
    fn hosted_native_limits_include_history_and_system_text() {
        let messages = HostedTextRequest::parse(&"/v1/messages".parse().unwrap(),
            r#"{"model":"fixture","system":"✓","messages":[{"role":"user","content":"hey"},{"role":"assistant","content":[{"type":"text","text":"OK"}]}],"max_tokens":8}"#.as_bytes()).unwrap();
        assert_eq!(
            (messages.wire, messages.input_bytes, messages.stream),
            (WireApi::Messages, messages.body().len(), false)
        );
        let gemini = HostedTextRequest::parse(&"/v1beta/models/fixture:streamGenerateContent?alt=sse".parse().unwrap(),
            r#"{"generationConfig":{"maxOutputTokens":8},"systemInstruction":{"parts":[{"text":"✓"}]},"contents":[{"parts":[{"text":"hey"}]},{"role":"model","parts":[{"text":"OK"}]}]}"#.as_bytes()).unwrap();
        assert_eq!(
            (gemini.wire, gemini.input_bytes, gemini.stream),
            (WireApi::Gemini, gemini.body().len(), true)
        );
    }

    #[test]
    fn unsupported_native_options_and_unsafe_gemini_actions_are_not_admitted() {
        for body in [
            r#"{"model":"m","messages":[{"role":"user","content":"hi"}],"max_tokens":1,"cache_control":{"type":"ephemeral","ttl":"12h"}}"#,
            r#"{"model":"m","messages":[{"role":"user","content":[{"type":"text","text":"a","text":"b"}]}],"max_tokens":1}"#,
            r#"{"model":"m","messages":[{"role":"user","content":[{"type":"image","source":{}}]}],"max_tokens":1}"#,
            r#"{"model":"m","messages":[{"role":"user","content":"hi"},{"role":"system","content":"plain text"}],"max_tokens":1}"#,
        ] {
            assert!(
                HostedTextRequest::parse(&"/v1/messages".parse().unwrap(), body.as_bytes())
                    .is_none()
            );
        }
        let body = br#"{"contents":[{"parts":[{"text":"hey"}]}],"generationConfig":{"maxOutputTokens":8}}"#;
        for uri in [
            "/v1beta/models/m:generateContent?key=test",
            "/v1beta/models/m:streamGenerateContent",
            "/v1beta/models/m:streamGenerateContent?alt=sse&alt=sse",
            "/v1beta/models/m%2fn:generateContent",
            "/v1beta/models/m:countTokens",
        ] {
            assert!(
                HostedTextRequest::parse(&uri.parse().unwrap(), body).is_none(),
                "{uri}"
            );
        }
    }

    #[test]
    fn hosted_gemini_qualifies_only_the_text_output_mode() {
        let uri = "/v1beta/models/fixture:generateContent".parse().unwrap();
        let parse = |config| {
            HostedTextRequest::parse(
                &uri,
                &serde_json::to_vec(&json!({
                    "contents":[{"parts":[{"text":"hi"}]}],
                    "generationConfig": config,
                }))
                .unwrap(),
            )
        };
        let default = parse(json!({"maxOutputTokens":16})).unwrap();
        let body: Value = serde_json::from_slice(default.body()).unwrap();
        assert_eq!(
            body["generationConfig"]["responseModalities"],
            json!(["TEXT"])
        );
        for modalities in [json!([]), json!(["TEXT"])] {
            let parsed =
                parse(json!({"maxOutputTokens":16,"responseModalities":modalities})).unwrap();
            assert_eq!(parsed.body(), default.body());
        }
        for modalities in [json!(["TEXT", "IMAGE"]), json!(["AUDIO"]), Value::Null] {
            assert!(parse(json!({"maxOutputTokens":16,"responseModalities":modalities})).is_none());
        }
    }

    #[test]
    fn hosted_gemini_replays_signed_model_text_for_generation_and_counting_only() {
        let uri = "/v1beta/models/fixture:generateContent".parse().unwrap();
        let stream_uri = "/v1beta/models/fixture:streamGenerateContent?alt=sse"
            .parse()
            .unwrap();
        let count_uri = "/v1beta/models/fixture:countTokens".parse().unwrap();
        let contents = json!([
            {"role":"user","parts":[{"text":"Hi"}]},
            {"role":"model","parts":[{"text":"Thought","thought":true},
                {"text":"Hello","thoughtSignature":"c2lnMQ=="},
                {"text":"","thoughtSignature":"c2lnMg=="},
                {"thoughtSignature":"c2lnMw=="}]},
            {"role":"user","parts":[{"text":"Continue."}]}
        ]);
        let generate = |contents: &Value| {
            serde_json::to_vec(&json!({
                "contents":contents,"generationConfig":{"maxOutputTokens":16}
            }))
            .unwrap()
        };
        let count = |contents: &Value| {
            hosted_token_count_model(
                WireApi::Gemini,
                &count_uri,
                &serde_json::to_vec(&json!({"contents":contents})).unwrap(),
            )
        };
        for uri in [&uri, &stream_uri] {
            let request = HostedTextRequest::parse(uri, &generate(&contents)).unwrap();
            let sent: Value = serde_json::from_slice(request.body()).unwrap();
            assert_eq!(sent["contents"], contents);
        }
        assert_eq!(count(&contents), Ok("fixture".into()));
        assert!(
            hosted_gemini_cache_input(
                &serde_json::to_vec(&json!({"model":"models/fixture","contents":contents}))
                    .unwrap(),
                true,
            )
            .is_none()
        );
        let mut wrong_role = contents.clone();
        wrong_role[1]["role"] = json!("user");
        assert!(HostedTextRequest::parse(&uri, &generate(&wrong_role)).is_none());
        assert!(count(&wrong_role).is_err());
        for bad_part in [
            json!({"thought":true}),
            json!({"text":"","thoughtSignature":""}),
            json!({"text":"hi","thoughtSignature":null}),
            json!({"thoughtSignature":"c2lnMQ==","thought":"true"}),
            json!({"thoughtSignature":"c2lnMQ==","functionCall":{"name":"lookup"}}),
            json!({"thoughtSignature":"c2lnMQ==","inlineData":{"mimeType":"image/png"}}),
        ] {
            let mut bad = contents.clone();
            bad[1]["parts"][0] = bad_part;
            assert!(HostedTextRequest::parse(&uri, &generate(&bad)).is_none());
            assert!(count(&bad).is_err());
        }
    }
}
