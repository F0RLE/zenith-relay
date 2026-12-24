use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum OrganizationMinuteLimit {
    Tokens([u8; 32]),
    Requests([u8; 32]),
}

impl OrganizationMinuteLimit {
    pub(crate) fn bucket(self) -> [u8; 32] {
        match self {
            Self::Tokens(bucket) | Self::Requests(bucket) => bucket,
        }
    }
}

/// Normalized provider clock evidence, independent of local recovery policy.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderBackoff {
    pub scope: String,
    pub not_before_ms: u64,
    /// Local clock used to normalize the provider hint, not a storage timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ProviderClock {
    pub(crate) not_before_ms: u64,
    pub(crate) observed_at_ms: Option<u64>,
}

impl ProviderClock {
    pub(crate) fn new(not_before_ms: u64, observed_at_ms: Option<u64>) -> Self {
        Self {
            not_before_ms,
            observed_at_ms: observed_at_ms.filter(|observed| *observed < not_before_ms),
        }
    }

    pub(crate) fn latest(clocks: impl Iterator<Item = Self>) -> Option<Self> {
        // Keep the original known observation when the selected deadline is unchanged.
        clocks.max_by_key(|clock| {
            (
                clock.not_before_ms,
                std::cmp::Reverse(clock.observed_at_ms.unwrap_or(u64::MAX)),
            )
        })
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct CooldownMetadata {
    pub(super) reason: Option<CooldownReason>,
    pub(super) provider_clock: Option<ProviderClock>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CooldownReason {
    Transient,
    RateLimit,
    ProviderLimit(crate::error_codes::ProviderLimit),
    QuotaExhausted,
    Billing,
    InsufficientBalance,
    Mandatory,
}

impl CooldownReason {
    pub(crate) fn blocking_category(self) -> Option<&'static str> {
        match self {
            Self::Billing => Some(crate::error_codes::UPSTREAM_BILLING_ERROR),
            Self::InsufficientBalance => Some(crate::error_codes::UPSTREAM_INSUFFICIENT_BALANCE),
            Self::ProviderLimit(limit) => Some(limit.category()),
            _ => None,
        }
    }

    pub(crate) fn is_payment(self) -> bool {
        matches!(self, Self::Billing | Self::InsufficientBalance)
    }

    pub(crate) fn is_rate_limit(self) -> bool {
        matches!(
            self,
            Self::RateLimit | Self::QuotaExhausted | Self::ProviderLimit(_)
        )
    }

    pub(super) fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Billing, _) | (_, Self::Billing) => Self::Billing,
            (Self::InsufficientBalance, _) | (_, Self::InsufficientBalance) => {
                Self::InsufficientBalance
            }
            (Self::Mandatory, _) | (_, Self::Mandatory) => Self::Mandatory,
            (Self::Transient, _) | (_, Self::Transient) => Self::Transient,
            (Self::ProviderLimit(a), Self::ProviderLimit(b)) if a == b => self,
            (Self::ProviderLimit(_), _) | (_, Self::ProviderLimit(_)) => Self::RateLimit,
            (Self::QuotaExhausted, _) | (_, Self::QuotaExhausted) => Self::QuotaExhausted,
            _ => Self::RateLimit,
        }
    }

    /// A payment error describes the whole pool only if every waiting source
    /// requires payment. Another source may recover without a billing change.
    pub(super) fn shared(self, other: Self) -> Self {
        if self.is_payment() != other.is_payment() {
            Self::Mandatory
        } else {
            self.merge(other)
        }
    }
}

pub(super) fn cooldown_applies(scope: &str, model: &str) -> bool {
    scope == "*" || scope.eq_ignore_ascii_case(model)
}
