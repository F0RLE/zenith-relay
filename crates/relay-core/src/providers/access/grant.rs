//! A read-only projection of an expiring credential. Never a model check,
//! balance observation, pool decision or instruction to resend a request.
use serde::Serialize;

pub const RENEW_AHEAD_MS: u64 = 60_000;

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum RenewalState {
    PendingKey,
    Renewing,
    Rejected,
    Current,
    Due,
    Expired,
    Unconfirmed,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrantInfo {
    expires_at_ms: Option<u64>,
    renewable: bool,
    can_reauthorize: bool,
    renewal_state: RenewalState,
    requires_sign_in: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    refresh_after_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::providers) observed_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::providers) subscription_active: Option<bool>,
}

impl GrantInfo {
    /// Only for an authenticated, revision-bound host renewal record. A lease
    /// that outlived its claimant is not permission to repeat the exchange.
    pub fn with_renewal_claim(mut self, active: bool, rejected: bool) -> Self {
        self.renewal_state = if rejected {
            RenewalState::Rejected
        } else if active {
            RenewalState::Renewing
        } else {
            RenewalState::Unconfirmed
        };
        self.requires_sign_in = !active || rejected;
        self.renewable = false;
        self.refresh_after_ms = None;
        self
    }

    pub fn renewed_assertion(expires_at_ms: u64) -> Self {
        Self::new(expires_at_ms, true, true, false)
    }

    pub(in crate::providers) fn pending_key(&mut self) {
        self.expires_at_ms = None;
        self.refresh_after_ms = None;
        if self.renewable {
            self.renewal_state = RenewalState::PendingKey;
        }
    }

    pub(in crate::providers) fn new(
        expires_at_ms: u64,
        renewable: bool,
        can_reauthorize: bool,
        unconfirmed: bool,
    ) -> Self {
        let now = crate::unix_time_ms();
        let renewable = renewable && !unconfirmed;
        let refresh_after_ms = renewable.then(|| expires_at_ms.saturating_sub(RENEW_AHEAD_MS));
        let renewal_state = if unconfirmed {
            RenewalState::Unconfirmed
        } else if expires_at_ms <= now {
            RenewalState::Expired
        } else if refresh_after_ms.is_some_and(|due| due <= now) {
            RenewalState::Due
        } else {
            RenewalState::Current
        };
        Self {
            expires_at_ms: Some(expires_at_ms),
            renewable,
            can_reauthorize,
            renewal_state,
            requires_sign_in: unconfirmed || (expires_at_ms <= now && !renewable),
            refresh_after_ms,
            observed_at_ms: None,
            subscription_active: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn expiration_is_not_a_login_requirement_when_the_grant_can_renew() {
        let now = crate::unix_time_ms();
        for (expiry, renewable, fenced, state, login) in [
            (now + 120_000, true, false, "current", false),
            (now + 30_000, true, false, "due", false),
            (now + 30_000, false, false, "current", false),
            (now + 30_000, true, true, "unconfirmed", true),
            (now, true, false, "expired", false),
            (now, false, false, "expired", true),
        ] {
            let info = json!(GrantInfo::new(expiry, renewable, true, fenced));
            assert_eq!(info["renewalState"], state);
            assert_eq!(info["requiresSignIn"], login);
            assert_eq!(info.get("refreshAfterMs").is_some(), renewable && !fenced);
        }
    }
}
