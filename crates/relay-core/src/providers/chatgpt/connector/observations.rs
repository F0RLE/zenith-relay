//! Provider observations are reduced independently of host persistence and UI events.
use crate::accounts::{AccountQuotaOutcome, AccountRecord, reduce_account_quota};
use crate::error_codes;
use crate::providers::chatgpt::{ModelDiscoveryFailure, OAuthClientKind, QuotaRefreshOutcome};
use crate::quota::{QuotaRefreshFailure, QuotaRefreshResult, QuotaSnapshot, Subscription};

pub enum SubscriptionObservation {
    Timestamped(Subscription),
    Partial(Subscription),
}

impl From<Subscription> for SubscriptionObservation {
    fn from(subscription: Subscription) -> Self {
        Self::Timestamped(subscription)
    }
}

/// Apply discovery to the latest record. Pass a baseline only when this read
/// may initialize it. An explicitly empty SIWC catalog withdraws visible models.
pub fn apply_model_catalog_read(
    account: &mut AccountRecord,
    discovered_models: &mut Option<Vec<String>>,
    baseline: Option<&mut Vec<String>>,
    client_kind: OAuthClientKind,
    read: Result<Vec<String>, ModelDiscoveryFailure>,
) {
    let models = match read {
        Ok(models) => models,
        Err(error) => {
            account.apply_model_discovery_failure(error.code.management_code(), error.retryable);
            return;
        }
    };
    let confirmed_empty = models.is_empty() && client_kind == OAuthClientKind::Siwc;
    let models = crate::normalize_model_ids(models);
    if models.is_empty() && !confirmed_empty {
        return;
    }
    if let Some(baseline) = baseline.filter(|baseline| baseline.is_empty()) {
        baseline.clone_from(&models);
    }
    *discovered_models = Some(models);
    account.recover_model_discovery();
}

/// Apply a read with no independent subscription observation on failure.
pub fn apply_quota_result(
    account: &mut AccountRecord,
    result: Result<QuotaRefreshResult, QuotaRefreshFailure>,
    started_at_ms: u64,
) -> AccountQuotaOutcome {
    let reduce = |result| {
        reduce_account_quota(
            &account.quota,
            &account.subscription,
            account.health,
            account.last_error_code.as_deref(),
            result,
            started_at_ms,
        )
    };
    let update = reduce(result).unwrap_or_else(|_| {
        reduce(Err(QuotaRefreshFailure::new(
            error_codes::QUOTA_INVALID_RESPONSE,
            false,
        )))
        .expect("quota failure reduction does not normalize provider data")
    });
    account.quota = update.quota;
    account.subscription = update.subscription;
    account.health = update.health;
    let verification = update.last_error_code.as_deref()
        == Some(error_codes::UPSTREAM_ACCOUNT_VERIFICATION_REQUIRED);
    account.last_error_code = update.last_error_code;
    if verification {
        if let Some(url) = update.validation_url {
            account.validation_url = Some(url);
        }
    } else {
        account.validation_url = None;
    }
    update.outcome
}

pub fn apply_quota_outcome(
    account: &mut AccountRecord,
    outcome: QuotaRefreshOutcome,
    started_at_ms: u64,
) -> AccountQuotaOutcome {
    let result = match outcome {
        QuotaRefreshOutcome::Updated(quota_data) => Ok(*quota_data),
        QuotaRefreshOutcome::Failed {
            failure,
            subscription,
        } => {
            account.subscription = subscription;
            Err(failure)
        }
    };
    apply_quota_result(account, result, started_at_ms)
}

/// Reset timer drift alone is not newer usage. Balances and limit evidence are.
pub fn quota_is_newer(current: &QuotaSnapshot, initial: &QuotaSnapshot) -> bool {
    let remaining = |window: &Option<crate::quota::QuotaWindow>| {
        window.as_ref().and_then(|w| w.available_basis_points)
    };
    remaining(&current.primary) != remaining(&initial.primary)
        || remaining(&current.secondary) != remaining(&initial.secondary)
        || current.limit_reached != initial.limit_reached
        || current.reset_credits_available != initial.reset_credits_available
        || current.available_credits_micro_units != initial.available_credits_micro_units
        || current.provider_credits_available != initial.provider_credits_available
        || current.provider_credits_unlimited != initial.provider_credits_unlimited
        || current.provider_credits_observed_at_ms != initial.provider_credits_observed_at_ms
        || current.direct_balance_micro_usd != initial.direct_balance_micro_usd
        || !current
            .supplemental
            .iter()
            .map(|w| (&w.id, w.window.available_basis_points))
            .eq(initial
                .supplemental
                .iter()
                .map(|w| (&w.id, w.window.available_basis_points)))
}

/// Apply a fenced read to a working copy of the latest stored account.
pub fn apply_quota_read(
    account: &mut AccountRecord,
    initial: &AccountRecord,
    latest: &AccountRecord,
    quota: QuotaRefreshOutcome,
    subscription: impl Into<SubscriptionObservation>,
    started_at_ms: u64,
) -> AccountQuotaOutcome {
    let (subscription, partial) = match subscription.into() {
        SubscriptionObservation::Timestamped(subscription) => (subscription, false),
        SubscriptionObservation::Partial(subscription) => (subscription, true),
    };
    let observed = match &quota {
        QuotaRefreshOutcome::Updated(result) => result
            .quota
            .subscription
            .clone()
            .map(Subscription::normalize),
        QuotaRefreshOutcome::Failed { subscription, .. } => Some(subscription.clone()),
    };
    let subscription = observed
        .filter(|observed| {
            !partial
                && (observed.updated_at_ms > subscription.updated_at_ms
                    || (observed.updated_at_ms == subscription.updated_at_ms
                        && (observed.active_until_ms.is_some()
                            || subscription.active_until_ms.is_none()
                            || crate::quota::subscription_plan_changed(
                                subscription.plan_type.as_deref(),
                                observed.plan_type.as_deref(),
                            ))))
        })
        .unwrap_or(subscription);
    let applied = if quota_is_newer(&latest.quota, &initial.quota) {
        let credits_updated = match quota {
            QuotaRefreshOutcome::Updated(result) => result
                .quota
                .normalize(&latest.quota)
                .is_ok_and(|(snapshot, _)| account.quota.merge_provider_credits(&snapshot)),
            QuotaRefreshOutcome::Failed { .. } => false,
        };
        if credits_updated {
            AccountQuotaOutcome::Updated {
                transitions: Vec::new(),
                exhaustion_transitions: Vec::new(),
            }
        } else {
            AccountQuotaOutcome::Skipped
        }
    } else {
        apply_quota_outcome(account, quota, started_at_ms)
    };
    account.subscription = if latest.subscription != initial.subscription
        || (!partial
            && (subscription.updated_at_ms.is_none()
                || subscription.updated_at_ms < initial.subscription.updated_at_ms))
    {
        latest.subscription.clone()
    } else {
        subscription
    };
    applied
}

pub fn preserve_newer_account_state(
    account: &mut AccountRecord,
    before_refresh: &AccountRecord,
    latest: &AccountRecord,
) {
    if latest.auth_state != before_refresh.auth_state {
        account.auth_state = latest.auth_state;
    }
    if latest.health != before_refresh.health {
        account.health = latest.health;
    }
    if latest.last_error_code != before_refresh.last_error_code {
        account.last_error_code = latest.last_error_code.clone();
    }
    if latest.validation_url != before_refresh.validation_url {
        account.validation_url = latest.validation_url.clone();
    }
}
