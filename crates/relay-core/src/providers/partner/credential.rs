use super::*;
use crate::providers::connectors::{GrantCapacity, GrantClaim, eligible_pool_grant};
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

/// The payload is written only inside the host's existing protected slot.
/// There is deliberately no Serialize or Debug on the public wrapper.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Slot {
    provider: Provider,
    audience: Access,
    application: [u8; 32],
    source: String,
    // Desktop login generation. Legacy grants still work, without replay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    authorization_revision: Option<[u8; 16]>,
    capacity: [u8; 32],
    identified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<profile::Profile>,
    expires: u64,
    credential: String,
    // Only the opened slot can bind GetUserStatus to the /v3/self principal.
    // Keep the on-disk grant and the provider's opaque session unchanged.
    #[serde(skip)]
    devin_key: std::sync::OnceLock<Zeroizing<String>>,
    refresh: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<exchange::Parent>,
    // Only while recovering a rejected Muse child. Never part of GrantInfo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rejected_child: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    claude_code: bool,
    proof: Option<String>,
    #[serde(default)]
    refreshing: bool,
    // A reopened marker fences replay. Only the in-memory claimant may send.
    #[serde(skip)]
    claimant: bool,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.credential.zeroize();
        self.refresh.zeroize();
        self.proof.zeroize();
    }
}

pub struct StoredGrant(Slot);

/// A local grant replacement, not an access token or a refresh checkpoint.
/// Only the authenticated slot can supply it to the Desktop source executor.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct AuthorizationRevision(pub(crate) [u8; 16]);

impl AuthorizationRevision {
    pub(crate) fn hosted(revision: u64) -> Option<Self> {
        (revision != 0).then(|| Self(u128::from(revision).to_be_bytes()))
    }
}

/// Evidence for one child only. A late rejection cannot invalidate a newer
/// credential in the same source. Never serialize this into usage or logs.
#[derive(Clone, Copy)]
pub struct MuseRejection([u8; 32]);

impl MuseRejection {
    pub fn for_child(key: &str) -> Option<Self> {
        let (provider, child) = bearer(key)?;
        (provider == Provider::MuseCode).then(|| Self(Sha256::digest(child).into()))
    }

    pub fn matches(self, grant: &StoredGrant) -> bool {
        grant.can_renew()
            && Self::for_child(&grant.0.credential).is_some_and(|current| current.0 == self.0)
    }

    /// Retain the protected parent, not a rejected bearer. The host must
    /// compare-and-swap the exact source revision and renewal snapshot.
    pub fn defer(self, mut grant: StoredGrant) -> Option<StoredGrant> {
        if !self.matches(&grant) {
            return None;
        }
        grant.0.credential.zeroize();
        grant.0.rejected_child = Some(self.0);
        // A Desktop rejection is a single protected-slot CAS. Keep the
        // SQLite expiry fence unchanged; the empty slot is never executable.
        if grant.0.audience == Access::Hosted {
            grant.0.expires = PENDING_MUSE_KEY;
        }
        grant.0.profile = None;
        grant.pending_key().then_some(grant)
    }
}

/// Positive but always due, for legacy non-null source expiry columns only.
/// No execution key exists at this point. Never expose this as a real expiry.
pub const PENDING_MUSE_KEY: u64 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CapacityScope {
    Issuer,
    Principal,
}

impl Provider {
    pub(super) const fn supports_account_lookup(self) -> bool {
        matches!(self, Self::KimiCom | Self::KimiAi | Self::GrokBuild)
    }

    /// The pre-verification reservation shared by all credentials of this issuer.
    pub fn issuer_capacity(self) -> GrantCapacity {
        GrantCapacity::derive(self.connector_id(), &[])
    }
}

impl Application {
    pub(super) const fn capacity_scope(&self) -> CapacityScope {
        if matches!(self.provider, Provider::MuseCode)
            || (self.provider.supports_account_lookup() && !self.account_lookup())
        {
            CapacityScope::Issuer
        } else {
            CapacityScope::Principal
        }
    }
}

/// Only `NotSent` permits the credential owner to release its durable claim.
/// A failed identity check after a successful exchange is not a connection
/// failure: the issuer may already have invalidated the previous grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenewalError {
    NotSent,
    Rejected,
    Unconfirmed,
}

impl StoredGrant {
    pub(super) fn issue(
        app: &Application,
        source: &str,
        identity: Option<&[&str]>,
        tokens: exchange::Tokens,
        proof: Option<Zeroizing<String>>,
    ) -> Result<Self> {
        Self::issue_at(app, source, identity, tokens, proof, None)
    }

    pub(super) fn issue_at(
        app: &Application,
        source: &str,
        identity: Option<&[&str]>,
        tokens: exchange::Tokens,
        proof: Option<Zeroizing<String>>,
        copilot_tag: Option<&str>,
    ) -> Result<Self> {
        let provider = app.provider;
        if !matches!(app.access, Access::Desktop | Access::Hosted) {
            return Err(DISABLED);
        }
        let fields = match (app.capacity_scope(), identity) {
            (CapacityScope::Issuer, None) => &[][..],
            (CapacityScope::Principal, Some(ids)) if !ids.is_empty() => ids,
            _ => return Err(INVALID),
        };
        if fields.iter().any(|id| !valid(id, 255)) {
            return Err(INVALID);
        }
        let capacity = GrantCapacity::derive(provider.connector_id(), fields);
        let project = if provider == Provider::Antigravity {
            let id = fields.get(1).and_then(|id| rpc::project_id(id));
            format!("{}:", id.ok_or(INVALID)?)
        } else {
            String::new()
        };
        let device = tokens
            .device
            .map(|device| format!("@{}", device.id()))
            .or_else(|| copilot_tag.map(|tag| format!("@{tag}")))
            .unwrap_or_default();
        let deferred = provider == Provider::MuseCode
            && app.login_mode == LoginMode::MuseDeferred
            && tokens.access.is_empty()
            && tokens.expires == PENDING_MUSE_KEY;
        let grant = Self(Slot {
            provider,
            application: Sha256::digest(app.client_id.as_bytes()).into(),
            audience: app.access,
            source: source.to_owned(),
            authorization_revision: (app.access == Access::Desktop).then(rand::random),
            capacity: *capacity.as_bytes(),
            identified: identity.is_some(),
            profile: None,
            expires: tokens.expires,
            devin_key: Default::default(),
            credential: if deferred {
                String::new()
            } else {
                format!(
                    "{PREFIX}{}{device}:{project}{}",
                    provider.connector_id(),
                    tokens.access.as_str()
                )
            },
            refresh: tokens.refresh.as_deref().cloned(),
            parent: tokens.parent,
            rejected_child: None,
            claude_code: tokens.claude_code,
            proof: proof.as_deref().cloned(),
            refreshing: false,
            claimant: false,
        });
        if !grant.can_store_pending(source, app) {
            grant.token(source, app).ok_or(INVALID)?;
        }
        Ok(grant)
    }

    pub fn pending_key(&self) -> bool {
        self.provider() == Provider::MuseCode
            && (self.0.expires == PENDING_MUSE_KEY
                || (self.0.audience == Access::Desktop && self.0.rejected_child.is_some()))
            && self.0.credential.is_empty()
            && self
                .0
                .parent
                .as_ref()
                .is_some_and(|p| p.matches(self.provider()))
            && self.0.refresh.is_none()
            && self.0.proof.is_none()
            && !self.0.identified
    }

    /// Unlike an initial deferred login, this slot was already in use.
    pub fn needs_muse_recovery(&self) -> bool {
        self.0.rejected_child.is_some() && self.pending_key() && self.can_renew()
    }

    pub fn can_store_pending(&self, source: &str, app: &Application) -> bool {
        app.login_mode == LoginMode::MuseDeferred
            && self.pending_key()
            && self.can_renew()
            && self.bound_to(source)
            && self.issued_to(app)
    }

    /// Muse does not attest a stable user id. Only an explicit replacement
    /// of the named slot may change it; never discover an owner by issuer.
    pub fn replaces_muse(&self, old: &Self, app: &Application) -> bool {
        app.login_mode == LoginMode::MuseReplace
            && self.provider() == Provider::MuseCode
            && self.same_binding(old)
            && self.can_renew()
            && self.token(&old.0.source, app).is_some()
            && self.0.profile.as_ref().and_then(|p| p.subscription_active) == Some(true)
    }

    pub fn provider(&self) -> Provider {
        self.0.provider
    }

    pub fn authorization_revision(&self) -> Option<AuthorizationRevision> {
        self.0
            .authorization_revision
            .filter(|bytes| self.0.audience == Access::Desktop && *bytes != [0; 16])
            .map(AuthorizationRevision)
    }

    pub fn route(&self) -> Option<&'static KeyEndpoint> {
        match self.provider() {
            Provider::Copilot => self.provider().credential_route(&self.0.credential),
            provider => provider.route(),
        }
    }

    pub fn accepts_hosted_endpoint(&self, endpoint: &str) -> bool {
        let Some((provider, wire)) = Provider::hosted_route(endpoint) else {
            return false;
        };
        self.provider() == provider
            && (provider != Provider::Copilot
                || self
                    .route()
                    .and_then(|r| r.hosted_endpoint(wire))
                    .as_deref()
                    == Some(endpoint))
    }

    pub(super) fn attach_profile(&mut self, profile: Option<profile::Profile>) {
        self.0.profile = profile;
    }

    pub fn info(&self) -> GrantInfo {
        let mut info = GrantInfo::new(
            self.expires_at_ms(),
            self.can_renew(),
            self.0.identified,
            self.0.refreshing,
        );
        if self.pending_key() {
            info.pending_key();
        }
        if let Some(profile) = &self.0.profile {
            info.observed_at_ms = Some(profile.observed_at_ms);
            info.subscription_active = profile.subscription_active;
        }
        info
    }

    pub fn expires_at_ms(&self) -> u64 {
        self.0.expires
    }

    pub fn can_renew(&self) -> bool {
        self.has_renewal() && self.0.parent.as_ref().is_none_or(exchange::Parent::active)
    }

    /// Hosted may have a more recent, still valid child in its renewal slot
    /// even after the parent in the original credential has expired.
    pub fn has_renewal(&self) -> bool {
        !self.0.refreshing
            && self.provider().renewable()
            && (self.0.refresh.is_some() || self.0.parent.is_some())
    }

    pub fn capacity(&self) -> GrantCapacity {
        GrantCapacity::from_sealed(self.0.capacity)
    }

    /// A verified device slot also excludes the legacy issuer-wide grant
    /// (and any static plan with that capacity), not other verified owners.
    pub fn exclusive_issuer(&self) -> Option<GrantCapacity> {
        (self.0.identified && self.provider().supports_account_lookup())
            .then(|| self.provider().issuer_capacity())
    }

    pub fn claim(&self) -> GrantClaim {
        if self.0.identified {
            GrantClaim::principal(self.capacity(), self.exclusive_issuer())
        } else {
            GrantClaim::shared(self.capacity())
        }
    }

    pub fn conflicts_with(&self, other: &Self) -> bool {
        self.claim().conflicts_in_pool(&other.claim())
    }

    /// Only a newly issued local login can adopt an existing slot. The
    /// caller must hold the original source fence and verify the proxy.
    pub fn reuse_desktop_source(&mut self, saved: &Self) -> Result<()> {
        if self.0.audience != Access::Desktop
            || self.0.refreshing
            || !self.0.identified
            || !self.same_owner_binding(saved)
        {
            return Err(INVALID);
        }
        self.0.source.clone_from(&saved.0.source);
        Ok(())
    }

    pub fn same_principal(&self, other: &Self) -> bool {
        self.0.identified && other.0.identified && self.same_binding(other)
    }

    /// A separate owner-approved login may change the Copilot origin, never
    /// the GitHub principal, application, slot or host. Refresh cannot opt in.
    pub fn rebinds_copilot(&self, old: &Self, app: &Application, approved_root: &str) -> bool {
        self.provider() == Provider::Copilot
            && self.0.identified
            && self.same_owner(old)
            && self.bound_to(&old.0.source)
            && self.route().is_some_and(|r| r.base_url == approved_root)
            && old.route().is_some_and(|r| r.base_url != approved_root)
            && self.0.parent.is_some()
            && self.can_renew()
            && self.token(&old.0.source, app).is_some()
            && (app.access == Access::Hosted
                || self.authorization_revision().is_some()
                    && self.authorization_revision() != old.authorization_revision())
    }

    pub fn completes_renewal(&self, old: &Self) -> bool {
        old.0.refreshing
            && !self.0.refreshing
            && self.0.authorization_revision == old.0.authorization_revision
            && !self.repeats_rejected_child(old)
            && (self.0.expires > old.0.expires
                || (self.provider() == Provider::MuseCode
                    && self.0.expires > crate::unix_time_ms()
                    && self.0.credential != old.0.credential))
            && self.same_binding(old)
    }

    fn repeats_rejected_child(&self, old: &Self) -> bool {
        old.0.rejected_child.is_some_and(|rejected| {
            MuseRejection::for_child(&self.0.credential).is_some_and(|child| child.0 == rejected)
        })
    }

    fn same_binding(&self, other: &Self) -> bool {
        self.0.source == other.0.source && self.same_owner_binding(other)
    }

    fn same_owner_binding(&self, other: &Self) -> bool {
        self.same_owner(other)
            && self.route().map(|r| r.base_url) == other.route().map(|r| r.base_url)
    }

    fn same_owner(&self, other: &Self) -> bool {
        self.0.application == other.0.application
            && self.0.provider == other.0.provider
            && self.0.audience == other.0.audience
            && self.0.identified == other.0.identified
            && self.0.capacity == other.0.capacity
    }

    pub(super) fn bound_to(&self, source: &str) -> bool {
        valid(source, 256) && self.0.source == source && self.0.capacity != [0; 32]
    }

    pub(super) fn permits(&self, provider: Provider) -> bool {
        self.provider() == provider
            && !self.0.refreshing
            && matches!(self.0.audience, Access::Desktop | Access::Hosted)
            && self.0.expires > crate::unix_time_ms()
            && bearer(&self.0.credential).is_some_and(|(p, _)| p == provider)
    }

    pub fn issued_to(&self, app: &Application) -> bool {
        matches!(app.access, Access::Desktop | Access::Hosted)
            && self.provider() == app.provider
            && self.0.audience == app.access
            && (!self.0.identified || app.capacity_scope() == CapacityScope::Principal)
            && app.validate(app.access).is_ok()
            && self.0.application == <[u8; 32]>::from(Sha256::digest(app.client_id.as_bytes()))
    }

    pub fn token(&self, source: &str, app: &Application) -> Option<&str> {
        if !self.issued_to(app) || !eligible_pool_grant(self.provider(), source, self) {
            return None;
        }
        if self.provider() != Provider::Devin {
            return Some(&self.0.credential);
        }
        let (Provider::Devin, None, session) = parts(&self.0.credential)? else {
            return None;
        };
        let scoped = self.0.devin_key.get_or_init(|| {
            Zeroizing::new(format!(
                "{PREFIX}{}@{}:{session}",
                Provider::Devin.connector_id(),
                hex::encode(self.0.capacity)
            ))
        });
        Some(scoped.as_str())
    }

    pub fn encode(&self) -> Result<Zeroizing<String>> {
        serde_json::to_string(&self.0)
            .map(Zeroizing::new)
            .map_err(|_| INVALID)
    }

    pub fn read(provider: Provider, source: &str, expires: u64, raw: &str) -> Option<Self> {
        let grant = Self(serde_json::from_str(raw).ok()?);
        let issuer_wide = grant.capacity() == provider.issuer_capacity();
        if grant
            .0
            .parent
            .as_ref()
            .is_some_and(|p| !p.matches(provider))
            || (grant.0.credential.is_empty() && !grant.pending_key())
            || (grant.0.rejected_child.is_some() && !grant.pending_key())
            || (provider == Provider::MuseCode
                && expires == PENDING_MUSE_KEY
                && !grant.pending_key())
            || (provider.secondary() && (grant.0.refresh.is_some() || grant.0.proof.is_some()))
            || grant.route().is_none()
            || grant.0.identified == issuer_wide
            || (!provider.supports_account_lookup()
                && issuer_wide != (provider == Provider::MuseCode))
        {
            return None;
        }
        (grant.0.expires == expires && provider.owns_grant(source, &grant)).then_some(grant)
    }

    /// Persist the returned marker before exchanging a possibly rotating
    /// refresh token. An ambiguous exchange requires a fresh sign-in.
    pub fn begin_renewal(&mut self, app: &Application) -> Result<Zeroizing<String>> {
        if !self.issued_to(app) || !self.can_renew() {
            return Err(DISABLED);
        }
        self.0.refreshing = true;
        let marker = self.encode()?;
        self.0.claimant = true;
        Ok(marker)
    }

    /// Use the host's pinned or proxy-bound client with retries and redirects
    /// disabled. A connection error must describe the only token request.
    pub async fn renew(
        mut self,
        app: &Application,
        http: &reqwest::Client,
    ) -> std::result::Result<Self, RenewalError> {
        if !self.issued_to(app) || !self.0.refreshing || !self.0.claimant {
            return Err(RenewalError::Rejected);
        }
        if let Some(parent) = self.0.parent.take() {
            let mut fresh =
                exchange::issue_child(app, http, &self.0.source, parent, Some(self.capacity()))
                    .await?
                    .ok_or(RenewalError::Unconfirmed)?;
            fresh.0.authorization_revision = self.0.authorization_revision;
            if fresh.repeats_rejected_child(&self) {
                return Err(RenewalError::Rejected);
            }
            return fresh
                .completes_renewal(&self)
                .then_some(fresh)
                .ok_or(RenewalError::Unconfirmed);
        }
        let refresh = self.0.refresh.as_deref().ok_or(RenewalError::Rejected)?;
        let device = kimi::Device::from_grant(&self.0.credential);
        // Enabling verification is not evidence about an old, anonymous
        // grant. Never upgrade its binding on a rotating refresh.
        let mut registration = app.clone();
        // Onboarding consent applies to an interactive login, never to refresh.
        if registration.login_mode == LoginMode::AntigravityOnboard {
            registration.login_mode = LoginMode::Standard;
        }
        // Enabling broader scopes in configuration is not prior consent.
        if app.provider == Provider::Claude && !self.0.claude_code {
            registration.login_mode = LoginMode::Standard;
        }
        if !self.0.identified {
            registration.verify_account = Some(false);
        }
        let tokens = exchange::renew(
            &registration,
            http,
            refresh,
            self.0.proof.as_deref(),
            device,
        )
        .await?;
        self.finish_renewal(&registration, http, tokens).await
    }

    pub(super) async fn finish_renewal(
        mut self,
        app: &Application,
        http: &reqwest::Client,
        mut tokens: exchange::Tokens,
    ) -> std::result::Result<Self, RenewalError> {
        if tokens.refresh.is_none() {
            tokens.refresh = self.0.refresh.take().map(Zeroizing::new);
        }
        let retain_profile = tokens.retain_google_profile;
        let mut renewed = exchange::complete(
            app,
            http,
            &self.0.source,
            tokens,
            self.0.proof.as_ref().map(|s| Zeroizing::new(s.clone())),
        )
        .await
        .map_err(|_| RenewalError::Unconfirmed)?
        .ok_or(RenewalError::Unconfirmed)?;
        if !self.same_binding(&renewed) || renewed.0.expires <= self.0.expires {
            return Err(RenewalError::Unconfirmed);
        }
        renewed.0.authorization_revision = self.0.authorization_revision;
        if retain_profile && self.0.identified && self.0.profile.is_some() {
            renewed.0.profile = self.0.profile.take();
        }
        Ok(renewed)
    }
}
