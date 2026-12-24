use super::{AccountAuthState, AccountHealthState};
use crate::{CandidateHealth, error_codes, quota::SubscriptionStatus};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountRoutingBlockReason {
    Disabled,
    NotInPool,
    Draining,
    SecretUnavailable,
    ProxyUnavailable,
    ReauthRequired,
    AuthError,
    Checkpoint,
    Captcha,
    SubscriptionForbidden,
    SubscriptionExpired,
    AccountUnhealthy,
    QuotaExhausted,
}

/// Account health and its precise cause before pool policy and quota gates.
pub(crate) struct AccountRoutingHealth {
    pub health: CandidateHealth,
    pub block_reason: Option<AccountRoutingBlockReason>,
}

impl AccountRoutingHealth {
    pub(crate) fn assess(
        auth_state: AccountAuthState,
        health: AccountHealthState,
        subscription_status: SubscriptionStatus,
        last_error_code: Option<&str>,
    ) -> Self {
        use AccountRoutingBlockReason as Block;
        use CandidateHealth as Health;
        let (health, block_reason) = match (auth_state, last_error_code, subscription_status) {
            (auth, ..) if auth.requires_fresh_login() => {
                (Health::ReauthRequired, Some(Block::ReauthRequired))
            }
            (AccountAuthState::Error, ..) => (Health::Unhealthy, Some(Block::AuthError)),
            (_, Some("checkpoint" | error_codes::UPSTREAM_ACCOUNT_VERIFICATION_REQUIRED), _) => {
                (Health::Checkpoint, Some(Block::Checkpoint))
            }
            (_, Some("captcha"), _) => (Health::Captcha, Some(Block::Captcha)),
            // A stale subscription date is informational; an explicit refusal is not.
            (_, _, SubscriptionStatus::Forbidden) => {
                (Health::Blocked, Some(Block::SubscriptionForbidden))
            }
            _ => match health {
                AccountHealthState::Unknown => (Health::Unknown, None),
                AccountHealthState::Healthy => (Health::Healthy, None),
                AccountHealthState::Degraded => (Health::Degraded, None),
                AccountHealthState::Unhealthy => (Health::Unhealthy, Some(Block::AccountUnhealthy)),
                AccountHealthState::Blocked => (Health::Blocked, Some(Block::AccountUnhealthy)),
            },
        };
        Self {
            health,
            block_reason,
        }
    }
}

pub fn account_candidate_health(
    auth_state: AccountAuthState,
    health: AccountHealthState,
    subscription_status: SubscriptionStatus,
    last_error_code: Option<&str>,
) -> CandidateHealth {
    AccountRoutingHealth::assess(auth_state, health, subscription_status, last_error_code).health
}

#[derive(Clone, Copy)]
pub struct AccountHealthRecovery {
    saved_block: CandidateHealth,
    verified_access: bool,
}

impl AccountHealthRecovery {
    /// A refresh may replace the state it recovered, not an independent runtime block.
    pub fn after_refresh(
        previous_health: CandidateHealth,
        previous_error: Option<&str>,
        health: CandidateHealth,
        error: Option<&str>,
    ) -> Option<Self> {
        if !health.is_eligible() || error.is_some() {
            return None;
        }
        let verified_access = previous_error.is_some_and(super::quota_state::is_auth_owned_error);
        if verified_access
            && matches!(
                previous_health,
                CandidateHealth::Blocked | CandidateHealth::Checkpoint | CandidateHealth::Captcha
            )
        {
            return None;
        }
        (!previous_health.is_eligible() || verified_access).then_some(Self {
            saved_block: previous_health,
            verified_access,
        })
    }

    pub(crate) fn clears(self, live: CandidateHealth) -> bool {
        self.saved_block == live
            || self.verified_access
                && matches!(
                    live,
                    CandidateHealth::ReauthRequired | CandidateHealth::Unhealthy
                )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::ReauthReason;

    #[test]
    fn candidate_health_and_block_reason_follow_the_same_precedence() {
        use AccountAuthState as Auth;
        use AccountHealthState as Stored;
        use AccountRoutingBlockReason as Block;
        use CandidateHealth as Health;
        use SubscriptionStatus as Plan;

        for (auth, saved, plan, error, health, block) in [
            (
                Auth::RequiresReauth(ReauthReason::InvalidGrant),
                Stored::Blocked,
                Plan::Forbidden,
                Some("checkpoint"),
                Health::ReauthRequired,
                Some(Block::ReauthRequired),
            ),
            (
                Auth::Error,
                Stored::Healthy,
                Plan::Forbidden,
                Some("checkpoint"),
                Health::Unhealthy,
                Some(Block::AuthError),
            ),
            (
                Auth::Active,
                Stored::Blocked,
                Plan::Forbidden,
                Some("checkpoint"),
                Health::Checkpoint,
                Some(Block::Checkpoint),
            ),
            (
                Auth::Active,
                Stored::Healthy,
                Plan::Active,
                Some(error_codes::UPSTREAM_ACCOUNT_VERIFICATION_REQUIRED),
                Health::Checkpoint,
                Some(Block::Checkpoint),
            ),
            (
                Auth::Active,
                Stored::Healthy,
                Plan::Forbidden,
                Some("captcha"),
                Health::Captcha,
                Some(Block::Captcha),
            ),
            (
                Auth::Active,
                Stored::Unhealthy,
                Plan::Forbidden,
                None,
                Health::Blocked,
                Some(Block::SubscriptionForbidden),
            ),
            (
                Auth::Active,
                Stored::Unhealthy,
                Plan::Active,
                None,
                Health::Unhealthy,
                Some(Block::AccountUnhealthy),
            ),
            (
                Auth::Active,
                Stored::Blocked,
                Plan::Active,
                None,
                Health::Blocked,
                Some(Block::AccountUnhealthy),
            ),
            (
                Auth::RequiresReauth(ReauthReason::ReusedRefreshToken),
                Stored::Healthy,
                Plan::Expired,
                None,
                Health::Healthy,
                None,
            ),
            (
                Auth::DegradedAccessOnly,
                Stored::Healthy,
                Plan::Active,
                Some(error_codes::UPSTREAM_UNAUTHORIZED),
                Health::Healthy,
                None,
            ),
        ] {
            let assessment = AccountRoutingHealth::assess(auth, saved, plan, error);
            assert_eq!(
                (assessment.health, assessment.block_reason),
                (health, block)
            );
            assert_eq!(assessment.health.is_eligible(), block.is_none());
        }
    }
}
