//! The explicitly requested Anthropic Messages beta, not portable history.
use crate::error_codes::{
    THREAD_ALREADY_CONTINUED, THREAD_CONTINUE_IN_FLIGHT, THREAD_FINGERPRINT_MISMATCH,
};
pub(crate) use crate::error_codes::{
    THREAD_NOT_FOUND as NOT_FOUND, THREAD_UNSUPPORTED_REQUEST as UNSUPPORTED,
};
use reqwest::header::HeaderMap;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(crate) const BETA: &str = "message-threads-2026-08-12";
pub(crate) const VERSION: &str = "2026-10-21";
pub(crate) const TTL_MS: u64 = 5 * 60_000;

pub(crate) fn betas(headers: &HeaderMap) -> impl Iterator<Item = &[u8]> {
    headers
        .get_all("anthropic-beta")
        .iter()
        .flat_map(|value| value.as_bytes().split(|byte| *byte == b','))
        .map(<[u8]>::trim_ascii)
        .filter(|flag| !flag.is_empty())
}

#[derive(Clone)]
pub(crate) struct MessageThread {
    scope: [u8; 32],
    settings: [u8; 32],
    previous: Option<String>,
}

impl MessageThread {
    pub(crate) fn parse(
        request: &Value,
        headers: &HeaderMap,
        local_key_id: &str,
        public_model: &str,
    ) -> Result<Option<Self>, &'static str> {
        let Some(thread) = request.get("thread").filter(|value| !value.is_null()) else {
            return Ok(None);
        };
        // Header order, repeated lines and object key order do not change
        // the contract. Do not normalize the actual bytes sent upstream.
        let flags = betas(headers).collect::<std::collections::BTreeSet<_>>();
        if crate::transport::is_connection_header(headers, "anthropic-beta")
            || !flags.contains(BETA.as_bytes())
        {
            return Err("thread requires anthropic-beta: message-threads-2026-08-12");
        }
        if crate::transport::is_connection_header(headers, "anthropic-version")
            || crate::transport::single_header(headers, "anthropic-version")
                .is_none_or(|value| value != VERSION)
        {
            return Err("thread requires anthropic-version: 2026-10-21");
        }
        let Some(messages) = request.get("messages").and_then(Value::as_array) else {
            return Err("thread requires a messages array");
        };
        let fields = thread.as_object().ok_or("thread must be an object")?;
        let previous = match fields.get("type").and_then(Value::as_str) {
            Some("create") if fields.len() == 1 && !messages.is_empty() => None,
            Some("continue") if fields.len() == 2 => {
                if request.get("system").is_some() || request.get("tools").is_some() {
                    return Err("thread continuations must omit system and tools");
                }
                Some(
                    fields
                        .get("previous_message_id")
                        .and_then(Value::as_str)
                        .filter(|id| valid_id(id))
                        .ok_or("thread requires a valid previous_message_id")?,
                )
            }
            _ => return Err("thread must create a conversation or continue from its last message"),
        };
        let workspace = authority_header(headers, "anthropic-workspace-id")?;
        let profile = authority_header(headers, "anthropic-user-profile-id")?;
        let scope = crate::json_fingerprint::sha256(&(
            local_key_id,
            crate::model_id_key(public_model),
            workspace,
            profile,
        ))
        .map_err(|_| "message thread authority is invalid")?;
        let mut settings = Sha256::new();
        for flag in flags {
            settings.update((flag.len() as u64).to_be_bytes());
            settings.update(flag);
        }
        settings.update(
            crate::json_fingerprint::canonical_sha256(&request["cache_control"])
                .map_err(|_| "message thread cache policy is invalid")?,
        );
        let mut thread = Self {
            scope,
            settings: settings.finalize().into(),
            previous: None,
        };
        thread.previous = previous.and_then(|id| thread.reference(id));
        Ok(Some(thread))
    }

    pub(crate) fn previous(&self) -> Option<&str> {
        self.previous.as_deref()
    }

    // Keep settings in the binding, not the lookup key: an ID reused with
    // different settings must still collide, not create an alternate owner.
    pub(crate) fn binding(&self, route: &str) -> String {
        format!("{route}:{}", hex::encode(self.settings))
    }

    pub(crate) fn check_binding(&self, binding: &str, route: &str) -> crate::AdapterResult<bool> {
        let Some((owner, settings)) = binding.split_once(':') else {
            return Ok(false);
        };
        if owner != route {
            return Ok(false);
        }
        if settings != hex::encode(self.settings) {
            return Err(crate::AdapterError::message_thread_settings_changed());
        }
        Ok(true)
    }

    pub(crate) fn reference(&self, id: &str) -> Option<String> {
        valid_id(id).then(|| {
            let mut digest = Sha256::new();
            digest.update(self.scope);
            digest.update(id.as_bytes());
            format!("messages-thread:{}", hex::encode(digest.finalize()))
        })
    }
}

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && id.bytes().all(|b| b.is_ascii_graphic() && b != b',')
}

fn authority_header<'a>(
    headers: &'a HeaderMap,
    name: &'static str,
) -> Result<Option<&'a str>, &'static str> {
    if !headers.contains_key(name) {
        return Ok(None);
    }
    if crate::transport::is_connection_header(headers, name) {
        return Err("message thread authority cannot be a connection option");
    }
    crate::transport::single_header(headers, name)
        .and_then(|value| value.to_str().ok())
        .filter(|id| valid_id(id))
        .map(Some)
        .ok_or("message thread authority headers must contain one valid identifier")
}

fn tool_call_block(block: &Value) -> bool {
    matches!(
        block.get("type").and_then(Value::as_str),
        Some("tool_use" | "server_tool_use" | "mcp_tool_use")
    )
}

fn thread_stop(reason: &str, ends_in_call: bool) -> bool {
    match reason {
        "end_turn" | "tool_use" | "stop_sequence" | "pause_turn" => true,
        "max_tokens" => !ends_in_call,
        _ => false,
    }
}

pub(crate) fn response_id(body: &Value) -> Option<&str> {
    let ends_in_call = body
        .get("content")?
        .as_array()?
        .last()
        .is_some_and(tool_call_block);
    (body.get("type").and_then(Value::as_str) == Some("message")
        && thread_stop(body.get("stop_reason")?.as_str()?, ends_in_call)
        && !crate::protocol::response_models::has_executed_fallback(body))
    .then(|| body.get("id")?.as_str().filter(|id| valid_id(id)))
    .flatten()
}

/// Keep only a bounded ID until the existing SSE lifecycle validates message_stop.
#[derive(Default)]
pub(crate) struct ThreadStreamResponse {
    id: Option<String>,
    last_block: Option<(u64, bool)>,
    stopped: bool,
    eligible_stop: bool,
    fallback: bool,
}

impl ThreadStreamResponse {
    pub(crate) fn observe(&mut self, payload: &Value) {
        self.fallback |= crate::protocol::response_models::has_executed_fallback(payload);
        match payload.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                self.id = payload
                    .pointer("/message/id")
                    .and_then(Value::as_str)
                    .filter(|id| valid_id(id))
                    .map(str::to_owned);
            }
            Some("content_block_start")
                if let Some(index) = payload.get("index").and_then(Value::as_u64)
                    && self.last_block.is_none_or(|(last, _)| index > last) =>
            {
                self.last_block = Some((index, tool_call_block(&payload["content_block"])));
            }
            Some("message_delta")
                if let Some(reason) = payload
                    .pointer("/delta/stop_reason")
                    .and_then(Value::as_str) =>
            {
                self.eligible_stop =
                    thread_stop(reason, self.last_block.is_some_and(|(_, call)| call));
            }
            Some("message_stop") => self.stopped = true,
            _ => {}
        }
    }

    pub(crate) fn response_id(&self) -> Option<&str> {
        (self.stopped && self.eligible_stop && !self.fallback)
            .then_some(self.id.as_deref())
            .flatten()
    }
}

/// Do not mistake a missing model, malformed envelope, or network error for a
/// documented pre-execution thread rejection.
pub(crate) fn rejection_code(status: u16, body: &[u8]) -> Option<&'static str> {
    if !matches!(status, 400 | 404) {
        return None;
    }
    let body = crate::strict_json::parse_slice(body).ok()?;
    if body.get("type").and_then(Value::as_str) != Some("error") {
        return None;
    }
    let kind = body.pointer("/error/type")?.as_str()?;
    let code = body.pointer("/error/details/error_code")?.as_str()?;
    match (status, kind, code) {
        (404, "not_found_error", NOT_FOUND) => Some(NOT_FOUND),
        (400, "invalid_request_error", UNSUPPORTED) => Some(UNSUPPORTED),
        (400, "invalid_request_error", THREAD_ALREADY_CONTINUED) => Some(THREAD_ALREADY_CONTINUED),
        (400, "invalid_request_error", THREAD_CONTINUE_IN_FLIGHT) => {
            Some(THREAD_CONTINUE_IN_FLIGHT)
        }
        (400, "invalid_request_error", THREAD_FINGERPRINT_MISMATCH) => {
            Some(THREAD_FINGERPRINT_MISMATCH)
        }
        _ => None,
    }
}
