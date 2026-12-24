use crate::quota::QuotaSnapshot;
use serde::{Deserialize, Serialize};

pub const QUOTA_STALE_AFTER_MS: u64 = 20 * 60 * 1_000;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "state", content = "remaining")]
pub enum CandidateQuota {
    #[default]
    Unknown,
    Available(u64),
    /// No positive provider quota window is available, but the provider has
    /// explicitly confirmed that its separate credit ledger can still serve.
    CreditFallback,
    Exhausted,
    Stale,
}

impl CandidateQuota {
    pub fn from_snapshot(quota: &QuotaSnapshot, now_ms: u64, stale_after_ms: u64) -> Self {
        // A proven limit is terminal unless fresh provider credits explicitly
        // say the account can spend beyond the exhausted rate-limit window.
        let fresh_credits = quota.has_fresh_provider_credits(now_ms, stale_after_ms);
        let fallback = |otherwise| {
            if fresh_credits {
                Self::CreditFallback
            } else {
                otherwise
            }
        };
        if quota.limit_reached {
            return fallback(Self::Exhausted);
        }
        // A single observed zero is sufficient to stop ordinary dispatch.
        // A positive aggregate needs every reported remainder, not just the
        // oldest clock (which can also mask a sibling dated in the future).
        let fresh = |at| crate::quota::observation_is_fresh(Some(at), now_ms, stale_after_ms);
        let mut stale = false;
        for window in quota.standard_windows() {
            if window.available_basis_points.is_none() {
                continue;
            }
            if !fresh(window.observed_at_ms) {
                stale = true;
            } else if window.is_exhausted() {
                return fallback(Self::Exhausted);
            }
        }
        if stale {
            return fallback(Self::Stale);
        }
        // Keep percentage quota separate from provider credits. A credit-only
        // account remains schedulable, but must not look like it has one basis
        // point of actual quota when automatic routing ranks candidates.
        match quota.standard_remaining_basis_points() {
            Some(remaining) => Self::Available(u64::from(remaining)),
            None if quota.updated_at_ms.is_some_and(|at| !fresh(at)) => fallback(Self::Stale),
            None => fallback(Self::Unknown),
        }
    }

    pub(crate) fn is_eligible(self) -> bool {
        matches!(
            self,
            Self::Unknown | Self::Stale | Self::Available(1..) | Self::CreditFallback
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exhaustion_and_credits_use_their_own_clocks_in_either_window() {
        use crate::quota::{QuotaWindow, QuotaWindowKind};
        let window = |kind, remaining, observed_at_ms| QuotaWindow {
            kind,
            provider_cycle_id: None,
            window_start_ms: None,
            available_basis_points: Some(remaining),
            explicitly_full: None,
            reset_at_ms: Some(2_000),
            window_minutes: None,
            observed_at_ms,
            full_transition_fingerprint: None,
            exhaustion_transition_fingerprint: None,
        };
        for reverse in [false, true] {
            for invalid_at in [1, 1_001] {
                for (fresh, invalid, expected) in [
                    (0, 6_000, CandidateQuota::Exhausted),
                    (0, 0, CandidateQuota::Exhausted),
                    (6_000, 0, CandidateQuota::Stale),
                    (6_000, 4_000, CandidateQuota::Stale),
                ] {
                    let mut readings = [(fresh, 1_000), (invalid, invalid_at)];
                    if reverse {
                        readings.reverse();
                    }
                    let [(a, at), (b, bt)] = readings;
                    let mut quota = QuotaSnapshot {
                        primary: Some(window(QuotaWindowKind::Primary, a, at)),
                        secondary: Some(window(QuotaWindowKind::Secondary, b, bt)),
                        provider_credits_available: true,
                        provider_credits_observed_at_ms: Some(invalid_at),
                        available_credits_micro_units: Some(5_000_000),
                        updated_at_ms: Some(1_000),
                        ..Default::default()
                    };
                    assert_eq!(CandidateQuota::from_snapshot(&quota, 1_000, 100), expected);
                    quota.provider_credits_observed_at_ms = Some(1_000);
                    assert_eq!(
                        CandidateQuota::from_snapshot(&quota, 1_000, 100),
                        CandidateQuota::CreditFallback
                    );
                }
            }
        }
    }

    #[test]
    fn unavailable_provider_ledger_cannot_rank_as_spendable_capacity() {
        for available in [false, true] {
            for unlimited in [false, true] {
                let snapshot = QuotaSnapshot {
                    provider_credits_available: available,
                    provider_credits_unlimited: unlimited,
                    available_credits_micro_units: Some(100_000_000),
                    provider_credits_observed_at_ms: Some(100),
                    updated_at_ms: Some(100),
                    ..Default::default()
                };
                let state =
                    crate::CandidateQuotaState::from_snapshot(&snapshot, 100, QUOTA_STALE_AFTER_MS);
                assert_eq!(
                    state.provider_credits_micro_units,
                    available.then_some(100_000_000)
                );
                assert_eq!(state.provider_credits_unlimited, available && unlimited);
                assert_eq!(
                    state.quota,
                    if available {
                        CandidateQuota::CreditFallback
                    } else {
                        CandidateQuota::Unknown
                    }
                );
                assert_eq!(snapshot.available_credits_micro_units, Some(100_000_000));
            }
        }
    }

    #[test]
    fn undated_or_future_credits_cannot_supply_fresh_capacity() {
        for updated_at_ms in [None, Some(2_000)] {
            let quota = QuotaSnapshot {
                provider_credits_available: true,
                available_credits_micro_units: Some(500_000_000),
                provider_credits_observed_at_ms: updated_at_ms,
                updated_at_ms,
                ..Default::default()
            };
            assert_ne!(
                CandidateQuota::from_snapshot(&quota, 1_000, QUOTA_STALE_AFTER_MS),
                CandidateQuota::CreditFallback
            );
            let exhausted = QuotaSnapshot {
                limit_reached: true,
                ..quota
            };
            assert_eq!(
                CandidateQuota::from_snapshot(&exhausted, 1_000, QUOTA_STALE_AFTER_MS),
                CandidateQuota::Exhausted
            );
        }
    }

    #[test]
    fn explicit_provider_limit_stays_exhausted_even_when_the_snapshot_is_stale() {
        let quota = QuotaSnapshot {
            limit_reached: true,
            updated_at_ms: Some(1),
            ..Default::default()
        };

        assert_eq!(
            CandidateQuota::from_snapshot(&quota, 10_000, 1),
            CandidateQuota::Exhausted
        );
    }

    #[test]
    fn stale_provider_credit_observation_cannot_override_a_proven_limit() {
        let quota = QuotaSnapshot {
            limit_reached: true,
            provider_credits_available: true,
            available_credits_micro_units: Some(500_000_000),
            provider_credits_observed_at_ms: Some(1),
            updated_at_ms: Some(1),
            ..Default::default()
        };

        assert_eq!(
            CandidateQuota::from_snapshot(&quota, 10_000, 1),
            CandidateQuota::Exhausted
        );
    }

    #[test]
    fn fresh_provider_credits_keep_zero_window_account_schedulable_without_inventing_quota() {
        let quota = QuotaSnapshot {
            primary: Some(crate::quota::QuotaWindow {
                kind: crate::quota::QuotaWindowKind::Primary,
                provider_cycle_id: None,
                window_start_ms: None,
                available_basis_points: Some(0),
                explicitly_full: Some(true),
                reset_at_ms: Some(2_000),
                window_minutes: Some(300),
                observed_at_ms: 1_000,
                full_transition_fingerprint: None,
                exhaustion_transition_fingerprint: None,
            }),
            limit_reached: true,
            provider_credits_available: true,
            provider_credits_observed_at_ms: Some(1_000),
            updated_at_ms: Some(1_000),
            ..Default::default()
        };

        assert_eq!(
            CandidateQuota::from_snapshot(&quota, 1_001, QUOTA_STALE_AFTER_MS),
            CandidateQuota::CreditFallback
        );
    }

    #[test]
    fn fresh_provider_credits_without_a_window_use_the_credit_fallback_state() {
        let quota = QuotaSnapshot {
            provider_credits_available: true,
            available_credits_micro_units: Some(250_000_000),
            provider_credits_observed_at_ms: Some(1_000),
            updated_at_ms: Some(1_000),
            ..Default::default()
        };

        assert_eq!(
            CandidateQuota::from_snapshot(&quota, 1_001, QUOTA_STALE_AFTER_MS),
            CandidateQuota::CreditFallback
        );
    }

    #[test]
    fn provider_credits_do_not_hide_remaining_percentage_quota() {
        let quota = QuotaSnapshot {
            primary: Some(crate::quota::QuotaWindow {
                kind: crate::quota::QuotaWindowKind::Primary,
                provider_cycle_id: None,
                window_start_ms: None,
                available_basis_points: Some(4_200),
                explicitly_full: None,
                reset_at_ms: Some(2_000),
                window_minutes: Some(43_200),
                observed_at_ms: 1_000,
                full_transition_fingerprint: None,
                exhaustion_transition_fingerprint: None,
            }),
            provider_credits_available: true,
            available_credits_micro_units: Some(250_000_000),
            provider_credits_observed_at_ms: Some(1_000),
            updated_at_ms: Some(1_000),
            ..Default::default()
        };

        assert_eq!(
            CandidateQuota::from_snapshot(&quota, 1_001, QUOTA_STALE_AFTER_MS),
            CandidateQuota::Available(4_200)
        );
    }

    #[test]
    fn stale_provider_credits_are_not_used_for_scheduling() {
        let quota = QuotaSnapshot {
            provider_credits_available: true,
            updated_at_ms: Some(1),
            ..Default::default()
        };

        assert_eq!(
            CandidateQuota::from_snapshot(&quota, 10_000, 1),
            CandidateQuota::Stale
        );
    }

    #[test]
    fn quota_uses_the_lowest_remaining_and_oldest_observation() {
        let window = |kind, remaining, observed_at_ms| crate::quota::QuotaWindow {
            kind,
            provider_cycle_id: None,
            window_start_ms: None,
            available_basis_points: Some(remaining),
            explicitly_full: None,
            reset_at_ms: None,
            window_minutes: None,
            observed_at_ms,
            full_transition_fingerprint: None,
            exhaustion_transition_fingerprint: None,
        };
        let mut quota = QuotaSnapshot {
            primary: Some(window(crate::quota::QuotaWindowKind::Primary, 8_000, 1_000)),
            secondary: Some(window(crate::quota::QuotaWindowKind::Secondary, 2_000, 990)),
            updated_at_ms: Some(1_000),
            ..Default::default()
        };
        assert_eq!(
            CandidateQuota::from_snapshot(&quota, 1_000, 10),
            CandidateQuota::Available(2_000)
        );
        assert_eq!(
            CandidateQuota::from_snapshot(&quota, 1_001, 10),
            CandidateQuota::Stale
        );
        quota.provider_credits_available = true;
        quota.provider_credits_observed_at_ms = Some(1_000);
        assert_eq!(
            CandidateQuota::from_snapshot(&quota, 1_001, 10),
            CandidateQuota::CreditFallback
        );
    }
}
