mod limits;
mod refresh;
mod spending;
mod windows;

pub use limits::{
    AccountQuotaEvidence, AccountQuotaLimitControl, AccountQuotaLimits, AccountQuotaWindow,
    FULL_QUOTA_BASIS_POINTS, LinkedAccountQuotaEvidence,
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

pub use refresh::{
    QuotaAdapter, QuotaAdapterCapabilities, QuotaAdapterContext, QuotaRefreshData,
    QuotaRefreshFailure, QuotaRefreshResult, SupplementalQuotaWindowInput,
    classify_quota_http_failure, subscription_plan_changed,
};
pub use windows::{
    QuotaErrorState, QuotaNormalizationError, QuotaSnapshot, QuotaTransition, QuotaWindow,
    QuotaWindowInput, QuotaWindowKind, ResetTime, Subscription, SubscriptionInput,
    SubscriptionStatus, SupplementalQuotaWindow,
};
