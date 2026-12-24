//! Identity for private conversation state, not a routing or prompt-cache hint.
use crate::providers::partner::AuthorizationRevision;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy)]
enum Owner<'a> {
    Desktop,
    Hosted(&'a str),
}

#[derive(Clone, Copy)]
pub(crate) struct LogicalConversation<'a> {
    owner: Owner<'a>,
    client_key: &'a str,
    conversation: &'a str,
}

pub(crate) struct ConversationScope<'a> {
    logical: LogicalConversation<'a>,
    source: &'a str,
    authorization_revision: AuthorizationRevision,
    model: &'a str,
    endpoint: &'a str,
}

fn present(value: &str) -> bool {
    !value.trim().is_empty()
}

impl<'a> LogicalConversation<'a> {
    pub(crate) fn desktop(client_key: &'a str, explicit: Option<&'a str>) -> Option<Self> {
        Self::new(Owner::Desktop, client_key, explicit)
    }

    pub(crate) fn hosted(
        workspace: &'a str,
        client_key: &'a str,
        explicit: Option<&'a str>,
    ) -> Option<Self> {
        present(workspace).then_some(())?;
        Self::new(Owner::Hosted(workspace), client_key, explicit)
    }

    fn new(owner: Owner<'a>, client_key: &'a str, explicit: Option<&'a str>) -> Option<Self> {
        let conversation = explicit?;
        (present(client_key) && present(conversation)).then_some(Self {
            owner,
            client_key,
            conversation,
        })
    }

    /// Diagnostics only. This tag deliberately survives source and grant
    /// changes and must never be a lookup key for reusable provider state.
    pub(crate) fn observation_tag(self) -> [u8; 32] {
        let (host, workspace) = match self.owner {
            Owner::Desktop => ("desktop", ""),
            Owner::Hosted(workspace) => ("hosted", workspace),
        };
        let mut digest = Sha256::new();
        for part in [
            "relay-logical-observation-v1",
            host,
            workspace,
            self.client_key,
            self.conversation,
        ] {
            digest.update((part.len() as u64).to_be_bytes());
            digest.update(part.as_bytes());
        }
        digest.finalize().into()
    }

    pub(crate) fn bind(
        self,
        source: &'a str,
        revision: Option<AuthorizationRevision>,
        model: &'a str,
        endpoint: &'a str,
    ) -> Option<ConversationScope<'a>> {
        let authorization_revision = revision?;
        (present(source) && present(model) && present(endpoint)).then_some(ConversationScope {
            logical: self,
            source,
            authorization_revision,
            model,
            endpoint,
        })
    }
}

impl ConversationScope<'_> {
    pub(crate) fn digest_for(&self, endpoint: &str) -> Option<String> {
        // Check the final request, not just the URL chosen during routing.
        if endpoint != self.endpoint {
            return None;
        }
        let (host, workspace) = match self.logical.owner {
            Owner::Desktop => ("desktop", ""),
            Owner::Hosted(workspace) => ("hosted", workspace),
        };
        let mut digest = Sha256::new();
        for part in [
            b"relay-conversation-v1".as_slice(),
            host.as_bytes(),
            workspace.as_bytes(),
            self.logical.client_key.as_bytes(),
            self.logical.conversation.as_bytes(),
            self.source.as_bytes(),
            &self.authorization_revision.0,
            self.model.as_bytes(),
            endpoint.as_bytes(),
        ] {
            digest.update((part.len() as u64).to_be_bytes());
            digest.update(part);
        }
        Some(hex::encode(digest.finalize()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversation_scopes_require_every_owner_and_execution_dimension() {
        let desktop = LogicalConversation::desktop;
        let hosted = LogicalConversation::hosted;
        let own = desktop("key", Some("thread")).unwrap();
        let rev = Some(AuthorizationRevision([1; 16]));
        let digest = |logical: LogicalConversation<'_>, source, revision, model, endpoint| {
            logical
                .bind(source, revision, model, endpoint)
                .and_then(|scope| scope.digest_for(endpoint))
        };
        let scope = |logical| digest(logical, "source", rev, "model", "url");
        let first = scope(own).unwrap();
        let remote = hosted("workspace", "key", Some("thread")).unwrap();
        let second = scope(remote).unwrap();
        assert_ne!(first, second);
        assert_ne!(own.observation_tag(), remote.observation_tag());
        assert_ne!(first, hex::encode(own.observation_tag()));
        assert_eq!(
            own.observation_tag(),
            desktop("key", Some("thread")).unwrap().observation_tag()
        );
        for other in [
            hosted("different", "key", Some("thread")),
            hosted("workspace", "other", Some("thread")),
            hosted("workspace", "key", Some("sibling")),
        ] {
            assert_ne!(remote.observation_tag(), other.unwrap().observation_tag());
            assert_ne!(second, scope(other.unwrap()).unwrap());
        }
        for other in [
            scope(desktop("other", Some("thread")).unwrap()),
            scope(desktop("key", Some("other")).unwrap()),
            digest(own, "source2", rev, "model", "url"),
            digest(
                own,
                "source",
                Some(AuthorizationRevision([2; 16])),
                "model",
                "url",
            ),
            digest(own, "source", rev, "model2", "url"),
            digest(own, "source", rev, "model", "url2"),
        ] {
            assert_ne!(first, other.unwrap());
        }
        assert!(desktop("key", None).is_none());
        assert!(hosted("w", "key", None).is_none());
        assert!(own.bind("source", None, "model", "url").is_none());
        assert!(
            own.bind("s", rev, "m", "url")
                .unwrap()
                .digest_for("other")
                .is_none()
        );
        assert!(AuthorizationRevision::hosted(0).is_none());
        for blank in ["", " \t"] {
            assert!(desktop(blank, Some("thread")).is_none());
            assert!(desktop("key", Some(blank)).is_none());
            assert!(hosted(blank, "key", Some("thread")).is_none());
            assert!(own.bind(blank, rev, "model", "url").is_none());
            assert!(own.bind("source", rev, blank, "url").is_none());
            assert!(own.bind("source", rev, "model", blank).is_none());
        }
    }
}
