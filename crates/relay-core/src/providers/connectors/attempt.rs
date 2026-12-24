//! Host-independent authorization policy. Views are derived from the host's
//! locked record, never accepted as authority from a renderer or a file.
use super::{AccountSignInFlow, CONNECTORS, ConnectorRegistry, Target};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthPurpose {
    Connect,
    Reauthenticate,
    Attach,
    ReadQuota,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthTarget {
    Account,
    Source,
    Personal,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
pub struct AuthCapabilities {
    connect: bool,
    reauthenticate: bool,
    attach: bool,
    read_quota: bool,
    private_window: bool,
    service_account: bool,
}

impl AuthCapabilities {
    /// Static source credentials are a separate input, never an OAuth grant.
    pub const LOGIN: Self = Self {
        connect: true,
        reauthenticate: true,
        attach: false,
        read_quota: false,
        private_window: false,
        service_account: false,
    };

    pub(super) const SERVICE_ACCOUNT: Self = Self {
        service_account: true,
        ..Self::LOGIN
    };

    pub(in crate::providers) fn account(read_quota: bool) -> Self {
        Self {
            attach: true,
            read_quota,
            private_window: true,
            ..Self::LOGIN
        }
    }

    pub fn registered(connector: &str, target: AuthTarget) -> Self {
        Self::lookup(&CONNECTORS, connector, target)
    }

    fn lookup(registry: &ConnectorRegistry, connector: &str, target: AuthTarget) -> Self {
        registry
            .get(connector)
            .and_then(|entry| {
                matches!(
                    (entry.target, target),
                    (Target::Account(_), AuthTarget::Account)
                        | (Target::Source(_), AuthTarget::Source)
                        | (Target::Personal, AuthTarget::Personal)
                )
                .then_some(entry.capabilities)
            })
            .unwrap_or_default()
    }

    pub fn allows(self, purpose: AuthPurpose) -> bool {
        match purpose {
            AuthPurpose::Connect => self.connect,
            AuthPurpose::Reauthenticate => self.reauthenticate,
            AuthPurpose::Attach => self.attach,
            AuthPurpose::ReadQuota => self.read_quota,
        }
    }

    /// Shared by account snapshots and the process-local source/personal
    /// challenge book. The adapter still has to check its own saved binding.
    pub(in crate::providers) fn decide(
        self,
        id: &str,
        purpose: AuthPurpose,
        state: AuthState,
        expires_at_ms: u64,
        now_ms: u64,
    ) -> AuthDecision {
        if id.trim().is_empty() || !self.allows(purpose) {
            return AuthDecision::Unsupported;
        }
        match state.at(expires_at_ms, now_ms) {
            AuthState::Expired => AuthDecision::Expired,
            state if state.active() => AuthDecision::Allowed,
            _ => AuthDecision::Closed,
        }
    }

    pub(in crate::providers) fn registered_adapter(
        connector: &str,
        target: AuthTarget,
        adapter: std::any::TypeId,
    ) -> Self {
        if CONNECTORS
            .get(connector)
            .is_some_and(|entry| entry.adapter == adapter)
        {
            Self::registered(connector, target)
        } else {
            Self::default()
        }
    }

    /// Interactive methods are opt-in per adapter. A device code, manual
    /// redirect or link-copy flow is not a private application surface.
    pub fn supports_private_flow(
        connector: &str,
        target: AuthTarget,
        flow: AccountSignInFlow,
    ) -> bool {
        Self::registered(connector, target).allows(AuthPurpose::Connect)
            && CONNECTORS.get(connector).is_some_and(|entry| {
                entry.descriptor.supports(flow)
                    && match flow {
                        AccountSignInFlow::AuthorizationCodePkce
                        | AccountSignInFlow::DynamicClientPkce => entry.capabilities.private_window,
                        AccountSignInFlow::ServiceAccount => {
                            target == AuthTarget::Source && entry.capabilities.service_account
                        }
                        AccountSignInFlow::DeviceAuthorization
                        | AccountSignInFlow::HeadlessPkce => false,
                    }
            })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthState {
    Pending,
    CallbackReceived,
    CallbackRejected,
    Canceled,
    Completed,
    Expired,
    Failed,
}

impl AuthState {
    pub fn active(self) -> bool {
        matches!(self, Self::Pending | Self::CallbackReceived)
    }

    pub fn at(self, expires_at_ms: u64, now_ms: u64) -> Self {
        if self.active() && now_ms >= expires_at_ms {
            Self::Expired
        } else {
            self
        }
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthDecision {
    Allowed,
    Unsupported,
    Changed,
    Expired,
    Closed,
}

pub struct AuthAttempt<'a, I, V> {
    pub id: &'a str,
    pub connector: &'a str,
    pub category: AuthTarget,
    pub purpose: AuthPurpose,
    pub source: Option<(I, V)>,
    pub target: Option<(I, V)>,
    pub expires_at_ms: u64,
    pub state: AuthState,
}

impl<I: Eq, V> AuthAttempt<'_, I, V> {
    /// Check before issuing or committing an attempt, in addition to the host's
    /// session, connector enablement and provider-specific exchange checks.
    pub fn check(&self, now_ms: u64, current: impl Fn(&I, &V) -> bool) -> AuthDecision {
        self.check_in(&CONNECTORS, now_ms, current)
    }

    pub(super) fn check_in(
        &self,
        registry: &ConnectorRegistry,
        now_ms: u64,
        current: impl Fn(&I, &V) -> bool,
    ) -> AuthDecision {
        let caps = AuthCapabilities::lookup(registry, self.connector, self.category);
        let decision = caps.decide(
            self.id,
            self.purpose,
            self.state,
            self.expires_at_ms,
            now_ms,
        );
        if decision != AuthDecision::Allowed {
            return decision;
        }
        let shape = match self.purpose {
            AuthPurpose::Connect => self.source.is_none() && self.target.is_none(),
            AuthPurpose::Reauthenticate => self.source.is_none() && self.target.is_some(),
            AuthPurpose::Attach => self.source.is_some() && self.target.is_none(),
            AuthPurpose::ReadQuota => self.source.is_some(),
        };
        if !shape
            || self
                .source
                .as_ref()
                .zip(self.target.as_ref())
                .is_some_and(|(a, b)| a.0 == b.0)
            || self
                .source
                .iter()
                .chain(&self.target)
                .any(|(id, rev)| !current(id, rev))
        {
            return AuthDecision::Changed;
        }
        AuthDecision::Allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn category_purpose_revision_and_terminal_status_are_independent_fences() {
        let mut attempt = AuthAttempt {
            id: "fixture",
            connector: "openai.excel_bps",
            category: AuthTarget::Account,
            purpose: AuthPurpose::ReadQuota,
            source: Some(("siwc", 1)),
            target: Some(("excel", 2)),
            expires_at_ms: 60,
            state: AuthState::Pending,
        };
        assert_eq!(attempt.check(59, |_, _| true), AuthDecision::Allowed);
        assert_eq!(attempt.check(60, |_, _| true), AuthDecision::Expired);
        for stale in [1, 2] {
            assert_eq!(
                attempt.check(1, |_, rev| *rev != stale),
                AuthDecision::Changed
            );
        }
        attempt.state = AuthState::Canceled;
        assert_eq!(attempt.check(70, |_, _| true), AuthDecision::Closed);
        for category in [AuthTarget::Source, AuthTarget::Personal] {
            attempt.category = category;
            assert_eq!(attempt.check(1, |_, _| true), AuthDecision::Unsupported);
        }
        assert!(
            !AuthCapabilities::registered("unknown", AuthTarget::Account)
                .allows(AuthPurpose::Connect)
        );
        assert!(!AuthCapabilities::supports_private_flow(
            "openai.codex",
            AuthTarget::Account,
            AccountSignInFlow::DeviceAuthorization
        ));
    }
}
