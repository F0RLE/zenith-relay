use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::LazyLock;

const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_MESSAGE_CHARS: usize = 2_048;

/// A failure observed by Relay while reading an upstream WebSocket response.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WebsocketStreamFailure {
    EofBeforeTerminal,
    CloseBeforeTerminal,
    ReadFailed,
    UnexpectedFrame,
    HeartbeatTimeout,
    HeartbeatFailed,
    InvalidEventJson,
    InvalidEventType,
    InvalidResponseId,
    ResponseIdChanged,
    UnexpectedTextOnlyOutput,
}

impl std::fmt::Display for WebsocketStreamFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::EofBeforeTerminal => "eof_before_terminal",
            Self::CloseBeforeTerminal => "close_before_terminal",
            Self::ReadFailed => "read_failed",
            Self::UnexpectedFrame => "unexpected_frame",
            Self::HeartbeatTimeout => "heartbeat_timeout",
            Self::HeartbeatFailed => "heartbeat_failed",
            Self::InvalidEventJson => "invalid_event_json",
            Self::InvalidEventType => "invalid_event_type",
            Self::InvalidResponseId => "invalid_response_id",
            Self::ResponseIdChanged => "response_id_changed",
            Self::UnexpectedTextOnlyOutput => "unexpected_text_only_output",
        })
    }
}

impl std::error::Error for WebsocketStreamFailure {}

/// Only local, bounded classifications. Never retain a Close reason, private
/// status code, frame contents or the transport library's error string.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WebsocketStreamDetail {
    CloseNormalOrUnspecified,
    CloseGoingAway,
    CloseProtocol,
    ClosePolicy,
    CloseTooLarge,
    CloseInternal,
    CloseRestart,
    CloseTryLater,
    CloseOther,
    ReadReset,
    ReadAborted,
    ReadEof,
    ReadTimeout,
    ReadIo,
    ReadProtocol,
    ReadTooLarge,
    ReadEncoding,
    ReadOther,
}

impl WebsocketStreamDetail {
    pub(crate) fn close(code: u16) -> Self {
        match code {
            // Both socket adapters normalize absent codes to Normal.
            1000 | 1005 => Self::CloseNormalOrUnspecified,
            1001 => Self::CloseGoingAway,
            1002 => Self::CloseProtocol,
            1008 => Self::ClosePolicy,
            1009 => Self::CloseTooLarge,
            1011 => Self::CloseInternal,
            1012 => Self::CloseRestart,
            1013 => Self::CloseTryLater,
            _ => Self::CloseOther,
        }
    }

    pub(crate) fn failure(self) -> WebsocketStreamFailure {
        match self {
            Self::CloseNormalOrUnspecified
            | Self::CloseGoingAway
            | Self::CloseProtocol
            | Self::ClosePolicy
            | Self::CloseTooLarge
            | Self::CloseInternal
            | Self::CloseRestart
            | Self::CloseTryLater
            | Self::CloseOther => WebsocketStreamFailure::CloseBeforeTerminal,
            _ => WebsocketStreamFailure::ReadFailed,
        }
    }
}

impl std::fmt::Display for WebsocketStreamDetail {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.failure(), formatter)
    }
}

impl std::error::Error for WebsocketStreamDetail {}

/// The check that rejected the reported route, not necessarily every candidate.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinuationMismatch {
    RouteFingerprintUnavailable,
    PreviousResponseRoute,
    ToolResultRoute,
    HistoryRoute,
    BridgeProtocol,
    BridgeCandidate,
    AmbiguousHistory,
    ReplayModel,
    ReplayProviderState,
    ReplayToolOutput,
    AdapterHistory,
    Other,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinuationRejection {
    pub reason: ContinuationMismatch,
    pub runtime_retired: bool,
}

/// Last locally observed loss of this exact native replay. Absence of
/// evidence does not distinguish a restart from an unknown predecessor.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeReplayMiss {
    Unobserved,
    Expired,
    Superseded,
    EntryCapacity,
    ByteBudget,
    Oversized,
}

/// Bounded labels only: effort and turn metadata are client-controlled.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningLevel {
    None,
    Disabled,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    Ultra,
    Persistent,
    Other,
}

impl ReasoningLevel {
    pub(crate) fn observed(effort: &str) -> Self {
        match crate::catalog::canonical_reasoning_level(effort).as_str() {
            "none" => Self::None,
            "disabled" => Self::Disabled,
            "minimal" => Self::Minimal,
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            "xhigh" => Self::Xhigh,
            "max" => Self::Max,
            "ultra" => Self::Ultra,
            "persistent" => Self::Persistent,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningConstraint {
    PoolPolicy,
    StreamingRequired,
    CodexRoute,
    ModelLevels,
    Adapter,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningRejection {
    pub reason: ReasoningConstraint,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<ReasoningLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_mode: Option<ReasoningLevel>,
}

/// A bounded error envelope, never the provider's response body or headers.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", from = "Value")]
pub struct UpstreamErrorDetails {
    pub http_status: Option<u16>,
    pub code: Option<String>,
    pub error_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parameter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Provider-supplied account verification or appeal destination, when the
    /// refusal carries one. Validated https URL, never a raw response body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_url: Option<String>,
    pub message: Option<String>,
    pub redacted: bool,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub websocket_stream_failure: Option<WebsocketStreamFailure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub websocket_stream_detail: Option<WebsocketStreamDetail>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub continuation_mismatch: Option<ContinuationRejection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_replay_miss: Option<NativeReplayMiss>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_rejection: Option<ReasoningRejection>,
}

impl UpstreamErrorDetails {
    pub fn from_response(
        http_status: Option<u16>,
        response_body: &[u8],
        headers: &reqwest::header::HeaderMap,
    ) -> Self {
        Self::from_response_body(http_status, response_body).with_response_headers(headers)
    }

    pub(crate) fn with_response_headers(mut self, headers: &reqwest::header::HeaderMap) -> Self {
        if self.request_id.is_none() {
            for name in ["x-request-id", "openai-request-id", "request-id"] {
                if let Some(value) = headers.get(name) {
                    let request_id = value.to_str().ok().and_then(safe_request_id);
                    self.redacted |= request_id.is_none();
                    if request_id.is_some() {
                        self.request_id = request_id;
                        break;
                    }
                }
            }
        }
        self
    }

    pub fn from_response_body(http_status: Option<u16>, response_body: &[u8]) -> Self {
        let payload = (response_body.len() <= MAX_BODY_BYTES)
            .then(|| serde_json::from_slice::<Value>(response_body).ok())
            .flatten();
        Self::from_decoded_body(http_status, response_body, payload.as_ref())
    }

    pub(crate) fn from_decoded_body(
        http_status: Option<u16>,
        response_body: &[u8],
        payload: Option<&Value>,
    ) -> Self {
        if response_body.len() > MAX_BODY_BYTES {
            return Self {
                truncated: true,
                ..Self::empty(http_status)
            };
        }
        match payload {
            Some(error_payload) => Self::from_value(http_status, error_payload),
            None => {
                let mut details = Self::empty(http_status);
                let text = String::from_utf8_lossy(response_body);
                if text.trim_start().starts_with(['<', '{', '['])
                    || text
                        .lines()
                        .any(|line| line.starts_with("data:") || line.starts_with("event:"))
                {
                    details.redacted = true;
                } else {
                    details.set_message(&text);
                }
                details
            }
        }
    }

    pub fn from_value(http_status: Option<u16>, error_payload: &Value) -> Self {
        let mut details = Self::empty(http_status);
        let envelope = [
            "/error",
            "/response/error",
            "/body/error",
            "/detail",
            "/body",
            "/response",
            "",
        ]
        .into_iter()
        .filter_map(|path| error_payload.pointer(path))
        .find(|candidate| {
            candidate.is_string()
                || candidate.as_object().is_some_and(|error_fields| {
                    [
                        "message",
                        "detail",
                        "code",
                        "type",
                        "request_id",
                        "requestId",
                    ]
                    .iter()
                    .any(|key| error_fields.contains_key(*key))
                })
        });
        if let Some(envelope) = envelope {
            let code = envelope
                .get("code")
                .or_else(|| envelope.pointer("/details/error_code"))
                .and_then(|code_value| {
                    code_value.as_str().map(str::to_owned).or_else(|| {
                        code_value
                            .as_u64()
                            .map(|numeric_code| numeric_code.to_string())
                    })
                });
            details.code = code.as_deref().and_then(safe_identifier);
            let error_type = envelope
                .get("type")
                .or_else(|| envelope.get("errorType"))
                .or_else(|| envelope.get("status"))
                .and_then(Value::as_str);
            details.error_type = error_type.and_then(safe_identifier);
            let parameter = envelope
                .get("param")
                .or_else(|| envelope.get("parameter"))
                .and_then(Value::as_str);
            details.parameter = parameter.and_then(safe_parameter);
            details.redacted |= parameter.is_some() && details.parameter.is_none();
            let request_id = envelope
                .get("request_id")
                .or_else(|| envelope.get("requestId"))
                .or_else(|| error_payload.get("request_id"))
                .or_else(|| error_payload.get("requestId"))
                .and_then(Value::as_str);
            details.request_id = request_id.and_then(safe_request_id);
            details.redacted |= code.is_some() && details.code.is_none()
                || error_type.is_some() && details.error_type.is_none()
                || request_id.is_some() && details.request_id.is_none();
            if let Some(message) = envelope.as_str().or_else(|| {
                envelope
                    .get("message")
                    .or_else(|| envelope.get("detail"))
                    .and_then(Value::as_str)
            }) {
                details.set_message(message);
            }
        }
        details.validation_url = validation_url(error_payload);
        details
    }

    pub(crate) fn websocket_close(detail: WebsocketStreamDetail) -> Self {
        Self {
            websocket_stream_failure: Some(detail.failure()),
            websocket_stream_detail: Some(detail),
            ..Self::empty(None)
        }
    }

    fn empty(http_status: Option<u16>) -> Self {
        Self {
            http_status: http_status.filter(|status| (100..600).contains(status)),
            code: None,
            error_type: None,
            parameter: None,
            request_id: None,
            validation_url: None,
            message: None,
            redacted: false,
            truncated: false,
            websocket_stream_failure: None,
            websocket_stream_detail: None,
            continuation_mismatch: None,
            native_replay_miss: None,
            reasoning_rejection: None,
        }
    }

    pub fn sanitized(&self) -> Self {
        let mut details = Self::empty(self.http_status);
        details.code = self.code.as_deref().and_then(safe_identifier);
        details.error_type = self.error_type.as_deref().and_then(safe_identifier);
        details.parameter = self.parameter.as_deref().and_then(safe_parameter);
        details.request_id = self.request_id.as_deref().and_then(safe_request_id);
        details.validation_url = self.validation_url.as_deref().and_then(safe_validation_url);
        details.redacted = self.redacted
            || self.code.is_some() && details.code.is_none()
            || self.error_type.is_some() && details.error_type.is_none()
            || self.parameter.is_some() && details.parameter.is_none()
            || self.request_id.is_some() && details.request_id.is_none()
            || self.validation_url.is_some() && details.validation_url.is_none();
        details.truncated = self.truncated;
        details.websocket_stream_failure = self.websocket_stream_failure;
        details.websocket_stream_detail = self
            .websocket_stream_detail
            .filter(|detail| Some(detail.failure()) == self.websocket_stream_failure);
        details.continuation_mismatch = self.continuation_mismatch;
        details.native_replay_miss = self.native_replay_miss;
        details.reasoning_rejection = self.reasoning_rejection;
        if let Some(message) = &self.message {
            details.set_message(message);
        }
        details
    }

    fn set_message(&mut self, message: &str) {
        let (message, redacted, truncated) = sanitize_error_message(message, self.code.as_deref());
        self.message = (!message.is_empty()).then_some(message);
        self.redacted |= redacted;
        self.truncated |= truncated;
    }
}

impl From<Value> for UpstreamErrorDetails {
    fn from(error_payload: Value) -> Self {
        let status = error_payload
            .get("httpStatus")
            .and_then(Value::as_u64)
            .and_then(|status| u16::try_from(status).ok());
        let mut details = Self::from_value(status, &error_payload);
        if details.validation_url.is_none() {
            details.validation_url = ["validationUrl", "validation_url"]
                .into_iter()
                .find_map(|key| error_payload.get(key).and_then(Value::as_str))
                .and_then(safe_validation_url);
        }
        details.redacted |= error_payload
            .get("redacted")
            .and_then(Value::as_bool)
            .unwrap_or_default();
        details.truncated |= error_payload
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or_default();
        // Restore the typed local observation from storage. Live provider
        // envelopes go through from_value and do not set this field.
        details.websocket_stream_failure = error_payload
            .get("websocketStreamFailure")
            .and_then(|failure| WebsocketStreamFailure::deserialize(failure).ok());
        details.websocket_stream_detail = error_payload
            .get("websocketStreamDetail")
            .and_then(|detail| WebsocketStreamDetail::deserialize(detail).ok())
            .filter(|detail| Some(detail.failure()) == details.websocket_stream_failure);
        details.continuation_mismatch = error_payload
            .get("continuationMismatch")
            .and_then(|reason| ContinuationRejection::deserialize(reason).ok());
        details.native_replay_miss = error_payload
            .get("nativeReplayMiss")
            .and_then(|reason| NativeReplayMiss::deserialize(reason).ok());
        details.reasoning_rejection = error_payload
            .get("reasoningRejection")
            .and_then(|reason| ReasoningRejection::deserialize(reason).ok());
        details
    }
}

pub(crate) fn safe_identifier(identifier_text: &str) -> Option<String> {
    let normalized = crate::normalize_error_code(identifier_text)?;
    let (_, redacted, truncated) = sanitize_message(identifier_text);
    (!redacted && !truncated && !normalized.starts_with("eyj"))
        .then(|| identifier_text.trim().to_string())
}

// Fixed API and Relay validation paths, not user-selected tool names, keys or values.
fn safe_parameter(value: &str) -> Option<String> {
    matches!(
        value,
        "model"
            | "endpoint"
            | "service_tier"
            | "previous_response_id"
            | "include"
            | "input"
            | "input.type"
            | "input.name"
            | "input.call_id"
            | "input.arguments"
            | "input.content"
            | "input.output"
            | "input.file_id"
            | "input.async"
            | "input.caller"
            | "input.encrypted_content"
            | "input.agent_message.encrypted_content"
            | "input.run_officejs.batch"
            | "input.run_officejs.batch.call_id"
            | "text"
            | "text.verbosity"
            | "text.format"
            | "text.format.name"
            | "text.format.schema"
            | "text.format.strict"
            | "response_format"
            | "reasoning"
            | "reasoning.effort"
            | "reasoning.summary"
            | "max_tokens"
            | "max_output_tokens"
            | "max_completion_tokens"
            | "temperature"
            | "seed"
            | "top_k"
            | "tool_choice"
            | "tool_choice.function"
            | "tools"
            | "tools.type"
            | "tools.name"
            | "tools.description"
            | "tools.parameters"
            | "tools.parameters.encrypted"
            | "tools.allowed_callers"
            | "tools.defer_loading"
            | "tools.cache_control"
            | "tools.external_web_access"
            | "tools.filters.allowed_domains"
            | "tools.user_location"
            | "tools.web_search"
            | "tool_reference"
            | "tool_reference.tool_name"
            | "tool_calls.async"
            | "tool_calls.caller"
            | "tool_calls.function.arguments"
            | "tool_calls.function.name"
            | "tool_calls.id"
            | "tool_calls.namespace"
            | "cache_control"
            | "client_metadata"
            | "metadata"
            | "stream_options.include_usage"
            | "output.function_call.arguments"
            | "output.structured_output"
            | "output.relay.catalog.budget"
            | "response.json"
            | "response.serialization"
            | "response.status"
            | "response.terminal"
            | "response.output"
            | "response.output_item.changed"
            | "response.output_item.index"
            | "response.output_item.shape"
            | "response.output_item.id"
            | "response.output_item.type"
            | "response.output_item.name"
            | "response.output_item.call_id"
            | "response.output_item.content"
            | "response.output_item.summary"
            | "response.output_item.encrypted_content"
            | "response.output_item.phase"
            | "response.output_item.status"
            | "response.output_item.role"
            | "response.output_item.arguments"
            | "response.output_item.input"
            | "response.output_item.caller"
            | "response.output_item.async"
            | "response.output_item.namespace"
            | "response.output_item.action"
            | "response.output_item.action.type"
            | "response.output_item.action.query"
            | "response.output_item.action.queries"
            | "response.output_item.action.sources"
            | "response.output_item.action.url"
            | "response.output_item.action.pattern"
            | "response.output_item.action.changed"
            | "response.output_item.results"
            | "response.output_item.output"
            | "response.output_item.error"
            | "response.output_item.server_label"
            | "response.output_item.tools"
            | "response.output_item.approval_request_id"
            | "response.output_item.container_id"
            | "response.output_item.code"
            | "response.output_item.result"
            | "stream.response_size"
            | "stream.event.json"
            | "stream.terminal"
            | "output.tool_call"
            | "output.run_officejs.status"
            | "output.run_officejs.name"
            | "output.run_officejs.tool"
            | "output.run_officejs.tool_choice"
            | "output.run_officejs.call_id"
            | "output.run_officejs.references"
            | "output.run_officejs.parallel_tool_calls"
            | "output.run_officejs.args"
            | "output.run_officejs.args.frame"
            | "output.run_officejs.args.frame.header"
            | "output.run_officejs.args.frame.separator"
            | "output.run_officejs.args.frame.field"
            | "output.run_officejs.args.frame.args"
            | "output.run_officejs.args.frame.duplicate_field"
            | "output.run_officejs.args.schema"
            | "output.run_officejs.args.json"
            | "output.run_officejs.args.object"
            | "output.run_officejs.args.json.eof"
            | "output.run_officejs.args.json.syntax"
    )
    .then(|| value.to_owned())
}

/// Provider verification links are shown to the user and copied into
/// diagnostics, so keep only a bounded, credential-free https destination.
pub(crate) fn safe_validation_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.len() < 12 || raw.len() > 2048 || !raw.bytes().all(|byte| byte.is_ascii_graphic()) {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some_and(|host| !host.is_empty())
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| raw.to_string())
}

pub(crate) fn validation_url_from_body(response_body: &[u8]) -> Option<String> {
    let payload: Value = serde_json::from_slice(response_body).ok()?;
    validation_url(&payload)
}

fn validation_url(payload: &Value) -> Option<String> {
    let details = payload
        .pointer("/error/details")
        .or_else(|| payload.pointer("/response/error/details"))
        .or_else(|| payload.pointer("/body/error/details"))
        .and_then(Value::as_array);
    if let Some(details) = details {
        for detail in details {
            let metadata = detail.get("metadata");
            for key in ["validation_url", "appeal_url", "validationUrl", "appealUrl"] {
                if let Some(url) = metadata
                    .and_then(|metadata| metadata.get(key))
                    .and_then(Value::as_str)
                    .and_then(safe_validation_url)
                {
                    return Some(url);
                }
            }
        }
    }
    ["validation_url", "appeal_url", "validationUrl", "appealUrl"]
        .into_iter()
        .find_map(|key| payload.get(key).and_then(Value::as_str))
        .and_then(safe_validation_url)
}

pub(crate) fn safe_request_id(request_id: &str) -> Option<String> {
    let request_id = request_id.trim();
    let suffix = request_id
        .strip_prefix("gwreq_")
        .or_else(|| request_id.strip_prefix("req_"))?;
    (request_id.len() <= 128
        && suffix.len() >= 8
        && suffix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')))
    .then(|| request_id.to_string())
}

/// A provider can echo the entire input after `Invalid prompt:`. Recognize
/// only complete, bounded explanations; never copy the suffix into a label.
fn invalid_prompt_label(raw: &str) -> &'static str {
    let reason = raw
        .split_once(':')
        .filter(|(prefix, _)| prefix.trim().eq_ignore_ascii_case("invalid prompt"))
        .map(|(_, reason)| reason.trim().trim_end_matches('.'))
        .filter(|reason| reason.len() <= 96)
        .unwrap_or_default();
    match reason.to_ascii_lowercase().as_str() {
        "context_length_exceeded"
        | "maximum context length exceeded"
        | "context window exceeded" => "Prompt exceeds context limit (invalid_prompt)",
        "invalid input format" | "invalid prompt format" | "malformed input" => {
            "Invalid prompt format (invalid_prompt)"
        }
        "content_policy_violation" | "content policy violation" => {
            "Prompt rejected by content policy (invalid_prompt)"
        }
        _ => "Invalid prompt (invalid_prompt)",
    }
}

/// Shared by stored diagnostics and native errors. Labels are display-only:
/// neither a redacted echo nor its replacement is evidence for retry.
pub(crate) fn sanitize_error_message(raw: &str, code: Option<&str>) -> (String, bool, bool) {
    let (clean, redacted, truncated) = sanitize_message(raw);
    if matches!(
        crate::ErrorOrigin::unprefixed_message(&clean),
        "[redacted]" | "Invalid [redacted]" | "Invalid request: [redacted]"
    ) {
        let label = match code {
            Some("invalid_prompt") => {
                invalid_prompt_label(crate::ErrorOrigin::unprefixed_message(raw))
            }
            Some("context_length_exceeded") => "Context limit exceeded (context_length_exceeded)",
            Some("context_window_exceeded") => "Context limit exceeded (context_window_exceeded)",
            Some("context_too_large") => "Context limit exceeded (context_too_large)",
            Some("validation_error") => "Request validation failed (validation_error)",
            Some("invalid_request") => "Invalid request (invalid_request)",
            Some("invalid_request_error") => "Invalid request (invalid_request_error)",
            Some("invalid_argument") => "Invalid argument (invalid_argument)",
            _ => return (clean, redacted, truncated),
        };
        return (label.to_owned(), true, truncated);
    }
    (clean, redacted, truncated)
}

pub(super) fn sanitize_message(raw_message: &str) -> (String, bool, bool) {
    static SENSITIVE: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            r#"(?i)\b(?:authorization|proxy-authorization|cookie|set-cookie|x-api-key|api[_ -]?key|(?:access|refresh|id)[_ -]?token|token|password|(?:client[_ -]?)?secret)\b[\"']?\s*[:=]\s*(?:\"(?:\\.|[^\"\\])*\"|'(?:\\.|[^'\\])*'|[^\n,;]+)"#,
            r"(?i)\b(?:bearer|basic)\s+[^\s,;]+",
            r"(?i)\b(?:https?|wss?)://[^\s<>]+",
            r#"[^\s<>\"'@]+@[^\s<>\"'@]+"#,
            r"(?i)\b(?:[spr]k[-_]|rlk_|znt_|zrs_|ghp_|github_pat_|xox[baprs]-|sess-|org-|user-|acct_|acc-)[a-z0-9_./+=-]+",
            r"\beyJ[A-Za-z0-9_-]+(?:\.[A-Za-z0-9_-]+){1,2}",
            r"(?i)\b[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\b",
            r"\b[A-Za-z0-9_+/=-]{40,}\b",
            r#"(?is)\b(?:prompt|messages|request[_ ]?body|input(?:[_ ]?text)?|output|conversation|content|arguments)\b[\"']?\s*[:=].*"#,
            r#"(?is)\b(?:received|provided|supplied|got)\s*[:=]\s*.*"#,
        ].into_iter().map(|pattern| Regex::new(pattern).expect("static diagnostic redaction regex")).collect()
    });
    let mut message = raw_message
        .chars()
        .take(MAX_BODY_BYTES)
        .map(|ch| {
            if (ch.is_control() && !matches!(ch, '\n' | '\t'))
                || matches!(ch, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
                ' '
            } else {
                ch
            }
        })
        .collect::<String>();
    let mut redacted = false;
    for pattern in SENSITIVE.iter() {
        redacted |= pattern.is_match(&message);
        message = pattern.replace_all(&message, "[redacted]").into_owned();
    }
    let message = message.trim();
    let truncated =
        raw_message.chars().count() > MAX_BODY_BYTES || message.chars().count() > MAX_MESSAGE_CHARS;
    (
        message.chars().take(MAX_MESSAGE_CHARS).collect(),
        redacted,
        truncated,
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn adapter_parameter_survives_storage_but_arbitrary_paths_are_redacted() {
        for parameter in [
            "model",
            "response.json",
            "output.run_officejs.args.json.syntax",
            "output.run_officejs.args.frame.header",
            "output.run_officejs.args.frame.separator",
            "service_tier",
            "text.format",
            "text.verbosity",
            "tools.parameters.encrypted",
            "previous_response_id",
            "response.output_item.namespace",
            "response.output_item.action",
            "response.output_item.results",
            "response.output_item.output",
            "response.output_item.error",
            "response.output_item.server_label",
            "response.output_item.tools",
            "response.output_item.approval_request_id",
            "response.output_item.container_id",
            "response.output_item.code",
            "response.output_item.result",
        ] {
            let details = super::UpstreamErrorDetails::from_value(
                Some(502),
                &serde_json::json!({
                    "error":{"code":"adapter_upstream_response_invalid","param":parameter,"message":"Invalid response"}
                }),
            );
            assert_eq!(details.parameter.as_deref(), Some(parameter));
            let stored: super::UpstreamErrorDetails =
                serde_json::from_value(serde_json::to_value(details.sanitized()).unwrap()).unwrap();
            assert_eq!(stored.parameter.as_deref(), Some(parameter));
        }
        let details = super::UpstreamErrorDetails::from_value(
            Some(502),
            &serde_json::json!({
                "error":{"code":"adapter_upstream_response_invalid","param":"output.private-user-content","message":"Invalid response"}
            }),
        );
        assert!(details.parameter.is_none());
        assert!(details.redacted);
    }
    #[test]
    fn response_headers_supply_only_safe_request_ids_without_body_echoes() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("x-request-id", "req_synthetic1234".parse().unwrap());
        let details = super::UpstreamErrorDetails::from_response(
            Some(403),
            br#"{"error":{"code":"model_not_allowed"}}"#,
            &headers,
        );
        assert_eq!(details.request_id.as_deref(), Some("req_synthetic1234"));
        headers.insert("x-request-id", "synthetic-secret-material".parse().unwrap());
        let details = super::UpstreamErrorDetails::from_response(Some(403), b"{}", &headers);
        assert!(details.request_id.is_none());
        assert!(details.redacted);
    }
    use super::*;
    use serde_json::json;

    #[test]
    fn deserialization_rechecks_secrets_and_preserves_safe_unknown_identifiers() {
        let details: UpstreamErrorDetails = serde_json::from_value(json!({
            "httpStatus": 422, "code": "future_validation_error", "errorType": "INVALID_ARGUMENT",
            "message": "Invalid request: \"access_token\":\"synthetic-private\", input: synthetic-echo",
            "redacted": false, "truncated": true
        })).unwrap();
        assert_eq!(details.error_type.as_deref(), Some("INVALID_ARGUMENT"));
        assert_eq!(details.code.as_deref(), Some("future_validation_error"));
        assert!(details.redacted && details.truncated);
        assert!(
            !serde_json::to_string(&details)
                .unwrap()
                .contains("synthetic-")
        );
        assert_eq!(details.sanitized(), details);
    }

    #[test]
    fn jwt_and_malformed_structured_bodies_cannot_be_saved_as_plain_text() {
        let details = UpstreamErrorDetails::from_value(
            None,
            &json!({"error": {
                "code": "sk-synthetic-secret", "message": "Invalid token eyJabc.eyJdef.synthetic. \"messages\": synthetic-echo"
            }}),
        );
        assert!(details.redacted);
        assert!(details.code.is_none());
        assert!(!details.message.unwrap().contains("synthetic"));
        for body in [
            b"{\"input\":\"synthetic".as_slice(),
            b"data: {\"delta\":\"synthetic\"}\n\n",
        ] {
            let details = UpstreamErrorDetails::from_response_body(Some(502), body);
            assert!(details.redacted);
            assert!(details.message.is_none());
        }
    }

    #[test]
    fn numeric_provider_code_and_status_are_not_replaced_by_relay_codes() {
        let details = UpstreamErrorDetails::from_value(
            Some(400),
            &json!({"error": {
                "code": 400, "status": "INVALID_ARGUMENT", "message": "Invalid field: generationConfig"
            }}),
        );
        assert_eq!(details.code.as_deref(), Some("400"));
        assert_eq!(details.error_type.as_deref(), Some("INVALID_ARGUMENT"));
        assert_eq!(details.http_status, Some(400));
    }

    #[test]
    fn unknown_codes_and_nested_messages_remain_inspectable() {
        let detail = UpstreamErrorDetails::from_value(
            Some(422),
            &json!({
                "response": {"error": {"code": "future_validation_error", "type": "invalid_request_error", "message": "Invalid parameter: input[2].id"}},
                "input": "synthetic request content must not be retained"
            }),
        );
        assert_eq!(detail.code.as_deref(), Some("future_validation_error"));
        assert_eq!(
            detail.message.as_deref(),
            Some("Invalid parameter: input[2].id")
        );
        assert_eq!(detail.http_status, Some(422));
        assert!(
            !serde_json::to_string(&detail)
                .unwrap()
                .contains("synthetic request content")
        );
    }

    #[test]
    fn credentials_urls_identities_and_echoed_prompts_are_redacted() {
        let detail = UpstreamErrorDetails::from_value(
            Some(401),
            &json!({"error": {
                "code": "invalid_api_key",
                "message": "Authentication failed: Bearer synthetic-access. Contact private@example.test at https://example.test/?key=synthetic. prompt: synthetic conversation"
            }}),
        );
        let serialized = serde_json::to_string(&detail).unwrap();
        assert!(detail.redacted);
        assert!(serialized.contains("Authentication failed"));
        for private in [
            "synthetic-access",
            "private@example",
            "https://",
            "synthetic conversation",
        ] {
            assert!(!serialized.contains(private));
        }
    }

    #[test]
    fn verification_links_are_extracted_validated_and_round_trip() {
        let detail = UpstreamErrorDetails::from_value(
            Some(403),
            &json!({"error": {"code": "VALIDATION_REQUIRED", "details": [{
                "metadata": {"validation_url": "https://accounts.google.com/verify?token=synthetic"}
            }]}}),
        );
        assert_eq!(
            detail.validation_url.as_deref(),
            Some("https://accounts.google.com/verify?token=synthetic")
        );
        let appeal = UpstreamErrorDetails::from_value(
            Some(403),
            &json!({"error": {"details": [{"metadata": {"appeal_url": "https://support.example.test/appeal"}}]}}),
        );
        assert_eq!(
            appeal.validation_url.as_deref(),
            Some("https://support.example.test/appeal")
        );
        for invalid in [
            "http://accounts.google.com/verify",
            "https://user:pass@accounts.google.com/verify",
            "https://accounts.google.com/verify with space",
            "not a url",
        ] {
            assert!(safe_validation_url(invalid).is_none(), "{invalid}");
        }
        let stored = serde_json::to_value(&detail).unwrap();
        assert_eq!(
            stored["validationUrl"],
            "https://accounts.google.com/verify?token=synthetic"
        );
        let restored: UpstreamErrorDetails = serde_json::from_value(stored).unwrap();
        assert_eq!(restored.validation_url, detail.validation_url);
        assert_eq!(detail.sanitized().validation_url, detail.validation_url);
    }

    #[test]
    fn plain_text_is_bounded_and_html_is_not_retained() {
        let text = UpstreamErrorDetails::from_response_body(
            Some(503),
            b"Provider maintenance in progress",
        );
        assert_eq!(
            text.message.as_deref(),
            Some("Provider maintenance in progress")
        );
        let long = UpstreamErrorDetails::from_value(
            None,
            &json!({"message": "long message ".repeat(500)}),
        );
        assert!(long.truncated);
        assert_eq!(long.message.unwrap().chars().count(), MAX_MESSAGE_CHARS);
        let html =
            UpstreamErrorDetails::from_response_body(Some(502), b"<html>private diagnostic</html>");
        assert!(html.redacted);
        assert!(html.message.is_none());
    }
}
