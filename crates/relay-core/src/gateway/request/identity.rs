//! Client hints are soft routing/observation identities, never continuation
//! authorization. Root affinity and a child thread's context stay separate.

use super::headers::CLAUDE_CODE_SESSION_HEADER;
use crate::GatewayRuntime;
use crate::protocol::client_metadata::{
    TURN_METADATA_FIELDS, TURN_METADATA_HEADER, correlation_header, normalize_correlation_id,
    parse_metadata_object,
};
use crate::transport::single_header;
use axum::http::HeaderMap;
use serde_json::Value;
use sha2::{Digest, Sha256};
mod history;
use history::history_affinity_fingerprint;

const SESSION_HEADERS: &[&str] = &[
    "x-codex-session-id",
    "x-session-id",
    "session_id",
    "session-id",
];
const FALLBACK_HEADERS: &[&str] = &[
    "thread-id",
    "x-codex-parent-thread-id",
    "x-codex-window-id",
    "x-codex-installation-id",
];

#[derive(Clone, Default)]
pub(in crate::gateway) struct ClientRequestIdentity {
    pub(in crate::gateway) explicit_dialog: bool,
    pub(in crate::gateway) context_id: Option<String>,
    pub(in crate::gateway) affinity_id: Option<String>,
}

impl ClientRequestIdentity {
    pub(in crate::gateway) fn with_history_fallback(
        mut self,
        local_key_id: &str,
        request: &Value,
    ) -> Self {
        if self.affinity_id.is_none()
            && !explicit_cache_key(request).is_some_and(|key| !key.trim().is_empty())
        {
            self.affinity_id = history_affinity_fingerprint(local_key_id, request);
        }
        self
    }

    pub(in crate::gateway) fn prompt_affinity_key(
        &self,
        runtime: &GatewayRuntime,
        local_key_id: &str,
        resolved_model: &str,
        request: &Value,
    ) -> Option<String> {
        runtime.prompt_affinity_key(
            local_key_id,
            resolved_model,
            explicit_cache_key(request),
            self.affinity_id.as_deref(),
        )
    }
}

fn explicit_cache_key(request: &Value) -> Option<&str> {
    request.get("prompt_cache_key").and_then(Value::as_str)
}

pub(in crate::gateway) fn client_context_fingerprint(headers: &HeaderMap) -> Option<String> {
    client_request_identity(headers, &Value::Null).context_id
}

pub(in crate::gateway) fn client_request_identity(
    headers: &HeaderMap,
    request: &Value,
) -> ClientRequestIdentity {
    let header_metadata = single_header(headers, TURN_METADATA_HEADER)
        .and_then(|header| header.to_str().ok())
        .and_then(parse_metadata_object);
    let client_metadata = request.get("client_metadata").and_then(Value::as_object);
    let body_metadata = [request.as_object(), client_metadata]
        .into_iter()
        .flatten()
        .flat_map(|object| {
            TURN_METADATA_FIELDS
                .iter()
                .filter_map(move |field| object.get(*field))
        })
        .filter_map(Value::as_str)
        .find_map(parse_metadata_object);
    let logical_field = |field| {
        [
            header_metadata.as_ref(),
            client_metadata,
            body_metadata.as_ref(),
        ]
        .into_iter()
        .flatten()
        .find_map(|metadata| identity_field(metadata.get(field)))
    };
    let codex_root = logical_field("session_id")
        .map(|value| ("x-codex-session-id", value))
        .or_else(|| header_identity(headers, SESSION_HEADERS));
    let claude_header = codex_root
        .is_none()
        .then(|| correlation_header(headers, CLAUDE_CODE_SESSION_HEADER))
        .flatten();
    let root = codex_root
        .or(claude_header.map(|value| (CLAUDE_CODE_SESSION_HEADER, value)))
        .or_else(|| {
            identity_field(request.get("session_id")).map(|value| ("x-codex-session-id", value))
        });
    let thread = logical_field("thread_id")
        .or_else(|| correlation_header(headers, "thread-id"))
        .or_else(|| identity_field(request.get("thread_id")));
    let fallback = root.or_else(|| header_identity(headers, FALLBACK_HEADERS));
    let affinity_id = fallback
        .map(|(kind, value)| fingerprint(kind, value))
        .or_else(|| thread.map(|value| fingerprint("thread-id", value)));
    let context_id = match (root, thread) {
        // Preserve the old session fingerprint for single-thread clients.
        (Some((_, session)), Some(thread)) if session != thread => Some(fingerprint(
            "thread",
            &format!("{}:{session}{thread}", session.len()),
        )),
        (None, Some(thread)) => Some(fingerprint("thread-id", thread)),
        _ => affinity_id.clone(),
    };
    // A metadata-only session must match the same turn with the header.
    // A child shares its parent's route, never its history or authorization.
    if codex_root.is_none()
        && (claude_header.is_some() || affinity_id.is_none())
        && let Some((child, parent)) = claude_session(claude_header, request)
        && (affinity_id.is_none() || child != parent)
    {
        return ClientRequestIdentity {
            explicit_dialog: true,
            context_id: Some(fingerprint(CLAUDE_CODE_SESSION_HEADER, &child)),
            affinity_id: Some(fingerprint(CLAUDE_CODE_SESSION_HEADER, &parent)),
        };
    }
    ClientRequestIdentity {
        explicit_dialog: root.is_some() || thread.is_some(),
        context_id,
        affinity_id,
    }
}

fn claude_session(header: Option<&str>, request: &Value) -> Option<(String, String)> {
    let metadata = parse_metadata_object(request.get("metadata")?.get("user_id")?.as_str()?)?;
    let child = identity_field(metadata.get("session_id"))?;
    if header.is_some_and(|id| id != child) {
        return None;
    }
    let parent = identity_field(metadata.get("parent_session_id")).unwrap_or(child);
    Some((child.to_owned(), parent.to_owned()))
}

/// Scoped by the host with an HMAC before leaving the request parser.
pub(in crate::gateway) fn message_affinity_hint(
    headers: &HeaderMap,
    request: &Value,
) -> Option<String> {
    // A proxy's Codex installation/window IDs are not Claude sessions.
    let header = correlation_header(headers, CLAUDE_CODE_SESSION_HEADER);
    claude_session(header, request)
        .map(|(_, parent)| parent)
        .or_else(|| header.map(str::to_owned))
        .map(|id| fingerprint(CLAUDE_CODE_SESSION_HEADER, &id))
        .or_else(|| history::prefix_fingerprint(&[], "", request))
}

fn identity_field(value: Option<&Value>) -> Option<&str> {
    normalize_correlation_id(value?.as_str()?)
}

fn header_identity<'a>(
    headers: &'a HeaderMap,
    names: &[&'static str],
) -> Option<(&'static str, &'a str)> {
    names
        .iter()
        .find_map(|&name| correlation_header(headers, name).map(|value| (name, value)))
}

fn fingerprint(kind: &str, value: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(kind.as_bytes());
    digest.update([0]);
    digest.update(value.as_bytes());
    format!("client_{}", hex::encode(&digest.finalize()[..12]))
}

#[cfg(any(debug_assertions, test))]
pub(crate) fn siwc_probe_contexts(session: &str) -> Vec<String> {
    if !(16..=128).contains(&session.len())
        || !session
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Vec::new();
    }
    // Single-chat identities only: never match a parent's affinity, window or installation.
    SESSION_HEADERS
        .iter()
        .copied()
        .chain([CLAUDE_CODE_SESSION_HEADER, "thread-id"])
        .map(|kind| fingerprint(kind, session))
        .collect()
}

#[cfg(test)]
mod tests;
