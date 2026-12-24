use crate::quota::{QuotaSnapshot, QuotaWindow, QuotaWindowKind, reported_subscription_plan};
use serde::{Deserialize, Serialize};

const MIN_WEEKLY_WINDOW_MINUTES: u32 = 6 * 24 * 60;
const MAX_WEEKLY_WINDOW_MINUTES: u32 = 8 * 24 * 60;
pub const WEEKLY_CAPACITY_MAX_AGE_MS: u64 = 72 * 60 * 60 * 1_000;
pub const WEEKLY_CAPACITY_MIN_CONSUMED_BP: u16 = 500;

fn has_weekly_capacity_duration(window: &QuotaWindow) -> bool {
    window.window_minutes.is_some_and(|minutes| {
        (MIN_WEEKLY_WINDOW_MINUTES..=MAX_WEEKLY_WINDOW_MINUTES).contains(&minutes)
    })
}

pub fn weekly_capacity_source_is_usable(plan: &str, window: &QuotaWindow, now_ms: u64) -> bool {
    reported_subscription_plan(plan).is_some()
        && has_weekly_capacity_duration(window)
        && window.available_basis_points.is_some_and(|bp| bp <= 10_000)
        && window
            .window_start_ms
            .is_some_and(|start| start <= window.observed_at_ms)
        && window.reset_at_ms.is_some_and(|reset| reset > now_ms)
        && now_ms
            .checked_sub(window.observed_at_ms)
            .is_some_and(|age| age < WEEKLY_CAPACITY_MAX_AGE_MS)
}

/// Attribute linked usage only when the known native workspace keys agree.
pub fn linked_weekly_ledger<K: Eq>(mut native_keys: impl Iterator<Item = K>) -> Option<K> {
    let first = native_keys.next()?;
    native_keys.all(|key| key == first).then_some(first)
}

pub fn same_weekly_capacity_cycle(previous: &QuotaWindow, next: &QuotaWindow) -> bool {
    previous.kind == next.kind
        && previous.window_minutes == next.window_minutes
        && previous.provider_cycle_id == next.provider_cycle_id
        && next.window_start_ms.is_some_and(|start| {
            start < previous.reset_at_ms.unwrap_or(u64::MAX)
                && start.abs_diff(previous.window_start_ms.unwrap_or_default()) <= 120_000
        })
        && previous
            .reset_at_ms
            .unwrap_or_default()
            .abs_diff(next.reset_at_ms.unwrap_or_default())
            <= 120_000
        && next.available_basis_points <= previous.available_basis_points
}

pub fn settled_weekly_consumption(remaining: u16, from_ms: u64, next: &QuotaWindow) -> Option<u16> {
    let consumed = remaining.checked_sub(next.available_basis_points?)?;
    (consumed >= WEEKLY_CAPACITY_MIN_CONSUMED_BP
        && next.observed_at_ms.checked_sub(from_ms)? >= 60_000)
        .then_some(consumed)
}

pub fn weekly_capacity_micro_usd(
    interval_micro_usd: u64,
    consumed_basis_points: u16,
) -> Option<u64> {
    if !(WEEKLY_CAPACITY_MIN_CONSUMED_BP..=10_000).contains(&consumed_basis_points) {
        return None;
    }
    let capacity = u128::from(interval_micro_usd) * 10_000 / u128::from(consumed_basis_points);
    (capacity > 0 && capacity <= 9_007_199_254_740_991).then_some(capacity as u64)
}

/// Display-only weekly forecast using the median of observed subscription
/// samples, not a selected workload or the midpoint of diagnostic bounds.
/// The ledger's subscription window can come from another linked connection;
/// an SIWC application ceiling is never substituted for the subscription.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWindowUsage {
    pub ledger_key: String,
    pub kind: QuotaWindowKind,
    pub window_start_ms: u64,
    pub observed_at_ms: u64,
    pub window_minutes: u32,
    pub reset_at_ms: u64,
    pub available_basis_points: u16,
    pub calibration: WeeklyValueCalibration,
}

impl QuotaWindowUsage {
    pub fn from_window(
        ledger_key: &str,
        window: &QuotaWindow,
        calibration: &WeeklyValueCalibration,
    ) -> Option<Self> {
        Some(Self {
            ledger_key: ledger_key.to_owned(),
            kind: window.kind,
            window_start_ms: window.window_start_ms?,
            observed_at_ms: window.observed_at_ms,
            window_minutes: window.window_minutes?,
            reset_at_ms: window.reset_at_ms?,
            available_basis_points: window.available_basis_points?,
            calibration: calibration.clone(),
        })
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WeeklyValueCalibration {
    pub profile_id: String,
    pub workload: String,
    pub cache_band: Option<u8>,
    pub output_band: Option<u8>,
    pub median_micro_usd: Option<u64>,
    pub low_micro_usd: u64,
    pub high_micro_usd: u64,
    pub account_count: usize,
    pub profile_count: usize,
    pub pricing_coverage_basis_points: u16,
    pub observed_at_ms: u64,
    pub valid_until_ms: u64,
}

/// Select the provider's weekly allowance, then require fresh evidence for it.
pub fn weekly_capacity_source<'a>(
    plan: &str,
    quota: &'a QuotaSnapshot,
    now_ms: u64,
) -> Option<&'a QuotaWindow> {
    if quota.error.is_some() {
        return None;
    }
    let window = quota
        .standard_windows()
        .filter(|window| {
            has_weekly_capacity_duration(window)
                && window.window_start_ms.is_some()
                && window.available_basis_points.is_some()
                && window.observed_at_ms >= window.window_start_ms.unwrap_or_default()
        })
        .max_by_key(|window| window.window_minutes.unwrap_or_default())?;
    weekly_capacity_source_is_usable(plan, window, now_ms).then_some(window)
}

#[cfg(test)]
mod quota_projection_tests {
    use super::*;

    fn window(kind: QuotaWindowKind, minutes: u32) -> QuotaWindow {
        QuotaWindow {
            kind,
            provider_cycle_id: None,
            window_start_ms: Some(1_000),
            available_basis_points: Some(5_000),
            explicitly_full: Some(false),
            reset_at_ms: Some(2_000),
            window_minutes: Some(minutes),
            observed_at_ms: 1_500,
            full_transition_fingerprint: None,
            exhaustion_transition_fingerprint: None,
        }
    }

    #[test]
    fn projection_uses_the_long_window_instead_of_the_burst_window() {
        let quota = QuotaSnapshot {
            primary: Some(window(QuotaWindowKind::Primary, 300)),
            secondary: Some(window(QuotaWindowKind::Secondary, 10_080)),
            ..Default::default()
        };

        assert_eq!(
            weekly_capacity_source("plus", &quota, 1_600).map(|window| window.kind),
            Some(QuotaWindowKind::Secondary)
        );
    }

    #[test]
    fn five_hour_reset_does_not_change_the_weekly_projection_window() {
        let mut quota = QuotaSnapshot {
            primary: Some(window(QuotaWindowKind::Primary, 300)),
            secondary: Some(window(QuotaWindowKind::Secondary, 10_080)),
            ..Default::default()
        };
        let before = weekly_capacity_source("plus", &quota, 1_600).cloned();
        let burst = quota.primary.as_mut().unwrap();
        burst.window_start_ms = Some(2_000);
        burst.reset_at_ms = Some(18_002_000);
        burst.available_basis_points = Some(10_000);
        burst.explicitly_full = Some(true);
        burst.observed_at_ms = 2_000;
        assert_eq!(
            weekly_capacity_source("plus", &quota, 1_600),
            before.as_ref()
        );
    }

    #[test]
    fn projection_is_absent_when_only_a_burst_window_exists() {
        let quota = QuotaSnapshot {
            primary: Some(window(QuotaWindowKind::Primary, 300)),
            ..Default::default()
        };

        assert!(weekly_capacity_source("plus", &quota, 1_600).is_none());
    }

    #[test]
    fn projection_does_not_substitute_a_monthly_window_for_the_weekly_window() {
        let quota = QuotaSnapshot {
            secondary: Some(window(QuotaWindowKind::Secondary, 30 * 24 * 60)),
            ..Default::default()
        };

        assert!(weekly_capacity_source("plus", &quota, 1_600).is_none());
    }

    #[test]
    fn projection_requires_a_known_plan_and_a_successful_current_week() {
        let mut quota = QuotaSnapshot {
            secondary: Some(window(QuotaWindowKind::Secondary, 10_080)),
            ..Default::default()
        };
        assert!(weekly_capacity_source("custom-plan", &quota, 1_600).is_some());
        assert!(weekly_capacity_source("Unknown", &quota, 1_600).is_none());
        assert!(weekly_capacity_source("plus", &quota, 1_499).is_none());
        assert!(weekly_capacity_source("plus", &quota, 2_000).is_none());
        quota.error = Some(crate::quota::QuotaErrorState::new("synthetic", 1_600));
        assert!(weekly_capacity_source("plus", &quota, 1_600).is_none());
    }

    #[test]
    fn projection_does_not_fall_back_when_the_selected_window_is_expired() {
        let mut expired = window(QuotaWindowKind::Secondary, 10_080);
        expired.reset_at_ms = Some(1_600);
        let quota = QuotaSnapshot {
            primary: Some(window(QuotaWindowKind::Primary, 6 * 24 * 60)),
            secondary: Some(expired),
            ..Default::default()
        };

        assert!(weekly_capacity_source_is_usable(
            "plus",
            quota.primary.as_ref().unwrap(),
            1_600
        ));
        assert!(weekly_capacity_source("plus", &quota, 1_600).is_none());
    }

    #[test]
    fn projection_distinguishes_zero_remaining_from_missing_quota() {
        let mut window = window(QuotaWindowKind::Primary, 10_080);
        let calibration = WeeklyValueCalibration {
            profile_id: "synthetic".into(),
            workload: "text".into(),
            cache_band: None,
            output_band: None,
            median_micro_usd: Some(100),
            low_micro_usd: 100,
            high_micro_usd: 100,
            account_count: 1,
            profile_count: 1,
            pricing_coverage_basis_points: 10_000,
            observed_at_ms: 1_500,
            valid_until_ms: 2_000,
        };
        window.available_basis_points = Some(0);
        assert_eq!(
            QuotaWindowUsage::from_window("ledger", &window, &calibration)
                .map(|projection| projection.available_basis_points),
            Some(0)
        );
        window.available_basis_points = None;
        assert!(QuotaWindowUsage::from_window("ledger", &window, &calibration).is_none());
    }

    #[test]
    fn linked_weekly_ledger_requires_at_least_one_native_key_and_no_conflict() {
        assert_eq!(linked_weekly_ledger(std::iter::empty::<u8>()), None);
        assert_eq!(linked_weekly_ledger([1].into_iter()), Some(1));
        assert_eq!(linked_weekly_ledger([1, 1].into_iter()), Some(1));
        assert_eq!(linked_weekly_ledger([1, 1, 2].into_iter()), None);
    }
}
