use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::LazyLock;

const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_MESSAGE_CHARS: usize = 2_048;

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
    pub message: Option<String>,
    pub redacted: bool,
    pub truncated: bool,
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
        details
    }

    fn empty(http_status: Option<u16>) -> Self {
        Self {
            http_status: http_status.filter(|status| (100..600).contains(status)),
            code: None,
            error_type: None,
            parameter: None,
            request_id: None,
            message: None,
            redacted: false,
            truncated: false,
        }
    }

    pub fn sanitized(&self) -> Self {
        let mut details = Self::empty(self.http_status);
        details.code = self.code.as_deref().and_then(safe_identifier);
        details.error_type = self.error_type.as_deref().and_then(safe_identifier);
        details.parameter = self.parameter.as_deref().and_then(safe_parameter);
        details.request_id = self.request_id.as_deref().and_then(safe_request_id);
        details.redacted = self.redacted
            || self.code.is_some() && details.code.is_none()
            || self.error_type.is_some() && details.error_type.is_none()
            || self.parameter.is_some() && details.parameter.is_none()
            || self.request_id.is_some() && details.request_id.is_none();
        details.truncated = self.truncated;
        if let Some(message) = &self.message {
            details.set_message(message);
        }
        details
    }

    fn set_message(&mut self, message: &str) {
        let (message, redacted, truncated) = sanitize_message(message);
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
        details.redacted |= error_payload
            .get("redacted")
            .and_then(Value::as_bool)
            .unwrap_or_default();
        details.truncated |= error_payload
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or_default();
        details
    }
}

fn safe_identifier(identifier_text: &str) -> Option<String> {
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

fn safe_request_id(request_id: &str) -> Option<String> {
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

pub(super) fn sanitize_message(raw_message: &str) -> (String, bool, bool) {
    static SENSITIVE: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            r#"(?i)\b(?:authorization|proxy-authorization|cookie|set-cookie|x-api-key|api[_ -]?key|access[_ -]?token|refresh[_ -]?token|id[_ -]?token|password|secret)\b[\"']?\s*[:=]\s*(?:\"[^\"]*\"|'[^']*'|[^\n,;]+)"#,
            r"(?i)\b(?:bearer|basic)\s+[^\s,;]+",
            r"(?i)\b(?:https?|wss?)://[^\s<>]+",
            r#"[^\s<>\"'@]+@[^\s<>\"'@]+"#,
            r"(?i)\b(?:sk-|sess-|org-|user-|acct_|acc-)[a-z0-9_./+-]+",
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
