use super::capacity::CandidateQuota;
use super::cooldown::active_retry_at;
use crate::error_codes;
use crate::{
    ModelRules, WireApi,
    accounts::{AccountAuthState, AccountHealthState},
    quota::{AccountQuotaEvidence, QuotaSnapshot, SubscriptionStatus},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateKind {
    ApiSource,
    OAuthAccount,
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
}

impl CandidateHealth {
    pub fn is_eligible(self) -> bool {
        matches!(self, Self::Unknown | Self::Healthy | Self::Degraded)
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
        )
    }

    pub(crate) fn from_classified_snapshot(
        snapshot: &QuotaSnapshot,
        quota: CandidateQuota,
    ) -> Self {
        let credits_available = snapshot.has_usable_provider_credits();
        Self {
            quota,
            quota_limit_evidence: AccountQuotaEvidence::from_snapshot(snapshot),
            updated_at_ms: snapshot.quota_observed_at_ms(),
            reset_at_ms: snapshot.limiting_reset_at_ms(),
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
        (!self.source_account_id.is_empty()
            && self.remaining_basis_points <= 10_000
            && crate::quota::observation_is_fresh(
                Some(self.observed_at_ms),
                now_ms,
                stale_after_ms,
            )
            && self.valid_until_ms.is_none_or(|deadline| now_ms < deadline))
        .then_some(self.remaining_basis_points)
    }

    pub(crate) fn exhaustion_wait_until(&self, now_ms: u64, stale_after_ms: u64) -> Option<u64> {
        if !self.block_when_exhausted || self.fresh_observation(now_ms, stale_after_ms) != Some(0) {
            return None;
        }
        let until_ms = self
            .observed_at_ms
            .saturating_add(stale_after_ms)
            .saturating_add(1)
            .min(self.valid_until_ms.unwrap_or(u64::MAX));
        (until_ms > now_ms).then_some(until_ms)
    }
}

pub fn account_candidate_health(
    auth_state: AccountAuthState,
    health: AccountHealthState,
    subscription_status: SubscriptionStatus,
    last_error_code: Option<&str>,
) -> CandidateHealth {
    if auth_state.requires_fresh_login() {
        return CandidateHealth::ReauthRequired;
    }
    if matches!(auth_state, AccountAuthState::Error) {
        return CandidateHealth::Unhealthy;
    }
    match last_error_code {
        Some("checkpoint" | error_codes::UPSTREAM_ACCOUNT_VERIFICATION_REQUIRED) => {
            return CandidateHealth::Checkpoint;
        }
        Some("captcha") => return CandidateHealth::Captcha,
        _ => {}
    }
    // An expired entitlement is informational until the Codex path confirms
    // that access is actually denied. ChatGPT Team/Business can keep serving
    // Codex after the UI entitlement date becomes stale, while a forbidden
    // subscription is an explicit upstream block and remains terminal.
    if matches!(subscription_status, SubscriptionStatus::Forbidden) {
        return CandidateHealth::Blocked;
    }
    match health {
        AccountHealthState::Unknown => CandidateHealth::Unknown,
        AccountHealthState::Healthy => CandidateHealth::Healthy,
        AccountHealthState::Degraded => CandidateHealth::Degraded,
        AccountHealthState::Unhealthy => CandidateHealth::Unhealthy,
        AccountHealthState::Blocked => CandidateHealth::Blocked,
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
    pub source_id: String,
    pub account_id: Option<String>,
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
}

impl RuntimeCandidate {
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
            source_id,
            account_id,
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
        }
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
            && active_retry_at(&self.cooldowns, model, now_ms).is_none()
    }

    pub fn is_visible(
        &self,
        model: &str,
        allowed_protocols: &[WireApi],
        scope: &CandidateScope,
    ) -> bool {
        self.is_catalog_visible(model, allowed_protocols, scope)
            && (self.quota.is_eligible()
                || (self.kind == CandidateKind::OAuthAccount
                    && self.quota == CandidateQuota::Stale))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::ReauthReason;

    #[test]
    fn account_health_has_one_precedence_for_all_runtimes() {
        assert_eq!(
            account_candidate_health(
                AccountAuthState::RequiresReauth(ReauthReason::InvalidGrant),
                AccountHealthState::Healthy,
                SubscriptionStatus::Active,
                None,
            ),
            CandidateHealth::ReauthRequired
        );
        assert_eq!(
            account_candidate_health(
                AccountAuthState::RequiresReauth(ReauthReason::ReusedRefreshToken),
                AccountHealthState::Healthy,
                SubscriptionStatus::Active,
                None,
            ),
            CandidateHealth::Healthy
        );
        assert_eq!(
            account_candidate_health(
                AccountAuthState::Active,
                AccountHealthState::Healthy,
                SubscriptionStatus::Active,
                Some("checkpoint"),
            ),
            CandidateHealth::Checkpoint
        );
        assert_eq!(
            account_candidate_health(
                AccountAuthState::Active,
                AccountHealthState::Healthy,
                SubscriptionStatus::Expired,
                None,
            ),
            CandidateHealth::Healthy
        );
        assert_eq!(
            account_candidate_health(
                AccountAuthState::Active,
                AccountHealthState::Healthy,
                SubscriptionStatus::Forbidden,
                None,
            ),
            CandidateHealth::Blocked
        );
    }
}
