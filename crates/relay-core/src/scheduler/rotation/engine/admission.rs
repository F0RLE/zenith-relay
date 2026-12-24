//! A single read-only decision for preview, diagnostics, local and metered leases.
//! Only lifecycle::reserve_ranked reserves a turn or consumes capacity.

use super::*;
use std::cmp::Reverse;

mod cache_affinity;
mod decision;
mod eligibility;
mod fairness;
mod policy;
mod preview;
#[cfg(test)]
mod tests;

use RotationDecisionStageKind as Stage;
use RotationSelectionReason as Reason;
use fairness::WeightRound;

pub(super) struct RankedCandidates {
    pub(super) now_ms: u64,
    pub(super) group: Vec<ReadyCandidate>,
    pub(super) selected: Option<ReadyCandidate>,
    pub(super) ordinary_alternatives: bool,
    pub(super) advance: bool,
    count: u32,
    reason: Reason,
    locality: LocalityDecision,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::scheduler) struct LocalityDecision {
    rejected: Option<CacheAffinityReason>,
    health_filter: Option<CacheAffinityHealthFilter>,
    latency_override: Option<CacheLatencyOverride>,
    warm_ranking: Option<WarmRanking>,
    quota: Option<u64>,
    credits: Option<u64>,
}

impl RankedCandidates {
    pub(super) fn selection(&self) -> Option<RotationSelection> {
        let selected = self.selected.as_ref()?;
        Some(RotationSelection {
            candidate_id: selected.keys.id.clone(),
            priority: selected.priority,
            recovery: selected.recovery,
            eligible_candidates: self.count,
            reason: self.reason,
            locality: self.locality,
        })
    }
}

type Prices = BTreeMap<String, u64>;

impl RotationRequest {
    fn cache_priority(&self, mode: RotationMode, prices: Option<&Prices>) -> bool {
        mode == RotationMode::Automatic
            && prices.is_none()
            && self.allow_cache_priority
            && self.operation == RotationOperation::Text
            && self.owner.is_none()
            && self.tried.is_empty()
    }

    /// Use the same order for quota protection and final selection. Preserve
    /// completion order within each class; a read alone cannot add a route.
    fn ranked_fallbacks(&self, cache_priority: bool) -> impl Iterator<Item = &String> {
        let measured = move |id: &&String| cache_priority && self.measured_fallbacks.contains(id);
        let hints = self.warm_fallbacks.iter();
        hints
            .clone()
            .filter(measured)
            .chain(hints.filter(move |id| !measured(id)))
    }
}

impl RotationEngine {
    pub fn select(&self, request: &RotationRequest, now_ms: u64) -> Option<RotationSelection> {
        let ready = self.ready_candidates(request, now_ms);
        self.plan(ready, request, now_ms, None, |_, _| {})
            .selection()
    }

    pub(super) fn rank_candidates(
        &mut self,
        request: &RotationRequest,
        now_ms: u64,
    ) -> RankedCandidates {
        let ready = self.ready_candidates(request, now_ms);
        self.rank_wave(ready, request, now_ms, None)
    }

    /// `prices` is an allowlist of verified whole-request estimates. It can
    /// only narrow the principal's scope, even for a pinned continuation.
    pub fn reserve_priced(
        &mut self,
        request: &RotationRequest,
        prices: &Prices,
        now_ms: u64,
    ) -> Result<RotationLease, AdmissionError> {
        let ready = self.admit_wave(request, now_ms, Some(prices));
        let plan = self.rank_wave(ready, request, now_ms, Some(prices));
        self.reserve_ranked(request, plan)
    }

    fn rank_wave(
        &mut self,
        ready: Vec<ReadyCandidate>,
        request: &RotationRequest,
        now: u64,
        prices: Option<&Prices>,
    ) -> RankedCandidates {
        // Sample only contested waves where a prediction could change a turn.
        // The baseline uses the exact same eligibility, quote and fairness
        // snapshot. It cannot issue a lease or affect the next turn.
        let compare = self.mode == RotationMode::Automatic
            && self.next_lease_id.is_multiple_of(128)
            && ready.len() > 1
            && ready.iter().any(|m| {
                self.workload
                    .get(&m.keys.capacity_key)
                    .is_some_and(|w| w.predicted > 0)
            });
        let baseline = compare.then(|| {
            let mut original = ready.clone();
            for m in &mut original {
                if let Some(w) = self.workload.get(&m.keys.capacity_key) {
                    m.active_work = m.active_work.saturating_sub(w.predicted);
                }
            }
            self.plan(original, request, now, prices, |_, _| {})
                .selected
        });
        let ranked = self.plan(ready, request, now, prices, |_, _| {});
        if let (Some(Some(old)), Some(current)) = (baseline, &ranked.selected) {
            self.shadow.sampled = self.shadow.sampled.saturating_add(1);
            self.shadow.changed = self
                .shadow
                .changed
                .saturating_add(u64::from(old.keys.id != current.keys.id));
        }
        ranked
    }

    fn plan(
        &self,
        mut group: Vec<ReadyCandidate>,
        request: &RotationRequest,
        now_ms: u64,
        prices: Option<&Prices>,
        mut observe: impl FnMut(Stage, &[ReadyCandidate]),
    ) -> RankedCandidates {
        observe(Stage::PhysicalMember, &group);
        let ordinary_alternatives = self.apply_recovery_budget(&mut group);
        observe(Stage::RecoveryBudget, &group);
        let count = u32::try_from(group.len()).unwrap_or(u32::MAX);
        let mut locality = LocalityDecision::default();
        let mut reason = self.apply_policy(
            &mut group,
            request,
            now_ms,
            prices,
            &mut locality,
            &mut observe,
        );
        let preferred = if self.mode.is_adaptive() {
            request
                .preferred
                .iter()
                .chain(request.ranked_fallbacks(request.cache_priority(self.mode, prices)))
                .find_map(|id| group.iter().find(|m| !m.recovery && m.keys.id == *id))
        } else {
            None
        };
        let selected = preferred
            .or_else(|| self.choose_turn(request, &group))
            .cloned();
        if request.owner.is_some() {
            reason = Reason::HardOwner;
        } else if selected.as_ref().is_some_and(|m| m.recovery) {
            reason = Reason::Recovery;
        } else if count == 1 {
            reason = Reason::OnlyEligible;
        }
        let advance = request.owner.is_none() && preferred.is_none();
        RankedCandidates {
            now_ms,
            group,
            selected,
            ordinary_alternatives,
            count,
            reason,
            locality,
            advance,
        }
    }

    fn apply_recovery_budget(&self, ready: &mut Vec<ReadyCandidate>) -> bool {
        let ordinary = ready.iter().any(|member| !member.recovery);
        if ordinary && self.recovery_credits == 0 {
            ready.retain(|member| !member.recovery);
        }
        ordinary
    }

    #[cfg(test)]
    pub(super) fn selection_candidates(
        &self,
        request: &RotationRequest,
        now: u64,
    ) -> (Vec<ReadyCandidate>, bool) {
        let mut members = self.ready_candidates(request, now);
        let ordinary = self.apply_recovery_budget(&mut members);
        (members, ordinary)
    }

    #[cfg(test)]
    pub(super) fn selection_group(
        &self,
        ready: &[ReadyCandidate],
        request: &RotationRequest,
        now: u64,
    ) -> Vec<ReadyCandidate> {
        self.plan(ready.to_vec(), request, now, None, |_, _| {})
            .group
    }
}
