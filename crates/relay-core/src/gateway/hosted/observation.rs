//! Fixed-size, non-authoritative observations for the host's diagnostic sink.
use crate::conversation::LogicalConversation;
use crate::usage::{RequestPayloadDiagnostics, RequestPayloadMode, TransportMode};
use reqwest::header::{CONTENT_ENCODING, HeaderMap};
use ring::hmac;

pub struct HostedDialogObservation(hmac::Tag);

impl HostedDialogObservation {
    pub fn from_headers(headers: &HeaderMap, key: &hmac::Key) -> Option<Self> {
        let identity =
            crate::gateway::request::client_request_identity(headers, &serde_json::Value::Null);
        let id = identity.context_id.filter(|_| identity.explicit_dialog)?;
        let mut mac = hmac::Context::with_key(key);
        mac.update(b"relay-dialog-observation-v1\0");
        mac.update(id.as_bytes());
        Some(Self(mac.sign()))
    }

    pub fn tag(&self, workspace: &str, key: &str) -> Option<[u8; 32]> {
        let id = hex::encode(self.0.as_ref());
        Some(LogicalConversation::hosted(workspace, key, Some(&id))?.observation_tag())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostedSendObservation {
    pub uncompressed_bytes: usize,
    pub body_bytes: usize,
    pub encoding: &'static str,
    pub delivery: &'static str,
}

impl HostedSendObservation {
    pub(crate) fn http(
        request: &reqwest::Request,
        plain: Option<&reqwest::Request>,
        replayed: bool,
    ) -> Option<Self> {
        let body = request.body()?.as_bytes()?;
        let (raw, encoding) = match request.headers().get(CONTENT_ENCODING) {
            None => (body, "identity"),
            Some(value) if value == "gzip" => (plain?.body()?.as_bytes()?, "gzip"),
            _ => return None,
        };
        let mode = RequestPayloadDiagnostics::identity(raw, TransportMode::Native).mode;
        Some(Self {
            uncompressed_bytes: raw.len(),
            body_bytes: body.len(),
            encoding,
            delivery: if mode == RequestPayloadMode::Continuation {
                "delta"
            } else if replayed {
                "replay"
            } else {
                "full"
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialog_measurements_survive_rotation_without_accepting_affinity_hints() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &[5; 32]);
        let mut h = HeaderMap::new();
        h.insert("x-codex-window-id", "window".parse().unwrap());
        assert!(HostedDialogObservation::from_headers(&h, &key).is_none());
        h.insert("x-session-id", "explicit".parse().unwrap());
        let tag = |headers: &HeaderMap, workspace, kid| {
            HostedDialogObservation::from_headers(headers, &key)
                .unwrap()
                .tag(workspace, kid)
                .unwrap()
        };
        let a = tag(&h, "ws", "key");
        assert_eq!(a, tag(&h, "ws", "key"));
        assert_ne!(a, tag(&h, "ws", "other"));
        assert_ne!(a, tag(&h, "other", "key"));
        h.insert("thread-id", "child".parse().unwrap());
        assert_ne!(a, tag(&h, "ws", "key"));
    }
}
