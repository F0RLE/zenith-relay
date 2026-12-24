//! Local gateway key authentication for one running runtime.

use super::*;
use std::borrow::Cow;
use std::sync::{RwLockReadGuard, RwLockWriteGuard};

/// One access policy for configuration checks, requests and pool previews.
/// Only the candidate scope changes during the lifetime of the key.
pub(super) struct KeyAccess {
    scope: RwLock<KeyScope>,
    pub(super) model_rules: ModelRules,
    model_prefix: Option<String>,
    client_protocols: Option<Box<[WireApi]>>,
}

impl KeyAccess {
    pub(super) fn shared(
        candidates: CandidateScope,
        model_rules: ModelRules,
        model_prefix: Option<String>,
        client_protocols: Option<Box<[WireApi]>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            scope: RwLock::new(KeyScope {
                candidates,
                revision: 0,
            }),
            model_rules,
            model_prefix,
            client_protocols,
        })
    }

    pub(super) fn client_protocols(&self) -> &[WireApi] {
        self.client_protocols
            .as_deref()
            .unwrap_or(&WireApi::ALL_NATIVE)
    }

    pub(super) fn scope_read(&self) -> RwLockReadGuard<'_, KeyScope> {
        crate::poison::read(&self.scope)
    }

    pub(super) fn scope_write(&self) -> RwLockWriteGuard<'_, KeyScope> {
        crate::poison::write(&self.scope)
    }

    pub(super) fn scope_snapshot(&self) -> CandidateScope {
        self.scope_read().candidates().clone()
    }
}

/// Selection and final dispatch read permissions and their revision under one lock.
pub(super) struct KeyScope {
    candidates: CandidateScope,
    revision: u64,
}

impl KeyScope {
    pub(super) fn candidates(&self) -> &CandidateScope {
        &self.candidates
    }

    pub(super) fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) fn update(&mut self, candidates: Cow<'_, CandidateScope>) -> bool {
        if &self.candidates == candidates.as_ref() {
            return false;
        }
        self.candidates = candidates.into_owned();
        self.revision = self.revision.wrapping_add(1);
        true
    }
}

impl AuthenticatedKey {
    fn scoped(id: String, scope: CandidateScope, protocol: WireApi) -> Self {
        Self {
            id,
            upstream_protocol: UpstreamProtocolPolicy::Auto,
            access: KeyAccess::shared(
                scope,
                ModelRules::default(),
                None,
                Some(Box::new([protocol])),
            ),
        }
    }

    pub(crate) fn model_prefix(&self) -> Option<&str> {
        self.access.model_prefix.as_deref()
    }

    pub(crate) fn allows_client_protocol(&self, protocol: WireApi) -> bool {
        self.access.client_protocols().contains(&protocol)
    }

    pub(super) fn allows_model(&self, model: &str) -> bool {
        self.access.model_rules.allows(model)
    }

    pub(crate) fn scope_snapshot(&self) -> CandidateScope {
        self.access.scope_snapshot()
    }

    pub(super) fn scope_read(&self) -> RwLockReadGuard<'_, KeyScope> {
        self.access.scope_read()
    }
}

impl GatewayRuntime {
    pub(super) fn enabled_key(&self, key_id: &str) -> Option<&RuntimeKey> {
        self.keys.iter().find(|key| key.enabled && key.id == key_id)
    }

    pub fn update_key_scope(&self, key_id: &str, scope: CandidateScope) -> bool {
        let Some(key) = self.enabled_key(key_id) else {
            return false;
        };
        let changed = key.access.scope_write().update(Cow::Owned(scope));
        if changed {
            self.candidate_availability.notify_waiters();
        }
        true
    }

    /// In-process capability, never created from a request header or local secret.
    pub(crate) fn hosted_source_scope(
        &self,
        workspace: &str,
        key: &str,
        source: &str,
        model: &str,
        wire: WireApi,
    ) -> Option<AuthenticatedKey> {
        self.source_state.sources.get(source)?;
        Some(AuthenticatedKey::scoped(
            format!("{workspace}:{key}"),
            CandidateScope {
                source_ids: Some(BTreeSet::from([source.to_owned()])),
                account_ids: Some(BTreeSet::new()),
                model_rules: model_rules(&[model.to_owned()], &[]),
            },
            wire,
        ))
    }

    #[cfg(test)]
    pub(crate) fn authenticate(
        &self,
        authorization: Option<&HeaderValue>,
    ) -> Option<AuthenticatedKey> {
        let secret = authorization
            .and_then(|authorization_header| authorization_header.to_str().ok())
            .and_then(|value| crate::transport::parse_bearer(value, true))?;
        self.authenticate_secret(secret)
    }

    pub(crate) fn authenticate_secret(&self, secret: &str) -> Option<AuthenticatedKey> {
        if secret.is_empty() || secret.len() > 4_096 {
            return None;
        }
        let candidate = hmac::sign(&self.key_mac, secret.as_bytes());
        self.keys
            .iter()
            .find(|key| {
                key.enabled && bool::from(candidate.as_ref().ct_eq(key.secret_tag.as_ref()))
            })
            .map(|key| self.authenticated_key(key))
    }

    /// Creates an ephemeral key scope for scheduler-owned work on exactly one
    /// OAuth account.  Background probes must use the same scheduler,
    /// cooldowns, token authority, and usage callback as normal gateway
    /// requests, but they must never inherit the user's broad pool scope or
    /// fall back to a different account.
    pub(crate) fn internal_account_key(
        &self,
        local_key_id: &str,
        account_id: &str,
    ) -> Option<AuthenticatedKey> {
        let local_key_id = local_key_id.trim();
        let account_id = account_id.trim();
        if local_key_id.is_empty() || account_id.is_empty() {
            return None;
        }
        self.account_state.executors.get(account_id)?;
        Some(AuthenticatedKey::scoped(
            local_key_id.to_string(),
            CandidateScope {
                // An explicit empty source set prevents a synthetic internal
                // key from selecting an API source while the account set below
                // pins selection to the requested OAuth candidate.
                source_ids: Some(BTreeSet::new()),
                account_ids: Some(BTreeSet::from([account_id.to_string()])),
                model_rules: ModelRules::default(),
            },
            WireApi::Responses,
        ))
    }

    pub(super) fn authenticated_key(&self, key: &RuntimeKey) -> AuthenticatedKey {
        AuthenticatedKey {
            id: key.id.clone(),
            upstream_protocol: *crate::poison::read(&key.upstream_protocol),
            access: key.access.clone(),
        }
    }
}
