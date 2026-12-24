//! A replay match narrows the live quote; it never adds a route to it.
use super::{HostedAttempt, HostedTextRequest, SourceAdapter, WireApi};
use crate::conversation::LogicalConversation;
use crate::gateway::now_ms;
use crate::providers::partner::AuthorizationRevision;
use crate::{AdapterContinuationState, AdapterContinuationStore};
use serde_json::Value;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct HostedConversionHistory(Arc<Mutex<AdapterContinuationStore>>);

impl Default for HostedConversionHistory {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(AdapterContinuationStore::with_limits(
            64,
            300_000,
            2 << 20,
            16 << 20,
        ))))
    }
}

struct Owner {
    workspace: String,
    key: String,
    authority: u64,
    model: String,
    client: WireApi,
    dialog: Option<[u8; 32]>,
}

impl Owner {
    fn namespace(&self) -> String {
        // Lookup precedes supplier selection. Identical portable histories on
        // distinct endpoints are ambiguous, not permission to choose either.
        serde_json::to_string(&(
            self.client,
            &self.workspace,
            &self.key,
            self.authority,
            &self.model,
            self.dialog,
        ))
        .expect("strings and revision serialize")
    }

    fn candidate(
        &self,
        history: &str,
        source: &str,
        revision: u64,
        endpoint: &str,
    ) -> Option<String> {
        // History is lookup evidence within a dialog, never a dialog ID.
        let dialog = hex::encode(self.dialog?);
        if history.is_empty() {
            return None;
        }
        LogicalConversation::hosted(&self.workspace, &self.key, Some(&dialog))?
            .bind(
                source,
                AuthorizationRevision::hosted(revision),
                &self.model,
                endpoint,
            )?
            .digest_for(endpoint)
    }
}

pub struct HostedConversionTarget {
    owner: Owner,
    history: String,
    candidate: Option<String>,
}

impl HostedConversionTarget {
    pub fn found(&self) -> bool {
        self.candidate.is_some()
    }

    pub fn matches(&self, source: &str, revision: u64, endpoint: &str) -> bool {
        self.candidate.as_ref().is_some_and(|candidate| {
            self.owner
                .candidate(&self.history, source, revision, endpoint)
                .as_ref()
                == Some(candidate)
        })
    }
}

impl HostedConversionHistory {
    pub fn target(
        &self,
        text: &HostedTextRequest,
        workspace: &str,
        key: &str,
        authority: u64,
    ) -> Option<HostedConversionTarget> {
        if !text.tool_history || !text.supports_http_conversion() {
            return None;
        }
        let owner = Owner {
            workspace: workspace.into(),
            key: key.into(),
            authority,
            model: text.model.clone(),
            client: text.wire,
            dialog: text.dialog,
        };
        let history = super::portable_request(text)
            .and_then(|request| history_key(&request, &owner))
            .unwrap_or_default();
        let candidate = self.0.lock().ok().and_then(|mut store| {
            store
                .candidate_for(&owner.namespace(), &history, now_ms())
                .ok()
                .map(str::to_owned)
        });
        Some(HostedConversionTarget {
            owner,
            history,
            candidate,
        })
    }
}

fn history_key(request: &Value, owner: &Owner) -> Option<String> {
    SourceAdapter::portable_history_key(owner.client, request, &owner.model).ok()?
}

pub(in crate::gateway::hosted) struct Binding {
    store: HostedConversionHistory,
    owner: Owner,
    attempt: String,
    source: String,
    revision: u64,
    endpoint: String,
}

impl Binding {
    pub(super) fn new(
        store: Option<&HostedConversionHistory>,
        attempt: &HostedAttempt,
        endpoint: &str,
    ) -> Option<Self> {
        attempt.body_binding.dialog?;
        Some(Self {
            store: store?.clone(),
            attempt: attempt.attempt_id.clone(),
            owner: Owner {
                workspace: attempt.workspace_id.clone(),
                key: attempt.key_id.clone(),
                authority: attempt.authority_revision,
                model: attempt.model_id.clone(),
                client: attempt.wire_api,
                dialog: attempt.body_binding.dialog,
            },
            source: attempt.source_id.clone(),
            revision: attempt.provider_revision?,
            endpoint: endpoint.into(),
        })
    }

    fn candidate(&self, history: &str) -> Option<String> {
        self.owner
            .candidate(history, &self.source, self.revision, &self.endpoint)
    }

    pub(super) fn previous(&self, request: &Value) -> Option<AdapterContinuationState> {
        let key = history_key(request, &self.owner)?;
        self.store
            .0
            .lock()
            .ok()?
            .get(
                &self.owner.namespace(),
                &key,
                &self.candidate(&key)?,
                now_ms(),
            )
            .ok()
    }
}

/// The worker releases this state only after terminal accounting succeeds.
pub struct HostedConversionCommit {
    binding: Binding,
    response_id: String,
    state: AdapterContinuationState,
}

impl HostedConversionCommit {
    pub(in crate::gateway::hosted) fn new(
        binding: Option<Binding>,
        response_id: String,
        state: AdapterContinuationState,
    ) -> Option<Box<Self>> {
        let binding = binding?;
        let (response_id, state) = if binding.owner.client == WireApi::GeminiInteractions {
            // Never index store:false by the interaction ID. Distinct attempts
            // with the same transcript must still be checked for ambiguity.
            (binding.attempt.clone(), state.interaction_tool_replay()?)
        } else {
            state.is_reusable().then_some(())?;
            (response_id, state)
        };
        Some(Box::new(Self {
            binding,
            response_id,
            state,
        }))
    }

    pub fn commit(self) {
        let b = self.binding;
        if let Some(candidate) = self.state.history_key().and_then(|k| b.candidate(k))
            && let Ok(mut store) = b.store.0.lock()
        {
            store.insert(
                &b.owner.namespace(),
                &self.response_id,
                &candidate,
                self.state,
                now_ms(),
            );
        }
    }
}
