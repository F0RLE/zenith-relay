//! Optional reset capabilities are distinct from ordinary quota and admission.
use super::{WakeTask, WakeTrigger};
use crate::accounts::{AccountRecord, AccountRouteScope, management::ManagedAccount};
use crate::quota::{
    FULL_QUOTA_BASIS_POINTS, QuotaSnapshot, QuotaSpendDeadline, QuotaSpendResets, QuotaWindow,
    QuotaWindowKind, observation_is_fresh,
};
use std::collections::BTreeMap;

mod attempts;
mod members;
pub use attempts::{
    already_attempted, has_pending_redemption, resolve_threshold_redemption,
    threshold_pending_marker,
};
use members::pool_member_eligible;
pub use members::{ResetScope, ResetTarget, reset_member, reset_targets};

const WEEKLY_WINDOW_MINUTES: u32 = 7 * 24 * 60;

pub trait ResetAccountView {
    fn record(&self) -> &AccountRecord;
    fn recovering(&self) -> bool;
}

impl<A: ManagedAccount> ResetAccountView for A {
    fn record(&self) -> &AccountRecord {
        self.account()
    }
    fn recovering(&self) -> bool {
        self.requires_recovery()
    }
}

impl ResetAccountView for AccountRecord {
    fn record(&self) -> &AccountRecord {
        self
    }
    fn recovering(&self) -> bool {
        self.auth_state.requires_fresh_login()
    }
}

pub fn rule_matches<A: ResetAccountView>(task: &WakeTask, reader: &A, selected: &A) -> bool {
    task.enabled
        && task.trigger == WakeTrigger::Weekly
        && (task.account_selector.matches(reader.record())
            || task.account_selector.matches(selected.record()))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WeeklyResetMode {
    Reserve,
    Threshold,
}

pub fn weekly_reset_mode<A: ResetAccountView>(
    tasks: &[WakeTask],
    reader: &A,
    selected: &A,
) -> Option<WeeklyResetMode> {
    let mut mode = None;
    for task in tasks
        .iter()
        .filter(|task| rule_matches(task, reader, selected))
    {
        if task.weekly_reset_remaining_basis_points.is_some() {
            return Some(WeeklyResetMode::Threshold);
        }
        mode = Some(WeeklyResetMode::Reserve);
    }
    mode
}

/// Attach the elected reader's fresh reset inventory to an existing member deadline.
/// Adapters resolve the selected member's runtime key separately from its account ID.
pub fn apply_reset_budgets<'a, A: ResetAccountView + 'a, K: AsRef<str>>(
    deadlines: &mut BTreeMap<String, QuotaSpendDeadline>,
    targets: impl IntoIterator<Item = ResetTarget<'a, A>>,
    tasks: &[WakeTask],
    now_ms: u64,
    mut deadline_key: impl FnMut(&'a A) -> Option<K>,
) {
    for ResetTarget { reader, selected } in targets {
        if tasks
            .iter()
            .any(|task| rule_matches(task, reader, selected))
            && let Some(key) = deadline_key(selected)
            && let Some(deadline) = deadlines.get_mut(key.as_ref())
        {
            deadline.reset_credits = QuotaSpendResets::from_snapshot(
                &reader.record().quota,
                now_ms,
                crate::scheduler::QUOTA_STALE_AFTER_MS,
            );
        }
    }
}

fn weekly_window(quota: &QuotaSnapshot) -> Option<&QuotaWindow> {
    quota.secondary.as_ref().filter(|window| {
        window.kind == QuotaWindowKind::Secondary
            && window.window_minutes == Some(WEEKLY_WINDOW_MINUTES)
    })
}

pub fn weekly_reset_window(quota: &QuotaSnapshot, now_ms: u64) -> Option<&QuotaWindow> {
    weekly_window(quota).filter(|window| window.reset_at_ms.is_some_and(|reset| reset > now_ms))
}

/// A recovered weekly window can be idle until its countdown starts.
pub fn fresh_weekly_observation(quota: &QuotaSnapshot, now_ms: u64) -> Option<&QuotaWindow> {
    weekly_window(quota).filter(|window| {
        quota.error.is_none()
            && observation_is_fresh(
                Some(window.observed_at_ms),
                now_ms,
                crate::scheduler::QUOTA_STALE_AFTER_MS,
            )
    })
}

pub fn fresh_weekly_reset_window(quota: &QuotaSnapshot, now_ms: u64) -> Option<&QuotaWindow> {
    fresh_weekly_observation(quota, now_ms)
        .filter(|window| window.reset_at_ms.is_some_and(|reset| reset > now_ms))
}

pub fn weekly_reset_window_is_exhausted(window: &QuotaWindow) -> bool {
    window.is_exhausted() && window.explicitly_full != Some(true)
}

/// Reset confirmation requires exactly 100%, not the ordinary wake threshold.
pub fn weekly_reset_window_is_full(window: &QuotaWindow) -> bool {
    window.available_basis_points == Some(FULL_QUOTA_BASIS_POINTS)
        && window.explicitly_full != Some(false)
}

pub fn threshold_window<'a, A: ResetAccountView>(
    reader: &'a A,
    selected: &A,
    tasks: &[WakeTask],
    updated: bool,
    now_ms: u64,
) -> Option<&'a QuotaWindow> {
    let account = reader.record();
    if !updated
        || reader.recovering()
        || !pool_member_eligible(selected)
        || account.subscription.is_expired_or_forbidden(now_ms)
        || account.quota.reset_credits_available == Some(0)
    {
        return None;
    }
    let window = fresh_weekly_reset_window(&account.quota, now_ms)?;
    let remaining = window.available_basis_points?;
    if remaining >= FULL_QUOTA_BASIS_POINTS || window.explicitly_full == Some(true) {
        return None;
    }
    tasks
        .iter()
        .any(|task| {
            rule_matches(task, reader, selected)
                && task
                    .weekly_reset_remaining_basis_points
                    .is_some_and(|threshold| {
                        threshold <= FULL_QUOTA_BASIS_POINTS && remaining <= threshold
                    })
        })
        .then_some(window)
}

pub fn has_pending_confirmation<A: ResetAccountView>(
    scope: AccountRouteScope<'_>,
    fingerprints: &BTreeMap<String, String>,
    accounts: &[A],
) -> bool {
    if has_pending_redemption(scope, fingerprints) {
        return true;
    }
    let mut pending_reserve = accounts.iter().filter_map(|record| {
        let account = record.record();
        (scope.contains(&account.id)
            && !record.recovering()
            && fingerprints.get(&account.id).is_some_and(|marker| {
                account.quota.standard_windows().any(|window| {
                    window.available_basis_points == Some(0)
                        && window.exhaustion_transition_fingerprint.as_ref() == Some(marker)
                })
            }))
        .then_some(account)
    });
    let Some(first) = pending_reserve.next() else {
        return false;
    };
    first.in_pool
        || pending_reserve.any(|account| account.in_pool)
        || matches!(scope, AccountRouteScope::Linked(group) if accounts.iter().any(|record| {
            record.record().id == group.selected_account_id && record.record().in_pool
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weekly_reset_requires_exact_counters_without_conflicting_fullness() {
        let mut window = QuotaWindow {
            kind: QuotaWindowKind::Secondary,
            provider_cycle_id: None,
            window_start_ms: None,
            available_basis_points: None,
            explicitly_full: None,
            reset_at_ms: None,
            window_minutes: Some(WEEKLY_WINDOW_MINUTES),
            observed_at_ms: 1,
            full_transition_fingerprint: None,
            exhaustion_transition_fingerprint: None,
        };
        for (remaining, full, exhausted, recovered) in [
            (Some(0), None, true, false),
            (Some(0), Some(false), true, false),
            (Some(0), Some(true), false, false),
            (Some(9_999), Some(true), false, false),
            (Some(10_000), Some(false), false, false),
            (Some(10_000), Some(true), false, true),
            (Some(10_000), None, false, true),
            (None, Some(true), false, false),
        ] {
            window.available_basis_points = remaining;
            window.explicitly_full = full;
            assert_eq!(weekly_reset_window_is_exhausted(&window), exhausted);
            assert_eq!(weekly_reset_window_is_full(&window), recovered);
        }
    }
}
