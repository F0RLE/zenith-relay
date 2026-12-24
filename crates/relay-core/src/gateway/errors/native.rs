use super::response::message_with_request_id;
use crate::ErrorOrigin;
use crate::usage::{
    UpstreamErrorDetails, safe_identifier, safe_request_id, sanitize_error_message,
};
use serde_json::Value;

pub(in crate::gateway) fn native_request_id(id: &str) -> bool {
    safe_request_id(id).is_some()
        || (id.len() == 36 && uuid::Uuid::try_parse(id).is_ok())
        || safe_identifier(id).is_some()
}

/// Rejections contain diagnostics only. A terminal event can also carry partial
/// output, tool arguments and continuation state; never redact those as errors.
pub(super) fn sanitize_envelope(payload: &mut Value, origin: ErrorOrigin, event: bool) -> bool {
    let retry_veto = super::classify::retry_veto(payload);
    let mut filter = NativeError {
        origin,
        request_id: UpstreamErrorDetails::from_value(None, payload).request_id,
        remaining: 128,
        changed: false,
    };
    filter.fields(payload, event, 0);
    // Event headers are private. Preserve just their negative advice for
    // the next hop if it was not already expressed in the public body.
    if retry_veto && !super::classify::retry_veto(payload) {
        payload["retryable"] = Value::Bool(false);
        return true;
    }
    filter.changed
}

struct NativeError {
    origin: ErrorOrigin,
    request_id: Option<String>,
    remaining: usize,
    changed: bool,
}

impl NativeError {
    fn fields(&mut self, value: &mut Value, event: bool, depth: u8) -> bool {
        // Messages and GenerateContent use the exact message as a machine
        // code. Prefix and redact the separate relay_message as usual.
        let native_outcome =
            super::classify::relay_outcome(value).is_some_and(|code| value["message"] == code);
        let Some(fields) = value.as_object_mut() else {
            return false;
        };
        // Each nested error owns its code, not the parent or another array item.
        let code = fields
            .get("code")
            .and_then(Value::as_str)
            .and_then(safe_identifier);
        let count = fields.len();
        fields.retain(|key, value| {
            if native_outcome && key == "message" {
                return true;
            }
            if event && depth == 0 && key == "response" {
                return self.fields(value, true, depth + 1);
            }
            if event && !EVENT_DIAGNOSTICS.contains(&key.as_str()) {
                return !PRIVATE_FIELDS.contains(&key.to_ascii_lowercase().as_str());
            }
            let message_code = code
                .as_deref()
                .filter(|_| matches!(key.as_str(), "message" | "detail"));
            self.diagnostic(key, value, depth, message_code)
        });
        self.changed |= fields.len() != count;
        true
    }

    fn diagnostic(&mut self, key: &str, value: &mut Value, depth: u8, code: Option<&str>) -> bool {
        if self.remaining == 0 || depth >= 8 {
            return false;
        }
        self.remaining -= 1;
        match key {
            "body"
            | "response"
            | "zenith_relay"
            | "usage"
            | "input_tokens_details"
            | "output_tokens_details"
            | "prompt_tokens_details"
            | "completion_tokens_details" => self.fields(value, false, depth + 1),
            "error" | "errors" | "detail" | "details" | "fieldViolations" | "violations"
            | "message" | "description" | "error_description" | "relay_message" => match value {
                Value::Array(items) => {
                    let count = items.len();
                    items.truncate(16);
                    items.retain_mut(|item| self.diagnostic(key, item, depth + 1, None));
                    self.changed |= items.len() != count;
                    true
                }
                Value::Object(_) => self.fields(value, false, depth + 1),
                Value::String(text) => {
                    if key == "error"
                        && text.contains(['_', '-'])
                        && safe_identifier(text).is_some()
                    {
                        return true;
                    }
                    // A second pass must not truncate the explanation to fit our
                    // own label or redact the validated ID we appended earlier.
                    let explanation = ErrorOrigin::unprefixed_message(text);
                    let explanation = self
                        .request_id
                        .as_deref()
                        .and_then(|id| explanation.strip_suffix(id))
                        .and_then(|s| s.strip_suffix(" Request ID: "))
                        .unwrap_or(explanation);
                    let (clean, _, _) = sanitize_error_message(explanation, code);
                    let message = self.origin.prefix_message(&message_with_request_id(
                        clean.trim_end(),
                        self.request_id.as_deref(),
                    ));
                    self.changed |= message != *text;
                    *text = message;
                    true
                }
                _ => value.is_null() || value.is_number(),
            },
            "code" | "error_code" | "type" | "errorType" | "status" | "status_code" | "reason"
            | "origin" | "category" | "param" | "parameter" | "field" | "domain" | "location"
            | "locationType" | "retry_after" | "retry_after_ms" | "retryDelay" | "resets_at"
            | "resets_in_seconds" | "plan_type" => {
                value.is_null()
                    || value.is_number()
                    || value.as_str().and_then(safe_identifier).is_some()
            }
            "request_id" | "requestId" => value.as_str().is_some_and(native_request_id),
            "@type" => value.as_str().is_some_and(|name| {
                name.strip_prefix("type.googleapis.com/")
                    .and_then(safe_identifier)
                    .is_some()
            }),
            // A provider can forbid retries but cannot prove the client saw no output.
            "retryable" => value.as_bool() == Some(false),
            "input_tokens" | "output_tokens" | "total_tokens" | "prompt_tokens"
            | "completion_tokens" | "cached_tokens" | "reasoning_tokens" => value.is_u64(),
            _ => false,
        }
    }
}

const EVENT_DIAGNOSTICS: &[&str] = &[
    "body",
    "error",
    "errors",
    "detail",
    "details",
    "message",
    "error_description",
    "relay_message",
    "code",
    "request_id",
    "requestId",
    "param",
    "parameter",
    "error_code",
    "retryable",
    "zenith_relay",
];

const PRIVATE_FIELDS: &[&str] = &[
    "authorization",
    "headers",
    "cookie",
    "set-cookie",
    "debug",
    "trace",
    "access_token",
    "refresh_token",
    "api_key",
    "password",
    "secret",
    "input",
    "prompt",
];
