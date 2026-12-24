pub use crate::accounts::routing::AccountRoutingBlockReason;
use crate::{
    CandidateHealth, CandidateQuota,
    accounts::{AccountAuthState, AccountHealthState, routing::AccountRoutingHealth},
    quota::{QuotaSnapshot, Subscription},
};
use serde::{Deserialize, Serialize};

mod display;
mod runtime_members;
pub use display::{PoolRotationProjection, PoolRotationView};
pub use runtime_members::{AccountRuntimeAvailability, RuntimeMemberIndex};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    #[default]
    Direct,
    Common,
    Account,
}

pub struct AccountOperationalInput<'a> {
    pub enabled: bool,
    pub in_pool: bool,
    pub draining: bool,
    pub secret_available: bool,
    pub proxy_available: bool,
    pub auth_state: AccountAuthState,
    pub health: AccountHealthState,
    pub subscription: &'a Subscription,
    pub quota: &'a QuotaSnapshot,
    pub last_error_code: Option<&'a str>,
    pub now_ms: u64,
    pub quota_stale_after_ms: u64,
}

/// Account fields that decide operational state. Secret and proxy availability
/// stay outside the record because each caller checks them differently.
pub trait AccountOperationalSource {
    fn operational_enabled(&self) -> bool;
    fn operational_in_pool(&self) -> bool;
    fn operational_draining(&self) -> bool;
    fn operational_auth_state(&self) -> AccountAuthState;
    fn operational_health(&self) -> AccountHealthState;
    fn operational_subscription(&self) -> &Subscription;
    fn operational_quota(&self) -> &QuotaSnapshot;
    fn operational_last_error_code(&self) -> Option<&str>;
}

impl<'a> AccountOperationalInput<'a> {
    pub fn from_source(
        source: &'a impl AccountOperationalSource,
        secret_available: bool,
        proxy_available: bool,
        now_ms: u64,
        quota_stale_after_ms: u64,
    ) -> Self {
        Self {
            enabled: source.operational_enabled(),
            in_pool: source.operational_in_pool(),
            draining: source.operational_draining(),
            secret_available,
            proxy_available,
            auth_state: source.operational_auth_state(),
            health: source.operational_health(),
            subscription: source.operational_subscription(),
            quota: source.operational_quota(),
            last_error_code: source.operational_last_error_code(),
            now_ms,
            quota_stale_after_ms,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AccountOperationalState {
    pub status: OperationalStatus,
    pub health: CandidateHealth,
    pub quota: CandidateQuota,
    pub routing_eligible: bool,
    pub routing_block_reason: Option<AccountRoutingBlockReason>,
}

/// Whether an account should remain instantiated as a runtime candidate.
///
/// An exhausted quota is a temporary scheduler condition rather than a broken
/// configuration. Keeping that candidate lets a quota refresh restore it in
/// place without rebuilding the gateway or dropping active work.
pub fn account_candidate_enabled(
    account_enabled: bool,
    routing_block_reason: Option<AccountRoutingBlockReason>,
) -> bool {
    account_enabled
        && matches!(
            routing_block_reason,
            None | Some(AccountRoutingBlockReason::QuotaExhausted)
        )
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaRefreshStatus {
    #[default]
    Pending,
    Refreshing,
    Updated,
    Failed,
    RequiresReauth,
}

pub fn quota_refresh_status(
    auth_state: AccountAuthState,
    quota: &QuotaSnapshot,
    refreshing: bool,
) -> QuotaRefreshStatus {
    if auth_state.requires_fresh_login() {
        QuotaRefreshStatus::RequiresReauth
    } else if refreshing {
        QuotaRefreshStatus::Refreshing
    } else if quota.error.is_some() {
        QuotaRefreshStatus::Failed
    } else if quota.updated_at_ms.is_some() {
        QuotaRefreshStatus::Updated
    } else {
        QuotaRefreshStatus::Pending
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum OperationalStatus {
    Rotation,
    QuotaWait,
    Unavailable,
    Disabled,
}

impl OperationalStatus {
    /// Runtime availability can narrow rotation eligibility, but cannot erase
    /// a persisted disable, quota wait, or configuration failure.
    pub fn with_runtime_available(self, available: Option<bool>, quota_wait: bool) -> Self {
        if self == Self::Rotation && available == Some(false) {
            if quota_wait {
                Self::QuotaWait
            } else {
                Self::Unavailable
            }
        } else {
            self
        }
    }
}

#[cfg(test)]
#[test]
fn live_availability_only_narrows_rotation_status() {
    for status in [
        OperationalStatus::Disabled,
        OperationalStatus::QuotaWait,
        OperationalStatus::Unavailable,
    ] {
        for available in [None, Some(false), Some(true)] {
            for quota_wait in [false, true] {
                assert_eq!(status.with_runtime_available(available, quota_wait), status);
            }
        }
    }
    assert_eq!(
        OperationalStatus::Rotation.with_runtime_available(Some(false), false),
        OperationalStatus::Unavailable
    );
    assert_eq!(
        OperationalStatus::Rotation.with_runtime_available(None, false),
        OperationalStatus::Rotation
    );
    assert_eq!(
        OperationalStatus::Rotation.with_runtime_available(Some(true), false),
        OperationalStatus::Rotation
    );
    assert_eq!(
        OperationalStatus::Rotation.with_runtime_available(Some(false), true),
        OperationalStatus::QuotaWait
    );
    assert_eq!(
        OperationalStatus::Rotation.with_runtime_available(Some(true), true),
        OperationalStatus::Rotation
    );
}

pub fn operational_status(
    enabled: bool,
    quota_wait: bool,
    configured_available: bool,
    runtime_available: Option<bool>,
) -> OperationalStatus {
    if !enabled {
        return OperationalStatus::Disabled;
    }
    if !configured_available {
        return OperationalStatus::Unavailable;
    }
    if quota_wait {
        return OperationalStatus::QuotaWait;
    }
    if runtime_available.unwrap_or(configured_available) {
        OperationalStatus::Rotation
    } else {
        OperationalStatus::Unavailable
    }
}

pub fn account_operational_state(
    operational_input: AccountOperationalInput<'_>,
) -> AccountOperationalState {
    use AccountRoutingBlockReason as Block;

    let account_health = AccountRoutingHealth::assess(
        operational_input.auth_state,
        operational_input.health,
        operational_input.subscription.status,
        operational_input.last_error_code,
    );
    let quota = CandidateQuota::from_snapshot(
        operational_input.quota,
        operational_input.now_ms,
        operational_input.quota_stale_after_ms,
    );
    let unavailable = if operational_input.draining {
        Some(Block::Draining)
    } else if !operational_input.secret_available {
        Some(Block::SecretUnavailable)
    } else if !operational_input.proxy_available {
        Some(Block::ProxyUnavailable)
    } else {
        account_health.block_reason
    };
    let exhausted = quota == CandidateQuota::Exhausted;
    let status = operational_status(
        operational_input.enabled,
        exhausted,
        unavailable.is_none(),
        None,
    );
    let routing_block_reason = if !operational_input.enabled {
        Some(Block::Disabled)
    } else if !operational_input.in_pool {
        Some(Block::NotInPool)
    } else {
        unavailable.or(exhausted.then_some(Block::QuotaExhausted))
    };
    AccountOperationalState {
        status,
        health: account_health.health,
        quota,
        routing_eligible: routing_block_reason.is_none(),
        routing_block_reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::ReauthReason;

    #[test]
    fn configuration_and_health_blocks_precede_exhausted_quota() {
        use AccountRoutingBlockReason as Block;
        use OperationalStatus as Status;

        let quota = QuotaSnapshot {
            limit_reached: true,
            ..Default::default()
        };
        let subscription = Subscription::default();
        let mut input = AccountOperationalInput {
            enabled: false,
            in_pool: false,
            draining: true,
            secret_available: false,
            proxy_available: false,
            auth_state: AccountAuthState::Active,
            health: AccountHealthState::Healthy,
            subscription: &subscription,
            quota: &quota,
            last_error_code: Some("checkpoint"),
            now_ms: 1_000,
            quota_stale_after_ms: 60_000,
        };
        for (reason, status) in [
            (Block::Disabled, Status::Disabled),
            (Block::NotInPool, Status::Unavailable),
            (Block::Draining, Status::Unavailable),
            (Block::SecretUnavailable, Status::Unavailable),
            (Block::ProxyUnavailable, Status::Unavailable),
            (Block::Checkpoint, Status::Unavailable),
            (Block::QuotaExhausted, Status::QuotaWait),
        ] {
            let state = account_operational_state(AccountOperationalInput { ..input });
            assert_eq!(state.routing_block_reason, Some(reason));
            assert_eq!(state.status, status);
            assert!(!state.routing_eligible);
            match reason {
                Block::Disabled => input.enabled = true,
                Block::NotInPool => input.in_pool = true,
                Block::Draining => input.draining = false,
                Block::SecretUnavailable => input.secret_available = true,
                Block::ProxyUnavailable => input.proxy_available = true,
                Block::Checkpoint => input.last_error_code = None,
                _ => {}
            }
        }
    }

    #[test]
    fn legacy_reused_refresh_token_does_not_request_login_or_block_routing() {
        let auth_state = AccountAuthState::RequiresReauth(ReauthReason::ReusedRefreshToken);
        let quota = QuotaSnapshot::default();
        let subscription = Subscription::default();

        assert_eq!(
            quota_refresh_status(auth_state, &quota, false),
            QuotaRefreshStatus::Pending
        );

        let operational_state = account_operational_state(AccountOperationalInput {
            enabled: true,
            in_pool: true,
            draining: false,
            secret_available: true,
            proxy_available: true,
            auth_state,
            health: AccountHealthState::Healthy,
            subscription: &subscription,
            quota: &quota,
            last_error_code: None,
            now_ms: 0,
            quota_stale_after_ms: 60_000,
        });
        assert!(operational_state.routing_eligible);
        assert_eq!(operational_state.routing_block_reason, None);
    }
}
