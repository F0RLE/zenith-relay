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

    /// Any confirmed zero proves exhaustion. Recovery requires all of those
    /// windows to reopen; one missing deadline makes the time unknown.
    pub(crate) fn exhaustion_timing(
        &self,
        confirmed: impl Fn(u64) -> bool,
    ) -> Option<(u64, Option<u64>)> {
        self.standard_windows()
            .filter(|window| window.is_exhausted() && confirmed(window.observed_at_ms))
            .map(|window| (window.observed_at_ms, window.reset_at_ms))
            .reduce(|(at, reset), (other_at, other_reset)| {
                (
                    at.max(other_at),
                    reset.zip(other_reset).map(|(a, b)| a.max(b)),
                )
            })
    }

    pub fn limiting_reset_at_ms(&self) -> Option<u64> {
        if let Some((_, reset)) = self.exhaustion_timing(|_| true) {
            return reset;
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
        let mut merged = incoming.clone();
        if current.is_exhausted() && merged.is_exhausted() {
            merged.reconcile_exhaustion_fingerprint(Some(current));
        }
        return merged;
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
mod tests;
