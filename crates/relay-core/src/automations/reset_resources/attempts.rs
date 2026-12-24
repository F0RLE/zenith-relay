use super::{fresh_weekly_observation, weekly_reset_window_is_full};
use crate::accounts::AccountRouteScope;
use crate::quota::{FULL_QUOTA_BASIS_POINTS, QuotaSnapshot, QuotaWindow};
use std::collections::BTreeMap;

const PREFIX: &str = "weekly-threshold:";
const PENDING: &str = ":pending";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ThresholdAttempt {
    Pending,
    ProtectedUntil(u64),
}

impl ThresholdAttempt {
    fn parse(marker: &str) -> Option<Self> {
        let deadline = marker.strip_prefix(PREFIX)?;
        if marker.ends_with(PENDING) {
            return Some(Self::Pending);
        }
        deadline
            .split(':')
            .next()?
            .parse()
            .ok()
            .map(Self::ProtectedUntil)
    }
}

pub fn threshold_pending_marker(reset_at_ms: u64) -> String {
    format!("{PREFIX}{reset_at_ms}{PENDING}")
}

/// Resolve a pending marker using the original reader's fresh observation.
/// A later weekly window can retire the fence without confirming the old POST.
pub fn resolve_threshold_redemption(
    marker: &str,
    quota: &QuotaSnapshot,
    now_ms: u64,
) -> Option<String> {
    let settled = marker.strip_suffix(PENDING)?;
    let old_reset = settled
        .strip_prefix(PREFIX)?
        .split(':')
        .next()?
        .parse()
        .ok()?;
    let window = fresh_weekly_observation(quota, now_ms)?;
    (weekly_reset_window_is_full(window) || proves_next_week(window, old_reset, now_ms))
        .then(|| settled.to_owned())
}

fn proves_next_week(window: &QuotaWindow, old_reset: u64, now_ms: u64) -> bool {
    window
        .available_basis_points
        .is_some_and(|remaining| remaining < FULL_QUOTA_BASIS_POINTS)
        && window.explicitly_full != Some(true)
        && window.reset_at_ms.is_some_and(|reset| reset > now_ms)
        && window.running_window_starts_at_or_after(old_reset)
}

fn linked_attempts<'a>(
    scope: AccountRouteScope<'a>,
    fingerprints: &'a BTreeMap<String, String>,
) -> impl Iterator<Item = ThresholdAttempt> + 'a {
    scope.connection_ids().filter_map(|id| {
        fingerprints
            .get(id)
            .and_then(|marker| ThresholdAttempt::parse(marker))
    })
}

pub fn has_pending_redemption(
    scope: AccountRouteScope<'_>,
    fingerprints: &BTreeMap<String, String>,
) -> bool {
    linked_attempts(scope, fingerprints).any(|attempt| attempt == ThresholdAttempt::Pending)
}

pub fn already_attempted(
    scope: AccountRouteScope<'_>,
    fingerprints: &BTreeMap<String, String>,
    now_ms: u64,
) -> bool {
    linked_attempts(scope, fingerprints).any(|attempt| match attempt {
        ThresholdAttempt::Pending => true,
        ThresholdAttempt::ProtectedUntil(reset_at_ms) => reset_at_ms > now_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::super::WEEKLY_WINDOW_MINUTES;
    use super::*;
    use crate::accounts::AccountRouteGroup;
    use crate::quota::{QuotaErrorState, QuotaWindowInput, QuotaWindowKind, ResetTime};

    const WEEK_MS: u64 = WEEKLY_WINDOW_MINUTES as u64 * 60_000;

    fn weekly_reading(
        remaining_percent: Option<f64>,
        reset_at_ms: Option<u64>,
        observed_at_ms: u64,
    ) -> QuotaSnapshot {
        QuotaSnapshot {
            secondary: Some(
                QuotaWindow::normalize(
                    QuotaWindowInput {
                        kind: QuotaWindowKind::Secondary,
                        available_percent: remaining_percent,
                        explicitly_full: None,
                        reset: reset_at_ms.map(ResetTime::AbsoluteUnixMilliseconds),
                        window_minutes: Some(WEEKLY_WINDOW_MINUTES),
                        provider_cycle_id: None,
                        observed_at_ms,
                    },
                    None,
                )
                .unwrap(),
            ),
            ..QuotaSnapshot::default()
        }
    }

    #[test]
    fn confirmation_preserves_threshold_cycle_and_ignores_reserve_markers() {
        let marker = threshold_pending_marker(250);
        let quota = weekly_reading(Some(100.0), None, 100);
        assert_eq!(marker, "weekly-threshold:250:pending");
        let settled = resolve_threshold_redemption(&marker, &quota, 100).unwrap();
        assert_eq!(settled, "weekly-threshold:250");
        assert!(resolve_threshold_redemption(&settled, &quota, 100).is_none());
        assert!(resolve_threshold_redemption("provider-cycle:pending", &quota, 100).is_none());
        assert!(
            resolve_threshold_redemption("weekly-threshold:bad:pending", &quota, 100).is_none()
        );
    }

    #[test]
    fn only_a_disjoint_running_week_resolves_a_partial_observation() {
        let old_reset = 2 * WEEK_MS;
        let now = old_reset + 60_000;
        let marker = threshold_pending_marker(old_reset);
        for (remaining, current_reset, observed, resolves) in [
            (Some(99.99), Some(old_reset + 1_000_000), now, false),
            (Some(99.99), Some(old_reset + WEEK_MS - 1), now, false),
            (Some(99.99), Some(old_reset + WEEK_MS), old_reset - 1, false),
            (Some(99.99), Some(now + WEEK_MS + 1), now, false),
            (Some(99.99), None, now, false),
            (Some(99.99), Some(now), now, false),
            (None, Some(old_reset + WEEK_MS), now, false),
            (Some(0.0), Some(old_reset + WEEK_MS), now, true),
            (Some(99.99), Some(now + WEEK_MS), now, true),
        ] {
            let quota = weekly_reading(remaining, current_reset, observed);
            assert_eq!(
                resolve_threshold_redemption(&marker, &quota, now),
                resolves.then(|| format!("weekly-threshold:{old_reset}")),
                "{remaining:?} {current_reset:?} observed at {observed}"
            );
        }
    }

    #[test]
    fn next_week_resolution_requires_current_unambiguous_weekly_counters() {
        let old_reset = 2 * WEEK_MS;
        let now = old_reset + 60_000;
        let marker = threshold_pending_marker(old_reset);
        let quota = weekly_reading(Some(25.0), Some(old_reset + WEEK_MS), now);
        assert!(
            resolve_threshold_redemption(
                &marker,
                &quota,
                now + crate::scheduler::QUOTA_STALE_AFTER_MS + 1
            )
            .is_none()
        );
        assert!(resolve_threshold_redemption(&marker, &quota, now - 1).is_none());
        let mut failed_read = quota.clone();
        failed_read.error = Some(QuotaErrorState::new("quota_timeout", now));
        assert!(resolve_threshold_redemption(&marker, &failed_read, now).is_none());
        let mut short_window = quota.clone();
        short_window.secondary.as_mut().unwrap().window_minutes = Some(300);
        assert!(resolve_threshold_redemption(&marker, &short_window, now).is_none());
        let mut conflicting_read = quota;
        conflicting_read.secondary.as_mut().unwrap().explicitly_full = Some(true);
        assert!(resolve_threshold_redemption(&marker, &conflicting_read, now).is_none());
    }

    #[test]
    fn uncertain_attempts_follow_the_linked_group_not_the_current_selection() {
        let mut groups = [AccountRouteGroup {
            account_ids: vec!["native".into(), "selected".into()],
            selected_account_id: "selected".into(),
            notes_account_id: None,
        }];
        let mut fingerprints = BTreeMap::from([
            ("native".into(), "weekly-threshold:250:pending".into()),
            ("unrelated".into(), "weekly-threshold:999:pending".into()),
        ]);
        let selected = AccountRouteScope::resolve(&groups, "selected");
        assert!(has_pending_redemption(selected, &fingerprints));
        assert!(already_attempted(selected, &fingerprints, 300));
        groups[0].selected_account_id = "native".into();

        fingerprints.insert("native".into(), "weekly-threshold:250".into());
        let linked = AccountRouteScope::resolve(&groups, "selected");
        assert!(!has_pending_redemption(linked, &fingerprints));
        assert!(already_attempted(linked, &fingerprints, 249));
        assert!(!already_attempted(linked, &fingerprints, 250));
        assert!(has_pending_redemption(
            AccountRouteScope::resolve(&groups, "unrelated"),
            &fingerprints
        ));
    }
}
