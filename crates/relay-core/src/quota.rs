mod limits;
mod provider;
mod response;
pub(crate) use provider::Reading as ProviderReading;
pub use provider::{
    ProviderBudget, ProviderQuota, ProviderQuotaUnit, ProviderWindow, QuotaFreshness, QuotaFunding,
    QuotaOrigin, QuotaPeriod, WindowAttribution,
};
pub use response::{
    ResponseRateLimits, ResponseRateWindow, ResponseUsageWindow, ResponseWindowStatus,
};
mod refresh;
mod spending;
mod windows;

pub use limits::{
    AccountQuotaEvidence, AccountQuotaLimitControl, AccountQuotaLimitUpdateError,
    AccountQuotaLimits, AccountQuotaWindow, CONSERVATIVE_QUOTA_LIMIT_BASIS_POINTS,
    FULL_QUOTA_BASIS_POINTS, LinkedAccountQuotaEvidence, QuotaEditPolicy,
};
pub use spending::{QuotaSpendDeadline, QuotaSpendResets};

pub(crate) use refresh::QuotaTransportFailure;

pub(crate) fn observation_is_fresh(
    observed_at_ms: Option<u64>,
    now_ms: u64,
    stale_after_ms: u64,
) -> bool {
    observed_at_ms
        .and_then(|observed_at_ms| now_ms.checked_sub(observed_at_ms))
        .is_some_and(|age_ms| age_ms <= stale_after_ms)
}

/// Exclusive validity deadline for dated evidence, bounded by reset or source expiry.
pub fn confirmed_observation_until(
    observed_at_ms: u64,
    now_ms: u64,
    stale_after_ms: u64,
    expires_at_ms: u64,
) -> Option<u64> {
    let until = observed_at_ms
        .saturating_add(stale_after_ms)
        .saturating_add(1)
        .min(expires_at_ms);
    (observed_at_ms != 0 && (observed_at_ms..until).contains(&now_ms)).then_some(until)
}

pub use refresh::{
    QuotaAdapter, QuotaAdapterCapabilities, QuotaAdapterContext, QuotaRefreshData,
    QuotaRefreshFailure, QuotaRefreshResult, SupplementalQuotaWindowInput,
    classify_quota_http_failure, subscription_plan_changed,
};
pub use windows::{
    QuotaErrorState, QuotaNormalizationError, QuotaSnapshot, QuotaTransition, QuotaWindow,
    QuotaWindowInput, QuotaWindowKind, ResetTime, Subscription, SubscriptionInput,
    SubscriptionStatus, SupplementalQuotaWindow, reported_subscription_plan,
};
