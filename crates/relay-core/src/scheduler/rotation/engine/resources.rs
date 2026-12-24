//! Scheduling estimates only. Hard provider and operator gates live in eligibility.

use super::*;
use crate::quota::{AccountQuotaEvidence, AccountQuotaLimits, AccountQuotaWindow};
use crate::quota::{QuotaFreshness, QuotaOrigin};

const HOUR: u64 = 3_600_000;
const WEEK: u64 = 168 * HOUR;
const BURN_INTERVAL: u64 = 60_000;
const WINDOWS: [(AccountQuotaWindow, u64); 2] = [
    (AccountQuotaWindow::FiveHours, 5 * HOUR),
    (AccountQuotaWindow::Week, WEEK),
];

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PaceHistory {
    previous: [Option<PaceSample>; 2],
    sampling: [Option<PaceSample>; 2],
}

// Keep just the measured window, not four copies of both account windows.
// The source expiry is part of the sample, even after a reader refresh.
#[derive(Clone, Copy, Debug)]
struct PaceSample {
    remaining: u64,
    at: u64,
    reset: u64,
    expires: u64,
}

impl PaceSample {
    fn new(evidence: AccountQuotaEvidence, window: AccountQuotaWindow) -> Option<Self> {
        let (remaining, at, reset) = evidence.spend_sample(window)?;
        Some(Self {
            remaining,
            at,
            reset,
            expires: reset.min(evidence.source_expires_at_ms().unwrap_or(u64::MAX)),
        })
    }
}

// A linked estimate can use the windows of its own verified reader only.
// This is not a direct measurement or a new source of dispatch authority.
fn pace_source(member: &RotationCandidate) -> (Option<&str>, AccountQuotaEvidence) {
    if !member.quota_limit_evidence.has_reported_base_quota()
        && let Some(reference) = &member.quota_reference
    {
        let source = reference.source_account_id.as_str();
        let evidence = member
            .linked_quota_limit_readers
            .iter()
            .find(|reader| reader.source_account_id == source)
            .map(|reader| reader.windows)
            .unwrap_or_default();
        return (Some(source), evidence);
    }
    (None, member.quota_limit_evidence)
}

impl PaceHistory {
    pub(super) fn observe(&mut self, old: &RotationCandidate, new: &RotationCandidate) {
        let (current, after) = pace_source(new);
        self.observe_windows(old, new.quota_limits, current, after);
    }

    pub(super) fn observe_windows(
        &mut self,
        old: &RotationCandidate,
        limits: AccountQuotaLimits,
        current: Option<&str>,
        after: AccountQuotaEvidence,
    ) {
        let (prior, before) = pace_source(old);
        if old.quota_limits != limits || prior != current {
            *self = Self::default();
            return;
        }
        for (index, (window, _)) in WINDOWS.into_iter().enumerate() {
            let baseline = &mut self.sampling[index];
            let previous = &mut self.previous[index];
            if !before.window_changed(after, window) {
                continue;
            }
            let pair = PaceSample::new(before, window).zip(PaceSample::new(after, window));
            let Some((a, b)) = pair else {
                *baseline = None;
                *previous = None;
                continue;
            };
            if a.reset != b.reset || a.remaining < b.remaining || b.at <= a.at {
                *baseline = Some(b);
                *previous = None;
                continue;
            }
            // A refresh every few seconds must not keep resetting the sample
            // before a minute of burn can be measured. Keep one completed pair
            // usable while constructing the next one.
            let sample = *baseline.get_or_insert(a);
            if b.at - a.at >= BURN_INTERVAL {
                *previous = Some(a);
                *baseline = Some(b);
            } else if b.at.saturating_sub(sample.at) >= BURN_INTERVAL {
                *previous = Some(sample);
                *baseline = Some(b);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Resources {
    pub(super) remaining: Option<u64>,
    pub(super) credits: Option<u64>,
    pub(super) expiry: Option<u64>,
    pub(super) expiry_share: u32,
    pub(super) window_share: Option<u32>,
    pub(super) quota_unobserved: bool,
}

impl Resources {
    // The grant was already admitted. Missing telemetry is neither a zero
    // reading nor evidence that an allowance is about to expire.
    pub(super) fn unmeasured(self) -> bool {
        self.quota_unobserved && self.credits.is_none()
    }

    pub(super) fn paced(self) -> bool {
        self.window_share.is_some() || self.expiry_share > 1
    }

    pub(super) fn share(self) -> u32 {
        match self.window_share {
            // An imminent subscription expiry cannot override a tight window.
            Some(1) => 1,
            other => other.unwrap_or(1).max(self.expiry_share),
        }
    }
}

impl RotationCandidate {
    pub(super) fn quota_unobserved(&self, remaining: Option<u64>) -> bool {
        remaining.is_none()
            && matches!(
                self.quota,
                QuotaState::Unknown | QuotaState::Available | QuotaState::Stale
            )
    }
}

impl RotationEngine {
    pub(crate) fn fresh_quota_remaining(&self, id: &str, now: u64) -> Option<u64> {
        self.fresh_quota_observation(id, now).filter(|v| *v > 0)
    }

    pub(crate) fn fresh_quota_observation(&self, id: &str, now: u64) -> Option<u64> {
        self.member_quota(self.candidate(id)?, "", now)
    }

    pub(super) fn member_quota(
        &self,
        member: &RotationCandidate,
        model: &str,
        now: u64,
    ) -> Option<u64> {
        self.quota_evidence(member, model, now).0
    }

    pub(in crate::scheduler) fn quota_evidence(
        &self,
        member: &RotationCandidate,
        model: &str,
        now: u64,
    ) -> (Option<u64>, Option<QuotaOrigin>, QuotaFreshness) {
        let provider = member
            .provider_budget
            .reading(model, now, self.quota_stale_after_ms);
        self.combined_quota(member, provider, now)
    }

    pub(super) fn combined_quota(
        &self,
        member: &RotationCandidate,
        provider: crate::quota::ProviderReading,
        now: u64,
    ) -> (Option<u64>, Option<QuotaOrigin>, QuotaFreshness) {
        let linked = member.linked_quota();
        let legacy = match member.quota {
            QuotaState::Unknown => {
                linked.and_then(|quota| quota.fresh_observation(now, self.quota_stale_after_ms))
            }
            QuotaState::Available
                if crate::quota::observation_is_fresh(
                    member.quota_observed_at_ms,
                    now,
                    self.quota_stale_after_ms,
                ) =>
            {
                member.quota_remaining_basis_points
            }
            _ => None,
        };
        if let Some(value) = provider.remaining
            && legacy.is_none_or(|native| value <= native)
        {
            return (Some(value), provider.origin, QuotaFreshness::Fresh);
        }
        if let Some(value) = legacy {
            let origin = if linked.is_some() {
                QuotaOrigin::LinkedAccount
            } else {
                QuotaOrigin::NativeAccount
            };
            return (Some(value), Some(origin), QuotaFreshness::Fresh);
        }
        let freshness = if provider.has_observation
            || linked.is_some()
            || member.quota == QuotaState::Stale
            || (member.quota == QuotaState::Available
                && member.quota_remaining_basis_points.is_some())
        {
            QuotaFreshness::Stale
        } else {
            QuotaFreshness::Unknown
        };
        (None, None, freshness)
    }

    pub(crate) fn fresh_provider_credits(&self, id: &str, now: u64) -> Option<u64> {
        self.member_credits(self.candidate(id)?, now)
    }

    pub(super) fn member_credits(&self, member: &RotationCandidate, now: u64) -> Option<u64> {
        if !crate::quota::observation_is_fresh(
            member.provider_credits_observed_at_ms,
            now,
            self.quota_stale_after_ms,
        ) {
            return None;
        }
        if member.provider_credits_unlimited {
            Some(u64::MAX)
        } else {
            member.provider_credits_micro_units.filter(|v| *v > 0)
        }
    }

    pub(super) fn resources(&self, runtime: &CandidateRuntime, now: u64) -> Resources {
        let remaining = self.member_quota(&runtime.candidate, "", now);
        self.route_resources(runtime, remaining, now)
    }

    pub(super) fn route_resources(
        &self,
        runtime: &CandidateRuntime,
        remaining: Option<u64>,
        now: u64,
    ) -> Resources {
        let member = &runtime.candidate;
        let deadline = member.spend_deadline.filter(|date| {
            remaining.is_some_and(|v| v > 0) && date.remaining_time_ms(now).is_some()
        });
        let mut resources = Resources {
            remaining,
            credits: self.member_credits(member, now),
            quota_unobserved: member.quota_unobserved(remaining),
            expiry: deadline.map(|date| date.expires_at_ms),
            expiry_share: 1,
            ..Default::default()
        };
        if remaining.is_none_or(|value| value == 0) {
            return resources;
        }
        let evidence = if member.quota == QuotaState::Unknown {
            pace_source(member).1
        } else {
            member.quota_limit_evidence
        };
        if !evidence.is_empty() {
            self.apply_pace(&mut resources, runtime, evidence, now);
        }
        if let Some(deadline) = deadline {
            resources.expiry_share =
                deadline.rotation_weight(resources.remaining.unwrap_or_default(), now);
        }
        resources
    }

    fn apply_pace(
        &self,
        resources: &mut Resources,
        runtime: &CandidateRuntime,
        evidence: AccountQuotaEvidence,
        now: u64,
    ) {
        let member = &runtime.candidate;
        let mut pace = None;
        for (index, (window, duration)) in WINDOWS.into_iter().enumerate() {
            let Some((available, observed, reset)) =
                evidence.spend_window(window, member.quota_limits, now, self.quota_stale_after_ms)
            else {
                continue;
            };
            let left = reset.saturating_sub(now);
            if left == 0 || left > duration {
                continue;
            }
            resources.remaining = resources.remaining.map(|v| v.min(available));
            let previous = runtime.pace.previous[index].and_then(|sample| {
                crate::quota::confirmed_observation_until(
                    sample.at,
                    observed,
                    self.quota_stale_after_ms,
                    sample.expires,
                )?;
                let reserve = 10_000 - u64::from(member.quota_limits.basis_points(window));
                let delta = observed.checked_sub(sample.at)?;
                let spent = sample
                    .remaining
                    .checked_sub(reserve)?
                    .checked_sub(available)?;
                (sample.reset == reset && delta >= BURN_INTERVAL).then_some((spent, delta))
            });
            // Compare measured burn with the sustainable rate for THIS window.
            // A near reset can increase a share; a tight second window caps it.
            let mut share = (available * duration * 2)
                .div_ceil(10_000 * left)
                .clamp(1, 8);
            if let Some((spent, elapsed)) = previous {
                if u128::from(spent) * u128::from(left)
                    > u128::from(available) * u128::from(elapsed)
                {
                    share = 1;
                } else if spent > 0 && spent * left * 2 < available.saturating_mul(elapsed) {
                    share = (share + 1).min(8);
                }
            }
            pace = Some(pace.map_or(share, |other: u64| other.min(share)));
        }
        resources.window_share = pace.map(|share| share as u32);
    }

    pub(crate) fn expiry_priority_key(&self, id: &str, now: u64) -> Option<u64> {
        let resources = self.resources(self.candidates.get(id)?, now);
        match self.mode {
            RotationMode::Automatic if resources.share() > 1 => {
                Some(u64::MAX - u64::from(resources.share()))
            }
            RotationMode::SubscriptionExpiry => resources.expiry,
            _ => None,
        }
    }

    pub(in crate::scheduler) fn unmeasured(&self, id: &str, now: u64) -> bool {
        self.candidates
            .get(id)
            .is_some_and(|runtime| self.resources(runtime, now).unmeasured())
    }

    pub(super) fn linked_quota(&self, id: &str) -> bool {
        self.candidate(id)
            .and_then(RotationCandidate::linked_quota)
            .is_some()
    }

    pub(super) fn warm_quota_low_water(&self, id: &str) -> u64 {
        if self.linked_quota(id) {
            LINKED_QUOTA_LOW_WATER_BASIS_POINTS
        } else {
            CACHE_AFFINITY_QUOTA_LOW_WATER_BASIS_POINTS
        }
    }

    pub(super) fn resource_lead(&self, challenger: Resources, owner: Resources, id: &str) -> bool {
        if let Some(other) = challenger.remaining.filter(|v| *v > 0) {
            return match owner.remaining {
                Some(v) => {
                    v <= self.warm_quota_low_water(id)
                        && other.saturating_sub(v) >= MATERIAL_QUOTA_LEAD_BASIS_POINTS
                }
                None => !owner.unmeasured(),
            };
        }
        !(self.mode == RotationMode::Automatic && owner.unmeasured())
            && !owner.remaining.is_some_and(|v| v > 0)
            && challenger.credits.is_some_and(|credits| {
                owner.credits.is_none_or(|v| {
                    credits.saturating_sub(v) >= PROVIDER_CREDIT_SWITCH_MARGIN_MICRO_UNITS
                })
            })
    }

    pub(crate) fn has_material_resource_lead(&self, id: &str, owner: &str, now: u64) -> bool {
        let (Some(next), Some(prior)) = (self.candidates.get(id), self.candidates.get(owner))
        else {
            return false;
        };
        self.mode.is_adaptive()
            && self.resource_lead(self.resources(next, now), self.resources(prior, now), owner)
    }
}
