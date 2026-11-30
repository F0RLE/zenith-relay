use super::{QuotaWindow, QuotaWindowKind, SupplementalQuotaWindow};
use crate::{DefaultServiceTier, error::safe_error_code};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaErrorState {
    pub code: String,
    pub occurred_at_ms: u64,
}

impl QuotaErrorState {
    pub fn new(code: &str, occurred_at_ms: u64) -> Self {
        Self {
            code: safe_error_code(code),
            occurred_at_ms,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaSnapshot {
    pub primary: Option<QuotaWindow>,
    pub secondary: Option<QuotaWindow>,
    #[serde(default)]
    pub supplemental: Vec<SupplementalQuotaWindow>,
    #[serde(default)]
    pub limit_reached: bool,
    pub reset_credits_available: Option<u32>,
    /// Provider-reported credits, expressed in millionths of one credit.
    /// A fresh positive balance keeps an otherwise exhausted account eligible.
    pub available_credits_micro_units: Option<u64>,
    /// A fresh provider ledger explicitly confirmed that credits can still be
    /// spent. This is separate from reset credits and customer billing.
    #[serde(default)]
    pub provider_credits_available: bool,
    #[serde(default)]
    pub provider_credits_unlimited: bool,
    /// Only a complete provider ledger observation advances this clock.
    /// Window headers and reported exhaustion must not refresh old credits.
    #[serde(default)]
    pub provider_credits_observed_at_ms: Option<u64>,
    #[serde(default)]
    pub direct_balance_micro_usd: Option<u64>,
    pub updated_at_ms: Option<u64>,
    pub error: Option<QuotaErrorState>,
}

impl QuotaSnapshot {
    /// The primary and secondary windows, excluding supplemental limits.
    pub fn standard_windows(&self) -> impl Iterator<Item = &QuotaWindow> {
        self.primary.iter().chain(self.secondary.iter())
    }

    /// Whether a limit or remainder was reported for standard-speed requests.
    /// Zero is a reading; a reset timestamp alone is not.
    pub fn has_reported_base_quota(&self) -> bool {
        self.limit_reached
            || self
                .standard_windows()
                .any(|window| window.available_basis_points.is_some())
            || self.supplemental.iter().any(|item| {
                item.window.available_basis_points.is_some()
                    && !matches!(
                        item.service_tier,
                        Some(DefaultServiceTier::Fast | DefaultServiceTier::Ultrafast)
                    )
            })
    }

    pub(crate) fn standard_remaining_basis_points(&self) -> Option<u16> {
        self.standard_windows()
            .filter_map(|window| window.available_basis_points)
            .min()
    }

    pub fn has_usable_provider_credits(&self) -> bool {
        self.provider_credits_available
    }

    pub fn has_fresh_provider_credits(&self, now_ms: u64, stale_after_ms: u64) -> bool {
        self.has_usable_provider_credits()
            && crate::quota::observation_is_fresh(
                self.provider_credits_observed_at_ms,
                now_ms,
                stale_after_ms,
            )
    }

    /// The oldest known remainder bounds the freshness of the combined quota.
    /// A reset-only header is not a new observation of that remainder.
    pub fn quota_observed_at_ms(&self) -> Option<u64> {
        self.standard_windows()
            .filter(|window| window.available_basis_points.is_some())
            .map(|window| window.observed_at_ms)
            .min()
            .or(self.updated_at_ms)
    }

    /// Reconcile the ledger independently of newer passive window headers.
    /// Unknown/older ledgers cannot overwrite a later complete observation.
    pub fn merge_provider_credits(&mut self, incoming: &Self) -> bool {
        let Some(incoming_at_ms) = incoming.provider_credits_observed_at_ms else {
            return false;
        };
        if self
            .provider_credits_observed_at_ms
            .is_some_and(|current_at_ms| current_at_ms >= incoming_at_ms)
        {
            return false;
        }
        self.copy_provider_credits(incoming);
        true
    }

    fn copy_provider_credits(&mut self, incoming: &Self) {
        self.reset_credits_available = incoming.reset_credits_available;
        self.available_credits_micro_units = incoming.available_credits_micro_units;
        self.provider_credits_available = incoming.provider_credits_available;
        self.provider_credits_unlimited = incoming.provider_credits_unlimited;
        self.provider_credits_observed_at_ms = incoming.provider_credits_observed_at_ms;
    }

    /// Queued usage may carry newer windows with an older ledger. Reconcile
    /// each resource by its own clock instead of rolling the ledger back.
    pub fn merge_observation(&mut self, incoming: &Self) {
        self.merge_observation_with_preference(
            incoming,
            incoming.updated_at_ms.unwrap_or_default() >= self.updated_at_ms.unwrap_or_default(),
        );
    }

    /// Snapshot metadata and missing windows follow the caller's ordering policy.
    /// Present windows and complete ledgers retain their independent clocks;
    /// conflicting observations at the same resource timestamp keep current data.
    pub(crate) fn merge_observation_with_preference(
        &mut self,
        incoming: &Self,
        incoming_wins: bool,
    ) -> bool {
        let mut merged = if incoming_wins {
            incoming.clone()
        } else {
            self.clone()
        };
        for (current, incoming, target) in [
            (&self.primary, &incoming.primary, &mut merged.primary),
            (&self.secondary, &incoming.secondary, &mut merged.secondary),
        ] {
            if let (Some(current), Some(incoming)) = (current, incoming) {
                *target = Some(merge_window_observation(current, incoming, incoming_wins));
            }
        }
        for target in &mut merged.supplemental {
            let current = self
                .supplemental
                .iter()
                .find(|window| window.id == target.id);
            let incoming = incoming
                .supplemental
                .iter()
                .find(|window| window.id == target.id);
            if let (Some(current), Some(incoming)) = (current, incoming) {
                target.window =
                    merge_window_observation(&current.window, &incoming.window, incoming_wins);
            }
        }
        // Start with current ledger evidence, including equal-clock conflicts.
        // Legacy undated values still follow the preferred snapshot.
        if self.provider_credits_observed_at_ms.is_some() {
            merged.copy_provider_credits(self);
        }
        merged.merge_provider_credits(incoming);
        let changed = merged != *self;
        *self = merged;
        changed
    }

    pub fn window(&self, kind: QuotaWindowKind) -> Option<&QuotaWindow> {
        match kind {
            QuotaWindowKind::Primary => self.primary.as_ref(),
            QuotaWindowKind::Secondary => self.secondary.as_ref(),
        }
    }

    pub fn limiting_reset_at_ms(&self) -> Option<u64> {
        let mut exhausted = self
            .standard_windows()
            .filter(|window| window.available_basis_points == Some(0))
            .peekable();
        if exhausted.peek().is_some() {
            // Every exhausted window must reopen. An unknown reset must not
            // turn another window's deadline into a promised recovery time.
            return exhausted.try_fold(0_u64, |latest, window| {
                Some(latest.max(window.reset_at_ms?))
            });
        }
        self.standard_windows()
            .filter_map(|window| Some((window.available_basis_points?, window.reset_at_ms?)))
            .min_by_key(|(available, reset_at_ms)| (*available, *reset_at_ms))
            .map(|(_, reset_at_ms)| reset_at_ms)
    }

    /// Records that the provider reported the primary window exhausted without
    /// sending a snapshot. An already-open primary window is zeroed. Missing
    /// windows are not invented, and the secondary window is left alone so a
    /// false weekly zero cannot spend a reset credit.
    pub fn note_reported_window_exhaustion(&mut self, observed_at_ms: u64) -> bool {
        let Some(primary) = self.primary.as_mut() else {
            return false;
        };
        if observed_at_ms < primary.observed_at_ms
            || primary
                .available_basis_points
                .is_none_or(|available| available == 0)
        {
            return false;
        }
        primary.available_basis_points = Some(0);
        primary.explicitly_full = Some(false);
        primary.observed_at_ms = primary.observed_at_ms.max(observed_at_ms);
        self.updated_at_ms = Some(self.updated_at_ms.unwrap_or_default().max(observed_at_ms));
        true
    }
}

fn merge_window_observation(
    current: &QuotaWindow,
    incoming: &QuotaWindow,
    incoming_wins: bool,
) -> QuotaWindow {
    if incoming.observed_at_ms > current.observed_at_ms {
        return incoming.clone();
    }
    let mut merged = current.clone();
    // Timer-only headers intentionally retain the remainder's observation clock.
    // Let newer metadata refine that timer without replacing conflicting quota.
    if incoming_wins
        && incoming.observed_at_ms == current.observed_at_ms
        && incoming.available_basis_points == current.available_basis_points
    {
        merged.reset_at_ms = incoming.reset_at_ms;
        merged.window_minutes = incoming.window_minutes;
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::{QuotaWindow, QuotaWindowKind};

    fn open_window(kind: QuotaWindowKind, available: u16) -> QuotaWindow {
        QuotaWindow {
            kind,
            provider_cycle_id: None,
            window_start_ms: None,
            available_basis_points: Some(available),
            explicitly_full: None,
            reset_at_ms: Some(50_000),
            window_minutes: Some(300),
            observed_at_ms: 1_000,
            full_transition_fingerprint: None,
            exhaustion_transition_fingerprint: None,
        }
    }

    #[test]
    fn reported_base_quota_distinguishes_zero_from_timers_and_speed_limits() {
        let mut zero = open_window(QuotaWindowKind::Primary, 0);
        zero.available_basis_points = None;
        let mut snapshot = QuotaSnapshot {
            primary: Some(zero),
            supplemental: vec![SupplementalQuotaWindow {
                id: "supplemental".into(),
                label: "Supplemental".into(),
                service_tier: None,
                window: open_window(QuotaWindowKind::Primary, 0),
            }],
            ..Default::default()
        };
        for (tier, reported) in [
            (Some(DefaultServiceTier::Fast), false),
            (Some(DefaultServiceTier::Ultrafast), false),
            (Some(DefaultServiceTier::Standard), true),
            (None, true),
        ] {
            snapshot.supplemental[0].service_tier = tier;
            assert_eq!(snapshot.has_reported_base_quota(), reported, "{tier:?}");
        }
        snapshot.supplemental[0].window.available_basis_points = None;
        assert!(!snapshot.has_reported_base_quota());
        snapshot.primary.as_mut().unwrap().available_basis_points = Some(0);
        assert!(snapshot.has_reported_base_quota());
        snapshot.primary = None;
        snapshot.limit_reached = true;
        assert!(snapshot.has_reported_base_quota());
    }

    #[test]
    fn standard_remainder_ignores_supplemental_and_timer_only_windows() {
        let mut timer_only = open_window(QuotaWindowKind::Primary, 0);
        timer_only.available_basis_points = None;
        timer_only.observed_at_ms = 500;
        let mut snapshot = QuotaSnapshot {
            primary: Some(timer_only),
            secondary: Some(open_window(QuotaWindowKind::Secondary, 120)),
            supplemental: vec![SupplementalQuotaWindow {
                id: "fast".into(),
                label: "Fast".into(),
                service_tier: Some(crate::DefaultServiceTier::Fast),
                window: open_window(QuotaWindowKind::Primary, 0),
            }],
            ..Default::default()
        };

        assert_eq!(snapshot.standard_remaining_basis_points(), Some(120));
        assert_eq!(snapshot.quota_observed_at_ms(), Some(1_000));

        snapshot.primary.as_mut().unwrap().available_basis_points = Some(50);
        assert_eq!(snapshot.standard_remaining_basis_points(), Some(50));
        assert_eq!(snapshot.quota_observed_at_ms(), Some(500));
    }

    #[test]
    fn quota_recovery_waits_for_every_exhausted_window() {
        for (primary_remaining, secondary_remaining, primary_reset, secondary_reset, expected) in [
            (0, 0, Some(2_000), Some(5_000), Some(5_000)),
            (0, 0, Some(5_000), Some(2_000), Some(5_000)),
            (0, 0, None, Some(5_000), None),
            (0, 0, Some(5_000), None, None),
            (0, 5_000, Some(2_000), Some(5_000), Some(2_000)),
            (5_000, 0, Some(2_000), Some(5_000), Some(5_000)),
            (0, 5_000, None, Some(5_000), None),
            (5_000, 0, Some(2_000), None, None),
            (1_000, 5_000, Some(2_000), Some(5_000), Some(2_000)),
        ] {
            let mut primary = open_window(QuotaWindowKind::Primary, primary_remaining);
            let mut secondary = open_window(QuotaWindowKind::Secondary, secondary_remaining);
            primary.reset_at_ms = primary_reset;
            secondary.reset_at_ms = secondary_reset;
            let snapshot = QuotaSnapshot {
                primary: Some(primary),
                secondary: Some(secondary),
                ..Default::default()
            };
            assert_eq!(snapshot.limiting_reset_at_ms(), expected);
            assert_eq!(
                snapshot.primary.unwrap().available_basis_points,
                Some(primary_remaining)
            );
            assert_eq!(
                snapshot.secondary.unwrap().available_basis_points,
                Some(secondary_remaining)
            );
        }
    }

    #[test]
    fn ledger_reconciliation_preserves_windows_and_rejects_old_or_unknown_credits() {
        let mut quota = QuotaSnapshot {
            primary: Some(open_window(QuotaWindowKind::Primary, 900)),
            available_credits_micro_units: Some(100),
            provider_credits_available: true,
            provider_credits_observed_at_ms: Some(1_000),
            updated_at_ms: Some(3_000),
            ..Default::default()
        };
        let incoming = QuotaSnapshot {
            available_credits_micro_units: Some(0),
            provider_credits_observed_at_ms: Some(2_000),
            ..Default::default()
        };
        assert!(quota.merge_provider_credits(&incoming));
        assert_eq!(quota.available_credits_micro_units, Some(0));
        assert!(!quota.provider_credits_available);
        assert_eq!(quota.updated_at_ms, Some(3_000));
        assert_eq!(
            quota.primary.as_ref().unwrap().available_basis_points,
            Some(900)
        );
        assert!(!quota.merge_provider_credits(&incoming));
        assert!(!quota.merge_provider_credits(&QuotaSnapshot {
            provider_credits_available: true,
            available_credits_micro_units: Some(1_000_000),
            provider_credits_observed_at_ms: Some(1_000),
            ..Default::default()
        }));
        assert!(!quota.merge_provider_credits(&QuotaSnapshot::default()));
        assert_eq!(quota.available_credits_micro_units, Some(0));
        quota.merge_observation(&QuotaSnapshot {
            updated_at_ms: Some(4_000),
            provider_credits_available: true,
            available_credits_micro_units: Some(1_000_000),
            provider_credits_observed_at_ms: Some(1_000),
            ..Default::default()
        });
        assert_eq!(quota.updated_at_ms, Some(4_000));
        assert_eq!(quota.provider_credits_observed_at_ms, Some(2_000));
        assert_eq!(quota.available_credits_micro_units, Some(0));
        quota.merge_observation(&QuotaSnapshot {
            updated_at_ms: Some(3_500),
            provider_credits_available: true,
            available_credits_micro_units: Some(700),
            provider_credits_observed_at_ms: Some(3_000),
            ..Default::default()
        });
        assert_eq!(quota.updated_at_ms, Some(4_000));
        assert_eq!(quota.provider_credits_observed_at_ms, Some(3_000));
        assert_eq!(quota.available_credits_micro_units, Some(700));
    }

    #[test]
    fn queued_windows_merge_by_their_own_clocks_not_the_snapshot_clock() {
        let mut quota = QuotaSnapshot {
            primary: Some(open_window(QuotaWindowKind::Primary, 0)),
            secondary: Some(open_window(QuotaWindowKind::Secondary, 7000)),
            updated_at_ms: Some(3000),
            ..Default::default()
        };
        quota.primary.as_mut().unwrap().observed_at_ms = 3000;
        let mut incoming = QuotaSnapshot {
            primary: Some(open_window(QuotaWindowKind::Primary, 9000)),
            secondary: Some(open_window(QuotaWindowKind::Secondary, 6000)),
            updated_at_ms: Some(4000),
            ..Default::default()
        };
        incoming.secondary.as_mut().unwrap().observed_at_ms = 4000;
        quota.merge_observation(&incoming);
        assert_eq!(
            quota.primary.as_ref().unwrap().available_basis_points,
            Some(0)
        );
        assert_eq!(quota.primary.as_ref().unwrap().observed_at_ms, 3000);
        assert_eq!(
            quota.secondary.as_ref().unwrap().available_basis_points,
            Some(6000)
        );

        incoming.primary.as_mut().unwrap().observed_at_ms = 3500;
        incoming.secondary.as_mut().unwrap().observed_at_ms = 1000;
        incoming.secondary.as_mut().unwrap().available_basis_points = Some(9000);
        incoming.updated_at_ms = Some(3500);
        quota.merge_observation(&incoming);
        assert_eq!(
            quota.primary.as_ref().unwrap().available_basis_points,
            Some(9000)
        );
        assert_eq!(
            quota.secondary.as_ref().unwrap().available_basis_points,
            Some(6000)
        );
        assert_eq!(quota.updated_at_ms, Some(4000));
    }

    #[test]
    fn a_new_snapshot_clock_does_not_overwrite_equal_clock_ledger_evidence() {
        let mut quota = QuotaSnapshot {
            available_credits_micro_units: Some(0),
            provider_credits_available: false,
            provider_credits_observed_at_ms: Some(3000),
            updated_at_ms: Some(3000),
            ..Default::default()
        };
        quota.merge_observation(&QuotaSnapshot {
            available_credits_micro_units: Some(1000),
            provider_credits_available: true,
            provider_credits_observed_at_ms: Some(3000),
            updated_at_ms: Some(4000),
            ..Default::default()
        });
        assert_eq!(quota.available_credits_micro_units, Some(0));
        assert!(!quota.provider_credits_available);
        assert_eq!(quota.updated_at_ms, Some(4000));
    }

    #[test]
    fn quota_publication_converges_across_reordered_and_repeated_observations() {
        let observation =
            |snapshot_ms, primary_ms, primary, secondary_ms, secondary, ledger_ms, credits| {
                let mut primary_window = open_window(QuotaWindowKind::Primary, primary);
                primary_window.observed_at_ms = primary_ms;
                let mut secondary_window = open_window(QuotaWindowKind::Secondary, secondary);
                secondary_window.observed_at_ms = secondary_ms;
                QuotaSnapshot {
                    primary: Some(primary_window),
                    secondary: Some(secondary_window),
                    available_credits_micro_units: Some(credits),
                    provider_credits_available: true,
                    provider_credits_observed_at_ms: Some(ledger_ms),
                    updated_at_ms: Some(snapshot_ms),
                    ..Default::default()
                }
            };
        let observations = [
            observation(3_000, 3_000, 0, 1_000, 7_000, 2_000, 700),
            observation(4_000, 1_000, 9_000, 4_000, 6_000, 1_000, 900),
            observation(3_500, 3_500, 8_000, 2_000, 6_500, 3_500, 650),
        ];
        for order in [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ] {
            let mut quota = QuotaSnapshot::default();
            for index in order {
                quota.merge_observation(&observations[index]);
            }
            assert_eq!(
                quota.primary.as_ref().unwrap().available_basis_points,
                Some(8_000),
                "{order:?}"
            );
            assert_eq!(
                quota.secondary.as_ref().unwrap().available_basis_points,
                Some(6_000),
                "{order:?}"
            );
            assert_eq!(quota.available_credits_micro_units, Some(650), "{order:?}");
            assert_eq!(quota.provider_credits_observed_at_ms, Some(3_500));
            assert_eq!(quota.updated_at_ms, Some(4_000));
            let settled = quota.clone();
            for incoming in &observations {
                quota.merge_observation(incoming);
            }
            assert_eq!(
                quota, settled,
                "repeated publication changed settled evidence: {order:?}"
            );
        }
    }

    #[test]
    fn delayed_exhaustion_cannot_zero_a_newer_primary_window() {
        let mut quota = QuotaSnapshot {
            primary: Some(open_window(QuotaWindowKind::Primary, 9000)),
            updated_at_ms: Some(3000),
            ..Default::default()
        };
        quota.primary.as_mut().unwrap().observed_at_ms = 3000;
        let before = quota.clone();
        assert!(!quota.note_reported_window_exhaustion(2000));
        assert_eq!(quota, before);
        assert!(quota.note_reported_window_exhaustion(4000));
        assert_eq!(
            quota.primary.as_ref().unwrap().available_basis_points,
            Some(0)
        );
    }

    #[test]
    fn equal_clock_windows_preserve_current_evidence() {
        let mut quota = QuotaSnapshot {
            primary: Some(open_window(QuotaWindowKind::Primary, 0)),
            supplemental: vec![SupplementalQuotaWindow {
                id: "extra".into(),
                label: "Extra".into(),
                service_tier: None,
                window: open_window(QuotaWindowKind::Secondary, 500),
            }],
            updated_at_ms: Some(1_000),
            ..Default::default()
        };
        let mut incoming = quota.clone();
        incoming.primary.as_mut().unwrap().available_basis_points = Some(9_000);
        incoming.supplemental[0].window.available_basis_points = Some(9_000);
        incoming.updated_at_ms = Some(2_000);
        quota.merge_observation(&incoming);
        assert_eq!(
            quota.primary.as_ref().unwrap().available_basis_points,
            Some(0)
        );
        assert_eq!(
            quota.supplemental[0].window.available_basis_points,
            Some(500)
        );
        incoming.supplemental[0].window.observed_at_ms = 2_000;
        quota.merge_observation(&incoming);
        assert_eq!(
            quota.supplemental[0].window.available_basis_points,
            Some(9_000)
        );
    }

    #[test]
    fn removed_windows_are_not_restored_from_an_older_snapshot() {
        let mut quota = QuotaSnapshot {
            primary: Some(open_window(QuotaWindowKind::Primary, 900)),
            secondary: Some(open_window(QuotaWindowKind::Secondary, 500)),
            updated_at_ms: Some(1_000),
            ..Default::default()
        };
        let older = quota.clone();
        quota.merge_observation(&QuotaSnapshot {
            updated_at_ms: Some(2_000),
            ..Default::default()
        });
        assert!(quota.primary.is_none());
        assert!(quota.secondary.is_none());
        quota.merge_observation(&older);
        assert!(quota.primary.is_none());
        assert!(quota.secondary.is_none());
        assert_eq!(quota.updated_at_ms, Some(2_000));
    }

    #[test]
    fn newer_reset_metadata_keeps_the_carried_remainder_clock() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("x-codex-primary-used-percent", "20".parse().unwrap());
        headers.insert(
            "x-codex-primary-reset-after-seconds",
            "600".parse().unwrap(),
        );
        let mut quota = crate::providers::chatgpt::merge_codex_quota_headers(
            &QuotaSnapshot::default(),
            &headers,
            1_000,
        )
        .unwrap();
        headers.remove("x-codex-primary-used-percent");
        let timer =
            crate::providers::chatgpt::merge_codex_quota_headers(&quota, &headers, 2_000).unwrap();
        quota.merge_observation(&timer);
        let primary = quota.primary.as_ref().unwrap();
        assert_eq!(primary.available_basis_points, Some(8_000));
        assert_eq!(primary.observed_at_ms, 1_000);
        assert_eq!(primary.reset_at_ms, Some(602_000));
        assert_eq!(quota.updated_at_ms, Some(2_000));
    }

    #[test]
    fn legacy_snapshots_keep_their_balance_without_inventing_ledger_freshness() {
        let quota: QuotaSnapshot = serde_json::from_value(serde_json::json!({
            "availableCreditsMicroUnits": 100,
            "providerCreditsAvailable": true,
            "updatedAtMs": 1_000
        }))
        .unwrap();
        assert_eq!(quota.available_credits_micro_units, Some(100));
        assert!(!quota.has_fresh_provider_credits(1_001, 60_000));
    }

    #[test]
    fn reported_exhaustion_zeroes_only_an_open_primary_window() {
        let mut quota = QuotaSnapshot {
            primary: Some(open_window(QuotaWindowKind::Primary, 900)),
            secondary: Some(open_window(QuotaWindowKind::Secondary, 2_900)),
            updated_at_ms: Some(1_000),
            ..QuotaSnapshot::default()
        };
        assert!(quota.note_reported_window_exhaustion(2_000));
        let primary = quota.primary.as_ref().unwrap();
        assert_eq!(primary.available_basis_points, Some(0));
        assert_eq!(primary.explicitly_full, Some(false));
        assert_eq!(primary.observed_at_ms, 2_000);
        assert_eq!(primary.reset_at_ms, Some(50_000));
        assert_eq!(
            quota.secondary.as_ref().unwrap().available_basis_points,
            Some(2_900)
        );
        assert!(!quota.limit_reached);
        assert_eq!(quota.updated_at_ms, Some(2_000));
        assert!(!quota.note_reported_window_exhaustion(3_000));

        let mut empty = QuotaSnapshot::default();
        assert!(!empty.note_reported_window_exhaustion(3_000));
        assert!(empty.primary.is_none());
    }
}
