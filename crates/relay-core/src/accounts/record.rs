mod auth;
mod identity;
mod usage;

#[cfg(test)]
mod tests;

use super::{AccountAuthorizationSnapshot, TokenVersion};
use crate::quota::{QuotaSnapshot, Subscription};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub use auth::{
    AccountAuthMode, AccountAuthState, AccountHealthState, ProviderAccountFailure, ReauthReason,
    apply_model_discovery_failure, automatic_quota_monitoring_eligible, clear_false_upstream_block,
    provider_account_failure, recover_model_discovery_state, repair_model_discovery_block,
};
pub use identity::AccountIdentity;
pub use usage::{
    AccountAccessState, AccountUsageObservation, AccountUsageState, AccountUsageUpdate,
    reduce_account_usage,
};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountRecord {
    pub id: String,
    pub label: String,
    pub identity: AccountIdentity,
    pub auth_mode: AccountAuthMode,
    pub auth_state: AccountAuthState,
    pub health: AccountHealthState,
    pub source_id: String,
    pub secret_refs: Vec<String>,
    pub subscription: Subscription,
    pub quota: QuotaSnapshot,
    pub token_generation: u64,
    pub token_updated_at_ms: Option<u64>,
    pub tags: BTreeSet<String>,
    pub enabled: bool,
    #[serde(default)]
    pub in_pool: bool,
    pub draining: bool,
    pub created_at_ms: u64,
    pub last_used_at_ms: Option<u64>,
    pub last_error_code: Option<String>,
    /// Provider verification or appeal link for an account checkpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_url: Option<String>,
}

impl AccountRecord {
    pub fn candidate_health(&self) -> crate::CandidateHealth {
        super::routing::account_candidate_health(
            self.auth_state,
            self.health,
            self.subscription.status,
            self.last_error_code.as_deref(),
        )
    }

    pub fn token_version(&self) -> TokenVersion {
        TokenVersion {
            generation: self.token_generation,
            issued_at_ms: self.token_updated_at_ms,
        }
    }

    pub fn set_token_version(&mut self, version: TokenVersion) {
        self.token_generation = version.generation;
        self.token_updated_at_ms = version.issued_at_ms;
    }

    /// Apply the token version and auth state from an accepted authority snapshot.
    pub fn apply_authorization_snapshot(&mut self, authorization: &AccountAuthorizationSnapshot) {
        self.set_token_version(authorization.tokens.version());
        self.auth_state = authorization.auth_state;
    }

    pub fn is_automatic_quota_monitoring_eligible(&self) -> bool {
        automatic_quota_monitoring_eligible(self.enabled, self.auth_state)
    }

    pub fn apply_model_discovery_failure(&mut self, code: &str, retryable: bool) {
        auth::apply_model_discovery_failure(
            &mut self.auth_state,
            &mut self.health,
            &mut self.last_error_code,
            code,
            retryable,
        );
    }

    pub(crate) fn recover_model_discovery(&mut self) {
        auth::recover_model_discovery_state(
            &mut self.auth_state,
            &mut self.health,
            &mut self.last_error_code,
        );
    }

    pub fn is_wake_eligible(&self) -> bool {
        self.enabled
            && self.in_pool
            && !self.draining
            && self.auth_state == AccountAuthState::Active
            && self.health == AccountHealthState::Healthy
    }
}

crate::impl_account_operational_source!(AccountRecord);
