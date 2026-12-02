//! Local gateway key authentication for one running runtime.

use super::*;

impl GatewayRuntime {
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
        let client = match wire {
            WireApi::Responses => ClientWireApi::Responses,
            WireApi::Messages => ClientWireApi::Messages,
            WireApi::Gemini => ClientWireApi::Gemini,
            _ => return None,
        };
        Some(AuthenticatedKey {
            id: format!("{workspace}:{key}"),
            upstream_protocol: UpstreamProtocolPolicy::Auto,
            scope: Arc::new(RwLock::new(CandidateScope {
                source_ids: Some(BTreeSet::from([source.to_owned()])),
                account_ids: Some(BTreeSet::new()),
                model_rules: model_rules(&[model.to_owned()], &[]),
            })),
            scope_revision: Arc::new(AtomicU64::new(0)),
            model_rules: ModelRules::default(),
            model_prefix: None,
            client_wire_apis: Some(vec![client]),
        })
    }

    pub(crate) fn authenticate(
        &self,
        authorization: Option<&HeaderValue>,
    ) -> Option<AuthenticatedKey> {
        let secret = authorization
            .and_then(|authorization_header| authorization_header.to_str().ok())
            .and_then(parse_bearer)?;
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
        Some(AuthenticatedKey {
            id: local_key_id.to_string(),
            upstream_protocol: UpstreamProtocolPolicy::Auto,
            scope: Arc::new(RwLock::new(CandidateScope {
                // An explicit empty source set prevents a synthetic internal
                // key from selecting an API source while the account set below
                // pins selection to the requested OAuth candidate.
                source_ids: Some(BTreeSet::new()),
                account_ids: Some(BTreeSet::from([account_id.to_string()])),
                model_rules: ModelRules::default(),
            })),
            scope_revision: Arc::new(AtomicU64::new(0)),
            model_rules: ModelRules::default(),
            model_prefix: None,
            client_wire_apis: Some(vec![ClientWireApi::Responses]),
        })
    }

    pub(super) fn authenticated_key(&self, key: &RuntimeKey) -> AuthenticatedKey {
        AuthenticatedKey {
            id: key.id.clone(),
            upstream_protocol: *crate::poison::read(&key.upstream_protocol),
            scope: key.scope.clone(),
            scope_revision: key.scope_revision.clone(),
            model_rules: key.model_rules.clone(),
            model_prefix: key.model_prefix.clone(),
            client_wire_apis: key.client_wire_apis.clone(),
        }
    }

    pub(crate) fn allows_client_wire_api(
        &self,
        key: &AuthenticatedKey,
        wire_api: ClientWireApi,
    ) -> bool {
        key.client_wire_apis
            .as_ref()
            .is_none_or(|allowed| allowed.contains(&wire_api))
    }
}
