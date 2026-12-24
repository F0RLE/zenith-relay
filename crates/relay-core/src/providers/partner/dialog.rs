//! Correlation only. Neither an affinity prefix nor a previous output ID
//! grants access to another turn. Never derive a dialog from prompt text.
use crate::protocol::client_metadata::normalize_correlation_id;
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Default)]
pub(crate) struct Dialog<'a> {
    pub workspace: &'a str,
    pub owner: &'a str,
    pub context: Option<&'a str>,
}

impl Dialog<'_> {
    pub(super) fn seed(self, source: &str, body: &Value) -> String {
        let hint = self
            .context
            .and_then(normalize_correlation_id)
            .map(|value| ("context", value))
            .or_else(|| {
                [
                    "/metadata/conversation_id",
                    "/metadata/session_id",
                    "/conversation_id",
                    "/prompt_cache_key",
                ]
                .into_iter()
                .find_map(|field| {
                    let value = normalize_correlation_id(body.pointer(field)?.as_str()?)?;
                    Some((field, value))
                })
            });
        let Some((kind, value)) = hint.filter(|_| !self.owner.is_empty()) else {
            return hex::encode(rand::random::<[u8; 16]>());
        };
        let mut digest = Sha256::new();
        for part in [
            "partner-dialog-v1",
            self.workspace,
            self.owner,
            source,
            kind,
            value,
        ] {
            digest.update((part.len() as u64).to_be_bytes());
            digest.update(part);
        }
        hex::encode(digest.finalize())
    }
}

#[test]
fn dialog_is_scoped_and_unkeyed_requests_never_share_their_opening_text() {
    use serde_json::json;
    let body = json!({"input":"hello"});
    let owner = Dialog {
        workspace: "w",
        owner: "k",
        context: None,
    };
    assert_ne!(owner.seed("a", &body), owner.seed("a", &body));
    let chat = Dialog {
        context: Some("one"),
        ..owner
    };
    let seed = chat.seed("a", &body);
    assert_eq!(seed, chat.seed("a", &json!({"input":"next"})));
    assert_ne!(seed, chat.seed("b", &body));
    for other in [
        Dialog {
            workspace: "v",
            ..chat
        },
        Dialog { owner: "j", ..chat },
        Dialog {
            context: Some("two"),
            ..chat
        },
    ] {
        assert_ne!(seed, other.seed("a", &body));
    }
    let metadata = json!({"metadata":{"conversation_id":"one"},"prompt_cache_key":"shared"});
    assert_eq!(seed, chat.seed("a", &metadata));
    assert_ne!(seed, owner.seed("a", &metadata));
    let unbound = json!({"previous_response_id":"not-a-dialog"});
    assert_ne!(owner.seed("a", &unbound), owner.seed("a", &unbound));
}
