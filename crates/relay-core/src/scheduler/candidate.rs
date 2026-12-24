use super::capacity::CandidateQuota;
use super::cooldown::cooldown_applies;
use crate::{
    ModelRules, WireApi,
    quota::{
        AccountQuotaEvidence, FULL_QUOTA_BASIS_POINTS, QuotaSnapshot, confirmed_observation_until,
    },
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateKind {
    ApiSource,
    OAuthAccount,
}

/// Billing is independent of how a credential reaches the upstream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SupplyClass {
    Subscription,
    Metered,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateHealth {
    #[default]
    Unknown,
    Healthy,
    Degraded,
    Unhealthy,
    ReauthRequired,
    Checkpoint,
    Captcha,
    Blocked,
    Expired,
    /// The account's bound proxy failed. The account stays paused until a
    /// successful proxy observation clears this state; traffic never falls
    /// back to a direct route.
    ProxyPaused,
}

impl CandidateHealth {
    pub fn is_eligible(self) -> bool {
        matches!(self, Self::Unknown | Self::Healthy | Self::Degraded)
    }

    pub fn is_proxy_paused(self) -> bool {
        self == Self::ProxyPaused
    }
}

/// The complete quota data reported for one runtime candidate.
///
/// Keeping the timestamps and provider-credit ledger together prevents a
/// refresh from publishing only part of the provider snapshot to the scheduler.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CandidateQuotaState {
    pub quota: CandidateQuota,
    pub quota_limit_evidence: AccountQuotaEvidence,
    pub updated_at_ms: Option<u64>,
    pub reset_at_ms: Option<u64>,
    pub provider_credits_micro_units: Option<u64>,
    pub provider_credits_unlimited: bool,
    pub provider_credits_observed_at_ms: Option<u64>,
}

impl CandidateQuotaState {
    pub fn from_snapshot(snapshot: &QuotaSnapshot, now_ms: u64, stale_after_ms: u64) -> Self {
        Self::from_classified_snapshot(
            snapshot,
            CandidateQuota::from_snapshot(snapshot, now_ms, stale_after_ms),
            now_ms,
            stale_after_ms,
        )
    }

    pub(crate) fn from_classified_snapshot(
        snapshot: &QuotaSnapshot,
        quota: CandidateQuota,
        now_ms: u64,
        stale_after_ms: u64,
    ) -> Self {
        let credits_available = snapshot.has_usable_provider_credits();
        // A stale sibling must neither extend nor hide the retry deadline.
        // Timing is only a hint; it cannot reopen a blocked grant.
        let (updated_at_ms, reset_at_ms) = match quota {
            CandidateQuota::Exhausted | CandidateQuota::CreditFallback => snapshot
                .exhaustion_timing(|at| {
                    crate::quota::observation_is_fresh(Some(at), now_ms, stale_after_ms)
                })
                .map_or_else(
                    || (snapshot.quota_observed_at_ms(), None),
                    |(at, reset)| (Some(at), reset),
                ),
            _ => (
                snapshot.quota_observed_at_ms(),
                snapshot.limiting_reset_at_ms(),
            ),
        };
        Self {
            quota,
            quota_limit_evidence: AccountQuotaEvidence::from_snapshot(snapshot),
            updated_at_ms,
            reset_at_ms,
            provider_credits_micro_units: snapshot
                .available_credits_micro_units
                .filter(|_| credits_available),
            provider_credits_unlimited: credits_available && snapshot.provider_credits_unlimited,
            provider_credits_observed_at_ms: snapshot.provider_credits_observed_at_ms,
        }
    }
}

/// A linked observation can rank work or defer it at confirmed exhaustion.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CandidateQuotaReference {
    pub source_account_id: String,
    pub remaining_basis_points: u64,
    pub observed_at_ms: u64,
    pub valid_until_ms: Option<u64>,
    pub block_when_exhausted: bool,
    /// Provider reset of the blocking windows, independent of observation expiry.
    pub expected_reset_at_ms: Option<u64>,
}

impl CandidateQuotaReference {
    pub(crate) fn fresh_observation(&self, now_ms: u64, stale_after_ms: u64) -> Option<u64> {
        self.confirmed_until(now_ms, stale_after_ms)
            .map(|_| self.remaining_basis_points)
    }

    pub(crate) fn exhaustion_wait_until(&self, now_ms: u64, stale_after_ms: u64) -> Option<u64> {
        if !self.block_when_exhausted || self.remaining_basis_points != 0 {
            return None;
        }
        self.confirmed_until(now_ms, stale_after_ms)
    }

    fn confirmed_until(&self, now_ms: u64, stale_after_ms: u64) -> Option<u64> {
        if self.source_account_id.is_empty()
            || self.remaining_basis_points > u64::from(FULL_QUOTA_BASIS_POINTS)
        {
            return None;
        }
        confirmed_observation_until(
            self.observed_at_ms,
            now_ms,
            stale_after_ms,
            self.valid_until_ms.unwrap_or(u64::MAX),
        )
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateScope {
    pub source_ids: Option<BTreeSet<String>>,
    pub account_ids: Option<BTreeSet<String>>,
    pub model_rules: ModelRules,
}

impl CandidateScope {
    fn includes(&self, candidate: &RuntimeCandidate) -> bool {
        if self.source_ids.is_none() && self.account_ids.is_none() {
            return true;
        }
        self.source_ids
            .as_ref()
            .is_some_and(|ids| ids.contains(&candidate.source_id))
            || candidate.account_id.as_ref().is_some_and(|account_id| {
                self.account_ids
                    .as_ref()
                    .is_some_and(|account_ids| account_ids.contains(account_id))
            })
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeCandidate {
    pub id: String,
    pub kind: CandidateKind,
    // Only the validated runtime builder can classify source credentials.
    #[serde(skip)]
    pub(crate) key_access: Option<crate::providers::keys::KeyAccess>,
    #[serde(skip)]
    pub(crate) provider_quota: crate::quota::ProviderQuota,
    pub source_id: String,
    pub account_id: Option<String>,
    /// Provider/configuration cohort. Accounts in one cohort share upstream
    /// configuration but keep independent identities and proxies.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cohort: String,
    /// Legacy default, retained for older serialized candidates.
    pub protocol: WireApi,
    /// Exact model/client contracts of one physical member. Empty keeps the
    /// legacy single-protocol behavior; independent unions are insufficient.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_protocols: BTreeMap<String, BTreeSet<WireApi>>,
    pub enabled: bool,
    pub draining: bool,
    pub priority: i32,
    pub weight: u32,
    pub models: BTreeSet<String>,
    /// Direct account Images transport accepts explicit image IDs independently
    /// of the advertised catalog. This is not model entitlement evidence.
    #[serde(default)]
    pub native_images: bool,
    pub model_rules: ModelRules,
    pub health: CandidateHealth,
    pub quota: CandidateQuota,
    #[serde(default, skip_serializing_if = "AccountQuotaEvidence::is_empty")]
    pub quota_limit_evidence: AccountQuotaEvidence,
    /// Fresh provider-reported credits are a secondary routing signal. They
    /// remain separate from percentage quota so diagnostics describe the
    /// actual rate-limit window.
    pub provider_credits_micro_units: Option<u64>,
    pub provider_credits_unlimited: bool,
    #[serde(default)]
    pub provider_credits_observed_at_ms: Option<u64>,
    pub quota_updated_at_ms: Option<u64>,
    pub quota_reset_at_ms: Option<u64>,
    pub cooldowns: BTreeMap<String, u64>,
    pub last_used_at: Option<u64>,

    pub secret_available: bool,
    #[serde(skip)]
    pub(crate) behavior: Option<crate::providers::client_profile::BehaviorProfile>,
}

impl RuntimeCandidate {
    pub(crate) fn supply_class(&self) -> SupplyClass {
        if self.kind == CandidateKind::OAuthAccount
            || self
                .key_access
                .is_some_and(|access| access.connector.subscription())
        {
            SupplyClass::Subscription
        } else {
            SupplyClass::Metered
        }
    }

    pub(crate) fn configured(
        kind: CandidateKind,
        id: String,
        source_id: String,
        protocol: WireApi,
    ) -> Self {
        let account_id = (kind == CandidateKind::OAuthAccount).then(|| id.clone());
        Self {
            id,
            kind,
            key_access: None,
            provider_quota: Default::default(),
            source_id,
            account_id,
            cohort: String::new(),
            protocol,
            model_protocols: BTreeMap::new(),
            enabled: true,
            draining: false,
            priority: 0,
            weight: 1,
            models: BTreeSet::new(),
            native_images: false,
            model_rules: ModelRules::default(),
            health: CandidateHealth::Healthy,
            quota: CandidateQuota::Unknown,
            quota_limit_evidence: Default::default(),
            provider_credits_micro_units: None,
            provider_credits_unlimited: false,
            provider_credits_observed_at_ms: None,
            quota_updated_at_ms: None,
            quota_reset_at_ms: None,
            cooldowns: BTreeMap::new(),
            last_used_at: None,
            secret_available: true,
            behavior: None,
        }
    }

    /// Cohorts group accounts that share the same provider configuration.
    /// Per-account identity, device, proxy and secret are deliberately absent.
    pub(crate) fn account_cohort(source_id: &str, transport: &str, endpoint: &str) -> String {
        format!(
            "account:{}:{}:{}",
            source_id.trim(),
            transport.trim(),
            endpoint.trim()
        )
    }

    /// Cohorts group API sources pointing at the same normalized base URL and
    /// wire protocol. Source id, secret and proxy are deliberately absent.
    pub(crate) fn source_cohort(base_url: &str, wire_api: WireApi) -> String {
        format!("source:{}:{}", base_url.trim(), wire_api.as_str())
    }

    pub(crate) fn set_quota_state(&mut self, state: CandidateQuotaState) {
        self.quota = state.quota;
        self.quota_limit_evidence = state.quota_limit_evidence;
        self.quota_updated_at_ms = state.updated_at_ms;
        self.quota_reset_at_ms = state.reset_at_ms;
        self.provider_credits_micro_units = state.provider_credits_micro_units;
        self.provider_credits_unlimited = state.provider_credits_unlimited;
        self.provider_credits_observed_at_ms = state.provider_credits_observed_at_ms;
    }

    pub fn is_eligible(
        &self,
        model: &str,
        allowed_protocols: &[WireApi],
        scope: &CandidateScope,
        now_ms: u64,
    ) -> bool {
        self.is_visible(model, allowed_protocols, scope)
            && self.active_cooldowns(model, now_ms).next().is_none()
    }

    pub(super) fn cooldowns_for_model<'a>(
        &'a self,
        model: &'a str,
    ) -> impl Iterator<Item = (&'a str, u64)> {
        self.cooldowns.iter().filter_map(move |(scope, &at)| {
            cooldown_applies(scope, model).then_some((scope.as_str(), at))
        })
    }

    pub(super) fn active_cooldowns<'a>(
        &'a self,
        model: &'a str,
        now_ms: u64,
    ) -> impl Iterator<Item = (&'a str, u64)> {
        self.cooldowns_for_model(model)
            .filter(move |&(_, at)| at > now_ms)
    }

    pub fn is_visible(
        &self,
        model: &str,
        allowed_protocols: &[WireApi],
        scope: &CandidateScope,
    ) -> bool {
        self.is_catalog_visible(model, allowed_protocols, scope) && self.quota.is_eligible()
    }

    pub(crate) fn is_catalog_visible(
        &self,
        model: &str,
        allowed_protocols: &[WireApi],
        scope: &CandidateScope,
    ) -> bool {
        self.is_configured(model, allowed_protocols, scope) && self.health.is_eligible()
    }

    pub(crate) fn is_discovery_visible(&self, scope: &CandidateScope) -> bool {
        self.enabled
            && !self.draining
            && self.secret_available
            && self.health.is_eligible()
            && scope.includes(self)
    }

    pub(crate) fn is_configured(
        &self,
        model: &str,
        allowed_protocols: &[WireApi],
        scope: &CandidateScope,
    ) -> bool {
        self.configuration_block(model, allowed_protocols, scope)
            .is_none()
    }

    pub(crate) fn configuration_block(
        &self,
        model: &str,
        allowed_protocols: &[WireApi],
        scope: &CandidateScope,
    ) -> Option<super::rotation::RotationConfigurationBlock> {
        use super::rotation::RotationConfigurationBlock as Block;
        if !self.enabled {
            return Some(Block::Disabled);
        }
        if self.draining {
            return Some(Block::Draining);
        }
        if !self.secret_available {
            return Some(Block::SecretMissing);
        }
        self.model_scope_block(model, allowed_protocols, scope)
    }

    /// A missing credential must not remove a matching account from the
    /// evidence required to spend money on its backup.
    pub(super) fn model_scope_block(
        &self,
        model: &str,
        allowed_protocols: &[WireApi],
        scope: &CandidateScope,
    ) -> Option<super::rotation::RotationConfigurationBlock> {
        use super::rotation::RotationConfigurationBlock as Block;
        if let Some(block) = self.model_configuration_block(model, allowed_protocols) {
            return Some(block);
        }
        if !scope.includes(self) {
            return Some(Block::Scope);
        }
        if !scope.model_rules.allows(model) {
            return Some(Block::ScopeModelRule);
        }
        None
    }

    pub(super) fn model_configuration_block(
        &self,
        model: &str,
        allowed_protocols: &[WireApi],
    ) -> Option<super::rotation::RotationConfigurationBlock> {
        use super::rotation::RotationConfigurationBlock as Block;
        if !self.supports_protocol(model, allowed_protocols) {
            return Some(Block::ProtocolUnsupported);
        }
        if !self.supports_model(model) {
            return Some(Block::ModelUnsupported);
        }
        if !self.model_rules.allows(model) {
            return Some(Block::ModelRule);
        }
        None
    }

    pub(crate) fn supports_model(&self, model: &str) -> bool {
        if self
            .key_access
            .is_some_and(|access| !access.connector.allows_model(model))
        {
            return false;
        }
        // Catalog/snapshot callers already have the exact saved spelling.
        // Use the set index before the compatibility case-insensitive scan.
        self.models.contains(model)
            || (self.kind == CandidateKind::OAuthAccount
                && self.native_images
                && crate::is_valid_model_id(model)
                && crate::runtime::is_image_model_id(model))
            || self
                .models
                .iter()
                .any(|candidate_model| candidate_model.eq_ignore_ascii_case(model))
    }

    pub(crate) fn supports_protocol(&self, model: &str, allowed: &[WireApi]) -> bool {
        if !self.model_protocols.is_empty() {
            return self
                .model_protocols
                .get(&crate::model_id_key(model))
                .is_some_and(|protocols| {
                    allowed.iter().any(|protocol| protocols.contains(protocol))
                });
        }
        allowed.contains(&self.protocol)
            || (self.kind == CandidateKind::OAuthAccount
                && self.protocol == WireApi::Responses
                && allowed
                    .iter()
                    .any(|client| crate::SourceAdapter::between(*client, self.protocol).is_some()))
    }
}
