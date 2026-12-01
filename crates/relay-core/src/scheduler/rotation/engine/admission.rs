//! Eligibility, normalized load, recovery arbitration and weighted selection.

use super::*;
use std::cmp::Reverse;

mod cache_affinity;
mod decision;

const ROTATION_CREDIT_HORIZON_ROUNDS: i64 = 32;
const SIWC_LINKED_QUOTA_LOW_WATER_BASIS_POINTS: u64 = 200;

#[derive(Clone, Copy)]
struct WeightRound {
    total: i64,
    limit: i64,
}

impl WeightRound {
    fn new(group: &[ReadyCandidate]) -> Self {
        let total = group.iter().fold(0_i64, |sum, member| {
            sum.saturating_add(i64::from(member.weight))
        });
        Self {
            total,
            limit: total.saturating_mul(ROTATION_CREDIT_HORIZON_ROUNDS),
        }
    }

    fn bound(self, credit: i64) -> i64 {
        credit.clamp(-self.limit, self.limit)
    }

    fn score(self, credit: i64, weight: u32) -> i64 {
        self.bound(credit).saturating_add(i64::from(weight))
    }
}

pub(super) struct RankedCandidates {
    ready: Vec<ReadyCandidate>,
    pub(super) group: Vec<ReadyCandidate>,
    pub(super) selected: Option<ReadyCandidate>,
    pub(super) ordinary_alternatives: bool,
    cold_priority: Option<RotationSelectionReason>,
}

impl RotationEngine {
    fn request_candidates<'a>(
        &'a self,
        request: &'a RotationRequest,
    ) -> impl Iterator<Item = &'a str> {
        let owner = request.owner.as_deref();
        let allowed = if owner.is_none() {
            request.allowed_candidates.as_ref()
        } else {
            None
        };
        let all = (owner.is_none() && allowed.is_none()).then_some(&self.candidates);
        owner
            .into_iter()
            .chain(allowed.into_iter().flatten().map(String::as_str))
            .chain(
                all.into_iter()
                    .flat_map(|candidates| candidates.keys().map(String::as_str)),
            )
    }

    pub fn candidate_availability(
        &self,
        request: &RotationRequest,
        candidate_id: &str,
        now_ms: u64,
    ) -> CandidateAvailability {
        if request.tried.contains(candidate_id) {
            return CandidateAvailability::Blocked(CandidateBlockReason::AlreadyTried);
        }
        if request
            .allowed_candidates
            .as_ref()
            .is_some_and(|allowed| !allowed.contains(candidate_id))
        {
            return CandidateAvailability::Blocked(CandidateBlockReason::NotAllowed);
        }
        if request
            .owner
            .as_deref()
            .is_some_and(|owner| owner != candidate_id)
        {
            return CandidateAvailability::Blocked(CandidateBlockReason::OwnerMismatch);
        }
        let Some(runtime) = self.candidates.get(candidate_id) else {
            return CandidateAvailability::Blocked(CandidateBlockReason::Disabled);
        };
        runtime
            .candidate
            .supports(request)
            .map_or_else(CandidateAvailability::Blocked, |_| {
                self.mutable_availability(runtime, &request.route_key, now_ms)
            })
    }

    pub(in crate::scheduler) fn active_linked_quota_wait(
        &self,
        candidate_id: &str,
        now_ms: u64,
    ) -> Option<&crate::CandidateQuotaReference> {
        let candidate = &self.candidates.get(candidate_id)?.candidate;
        candidate.linked_quota_wait_until(now_ms, self.quota_stale_after_ms)?;
        candidate.quota_reference.as_ref()
    }

    /// Returns the earliest provider/local deadline that can make this
    /// request eligible.  Capacity has no timer and therefore returns `None`;
    /// callers should wake it from the lease/configuration notification.
    pub fn next_wakeup(&self, request: &RotationRequest, now_ms: u64) -> Option<u64> {
        self.request_availability(request, now_ms)
            .filter_map(|(_, availability)| match availability {
                CandidateAvailability::WaitUntil { at_ms, .. } => Some(at_ms),
                _ => None,
            })
            .min()
    }

    pub(in crate::scheduler) fn request_availability<'a>(
        &'a self,
        request: &'a RotationRequest,
        now_ms: u64,
    ) -> impl Iterator<Item = (&'a str, CandidateAvailability)> + 'a {
        self.request_candidates(request)
            .map(move |id| (id, self.candidate_availability(request, id, now_ms)))
    }

    pub fn select(&self, request: &RotationRequest, now_ms: u64) -> Option<RotationSelection> {
        let rank = self.rank_candidates(request, now_ms);
        let selected = rank.selected?;
        let reason =
            self.selection_reason(request, &rank.ready, &selected, rank.cold_priority, now_ms);
        Some(RotationSelection {
            candidate_id: selected.id,
            priority: selected.priority,
            recovery: selected.recovery,
            eligible_candidates: u32::try_from(rank.ready.len()).unwrap_or(u32::MAX),
            reason,
        })
    }

    pub(super) fn rank_candidates(
        &self,
        request: &RotationRequest,
        now_ms: u64,
    ) -> RankedCandidates {
        let ready = self.ready_candidates(request, now_ms);
        self.rank_candidates_observed(ready, request, now_ms, |_, _| {})
    }

    fn rank_candidates_observed(
        &self,
        mut ready: Vec<ReadyCandidate>,
        request: &RotationRequest,
        now_ms: u64,
        mut observe: impl FnMut(RotationDecisionStageKind, &[ReadyCandidate]),
    ) -> RankedCandidates {
        observe(RotationDecisionStageKind::PhysicalMember, &ready);
        let ordinary_alternatives = self.apply_recovery_budget(&mut ready);
        observe(RotationDecisionStageKind::RecoveryBudget, &ready);
        let (group, cold_priority) =
            self.selection_group_observed(&ready, request, now_ms, observe);
        let selected = self.choose_for_request(request, &group);
        RankedCandidates {
            ready,
            group,
            selected,
            ordinary_alternatives,
            cold_priority,
        }
    }

    /// Choose among authorized metered routes whose comparable whole-request
    /// bounds were verified by the host. Price never admits a route or moves an owner.
    pub fn reserve_priced(
        &mut self,
        request: &RotationRequest,
        bounds: &BTreeMap<String, u64>,
        now_ms: u64,
    ) -> Result<RotationLease, AdmissionError> {
        let mut scoped = request.clone().with_allowed_candidates(
            bounds
                .keys()
                .filter(|id| {
                    request
                        .allowed_candidates
                        .as_ref()
                        .is_none_or(|allowed| allowed.contains(*id))
                })
                .cloned()
                .collect(),
        );
        if self.mode == RotationMode::Automatic && scoped.owner.is_none() {
            let (ready, _) = self.selection_candidates(&scoped, now_ms);
            if ready.iter().any(|candidate| !candidate.recovery) {
                let stable = self.soft_health_group(
                    ready
                        .into_iter()
                        .filter(|candidate| !candidate.recovery)
                        .collect(),
                );
                let cheapest = stable.iter().map(|candidate| bounds[&candidate.id]).min();
                scoped.allowed_candidates = Some(
                    stable
                        .into_iter()
                        .filter_map(|candidate| {
                            (Some(bounds[&candidate.id]) == cheapest).then_some(candidate.id)
                        })
                        .collect(),
                );
            }
        }
        self.reserve(&scoped, now_ms)
    }

    fn selection_reason(
        &self,
        request: &RotationRequest,
        ready_candidates: &[ReadyCandidate],
        selected: &ReadyCandidate,
        cold_priority: Option<RotationSelectionReason>,
        now_ms: u64,
    ) -> RotationSelectionReason {
        if request.owner.is_some() {
            return RotationSelectionReason::HardOwner;
        }
        if selected.recovery {
            return RotationSelectionReason::Recovery;
        }
        if ready_candidates.len() == 1 {
            return RotationSelectionReason::OnlyEligible;
        }
        if matches!(self.mode, RotationMode::Failover | RotationMode::RoundRobin) {
            return RotationSelectionReason::ManualPriority;
        }
        if !self.mode.is_adaptive() {
            return RotationSelectionReason::WeightedRotation;
        }

        // Only adaptive selection compares resource headroom. Resolve its
        // explanation after selection, without scanning balances for owners,
        // recovery requests or manual/round-robin routing.
        if let Some(reason) = cold_priority {
            return if Self::warm_candidate(selected, request) {
                RotationSelectionReason::WeightedRotation
            } else {
                reason
            };
        }
        let least_loaded = self.cache_aware_load_group(ready_candidates, request);
        if least_loaded.len() < ready_candidates.len() {
            return RotationSelectionReason::LeastLoaded;
        }
        let best_quota = least_loaded
            .iter()
            .filter_map(|candidate| self.fresh_quota_remaining(&candidate.id, now_ms))
            .max();
        if best_quota.is_some_and(|best| {
            // A winner outside the ordinary band was retained by chat affinity,
            // not by superior headroom, even if quota also removed a third route.
            Self::in_ordinary_quota_band(self.fresh_quota_remaining(&selected.id, now_ms), best)
                && least_loaded
                    .iter()
                    .any(|candidate| !self.within_quota_band(request, &candidate.id, best, now_ms))
        }) {
            return RotationSelectionReason::QuotaHeadroom;
        }
        let selected_credits = self.fresh_provider_credits(&selected.id, now_ms);
        if selected_credits.is_some()
            && least_loaded
                .iter()
                .all(|candidate| self.fresh_quota_remaining(&candidate.id, now_ms).is_none())
            && least_loaded.iter().any(|candidate| {
                self.fresh_provider_credits(&candidate.id, now_ms) != selected_credits
            })
        {
            return RotationSelectionReason::ProviderCredits;
        }
        RotationSelectionReason::WeightedRotation
    }

    pub(super) fn selection_candidates(
        &self,
        request: &RotationRequest,
        now_ms: u64,
    ) -> (Vec<ReadyCandidate>, bool) {
        let mut ready = self.ready_candidates(request, now_ms);
        let ordinary_alternatives = self.apply_recovery_budget(&mut ready);
        (ready, ordinary_alternatives)
    }

    fn apply_recovery_budget(&self, ready: &mut Vec<ReadyCandidate>) -> bool {
        let ordinary_alternatives = ready.iter().any(|candidate| !candidate.recovery);
        if ordinary_alternatives && self.recovery_credits == 0 {
            ready.retain(|candidate| !candidate.recovery);
        }
        ordinary_alternatives
    }

    fn choose_for_request(
        &self,
        request: &RotationRequest,
        candidate_group: &[ReadyCandidate],
    ) -> Option<ReadyCandidate> {
        if self.mode.is_adaptive() && request.owner.is_none() {
            if let Some(preferred) = candidate_group.iter().find(|candidate| {
                !candidate.recovery && request.preferred.as_deref() == Some(&candidate.id)
            }) {
                return Some(preferred.clone());
            }
            for alternative in &request.warm_fallbacks {
                if let Some(warm) = candidate_group
                    .iter()
                    .find(|candidate| !candidate.recovery && candidate.id == *alternative)
                {
                    return Some(warm.clone());
                }
            }
        }
        if self.mode == RotationMode::RoundRobin {
            return self.choose_round_robin(request, candidate_group);
        }
        self.choose_weighted(&request.route_key, candidate_group)
    }

    fn choose_round_robin(
        &self,
        request: &RotationRequest,
        candidates: &[ReadyCandidate],
    ) -> Option<ReadyCandidate> {
        let mut ordered_candidates = candidates.iter().collect::<Vec<_>>();
        ordered_candidates.sort_by(|left, right| {
            right
                .priority
                .cmp(&left.priority)
                .then_with(|| left.capacity_key.cmp(&right.capacity_key))
        });
        if ordered_candidates.is_empty() {
            return None;
        }

        let route_cursor = self.round_robin_cursor.get(&request.route_key);
        let previous_cursor = route_cursor.map(|cursor| {
            if let Some(last) = ordered_candidates
                .iter()
                .find(|candidate| candidate.capacity_key == cursor.capacity_key)
            {
                return (last.priority, last.capacity_key.as_str());
            }
            // Disjoint access scopes share the route but not their last eligible turn.
            if let Some(allowed) = &request.allowed_candidates
                && let Some((_, member)) = allowed
                    .iter()
                    .filter_map(|id| {
                        let member = self.candidate(id)?;
                        member.supports(request).ok()?;
                        Some((cursor.last_turn.get(&member.capacity_key)?, member))
                    })
                    .max_by_key(|(turn, _)| *turn)
            {
                return (member.priority, member.capacity_key.as_str());
            }
            let priority = self
                .candidates
                .values()
                .find(|runtime| runtime.candidate.capacity_key == cursor.capacity_key)
                .map_or(cursor.priority, |runtime| runtime.candidate.priority);
            (priority, cursor.capacity_key.as_str())
        });
        let next_index = previous_cursor
            .and_then(|(priority, capacity_key)| {
                ordered_candidates.iter().position(|candidate| {
                    candidate.priority < priority
                        || (candidate.priority == priority
                            && candidate.capacity_key.as_str() > capacity_key)
                })
            })
            .unwrap_or(0);
        ordered_candidates
            .get(next_index)
            .map(|candidate| (*candidate).clone())
    }

    pub(crate) fn fresh_quota_remaining(&self, candidate_id: &str, now_ms: u64) -> Option<u64> {
        self.fresh_quota_observation(candidate_id, now_ms)
            .filter(|remaining| *remaining > 0)
    }

    pub(crate) fn fresh_quota_observation(&self, candidate_id: &str, now_ms: u64) -> Option<u64> {
        let runtime = self.candidates.get(candidate_id)?;
        if runtime.candidate.quota == QuotaState::Unknown {
            return runtime
                .candidate
                .quota_reference
                .as_ref()
                .and_then(|reference| {
                    reference.fresh_observation(now_ms, self.quota_stale_after_ms)
                });
        }
        if runtime.candidate.quota != QuotaState::Available {
            return None;
        }
        let remaining = runtime
            .candidate
            .quota_remaining_basis_points
            .filter(|remaining| *remaining > 0)?;
        if !crate::quota::observation_is_fresh(
            runtime.candidate.quota_observed_at_ms,
            now_ms,
            self.quota_stale_after_ms,
        ) {
            return None;
        }
        Some(remaining)
    }

    pub(crate) fn fresh_provider_credits(&self, candidate_id: &str, now_ms: u64) -> Option<u64> {
        let candidate = &self.candidates.get(candidate_id)?.candidate;
        if !crate::quota::observation_is_fresh(
            candidate.provider_credits_observed_at_ms,
            now_ms,
            self.quota_stale_after_ms,
        ) {
            return None;
        }
        if candidate.provider_credits_unlimited {
            return Some(u64::MAX);
        }
        candidate
            .provider_credits_micro_units
            .filter(|credits| *credits > 0)
    }

    fn is_primary_soft_preference(&self, request: &RotationRequest, candidate_id: &str) -> bool {
        self.mode.is_adaptive()
            && request.owner.is_none()
            && request.preferred.as_deref() == Some(candidate_id)
    }

    fn quota_switch_margin(&self, request: &RotationRequest, candidate_id: &str) -> u64 {
        if self.is_primary_soft_preference(request, candidate_id) {
            MATERIAL_QUOTA_LEAD_BASIS_POINTS
        } else {
            QUOTA_SWITCH_MARGIN_BASIS_POINTS
        }
    }

    fn warm_quota_low_water(&self, candidate_id: &str) -> u64 {
        match self
            .candidates
            .get(candidate_id)
            .map(|runtime| &runtime.candidate)
        {
            Some(candidate) if candidate.quota == QuotaState::Unknown => {
                if candidate.keep_unknown_quota_affinity {
                    SIWC_LINKED_QUOTA_LOW_WATER_BASIS_POINTS
                } else if candidate.quota_reference.is_some() {
                    0
                } else {
                    CACHE_AFFINITY_QUOTA_LOW_WATER_BASIS_POINTS
                }
            }
            _ => CACHE_AFFINITY_QUOTA_LOW_WATER_BASIS_POINTS,
        }
    }

    fn uses_linked_siwc_quota(&self, candidate_id: &str) -> bool {
        self.candidate(candidate_id).is_some_and(|candidate| {
            candidate.keep_unknown_quota_affinity && candidate.quota == QuotaState::Unknown
        })
    }

    /// A linked zero is measured; a missing SIWC estimate is not exhaustion.
    fn quota_lead_over_warm_member(&self, owner_id: &str, other: u64, now_ms: u64) -> bool {
        match self.fresh_quota_observation(owner_id, now_ms) {
            Some(remaining) => {
                remaining <= self.warm_quota_low_water(owner_id)
                    && other.saturating_sub(remaining) >= MATERIAL_QUOTA_LEAD_BASIS_POINTS
            }
            None => !self.uses_linked_siwc_quota(owner_id),
        }
    }

    fn in_ordinary_quota_band(remaining: Option<u64>, best: u64) -> bool {
        remaining.is_some_and(|value| best.saturating_sub(value) < QUOTA_SWITCH_MARGIN_BASIS_POINTS)
    }

    fn protects_warm_quota(
        &self,
        request: &RotationRequest,
        candidate_id: &str,
        now_ms: u64,
    ) -> bool {
        if self.is_primary_soft_preference(request, candidate_id) {
            return true;
        }
        // A spare that served this chat can stay warm on an indirect estimate
        // while its original owner waits for quota. Load allowance stays primary-only.
        request.operation == RotationOperation::Text
            && request.owner.is_none()
            && request.warm_fallbacks.iter().any(|id| id == candidate_id)
            && self.uses_linked_siwc_quota(candidate_id)
            && request.preferred.as_deref().is_some_and(|owner| {
                matches!(
                    self.candidate_availability(request, owner, now_ms),
                    CandidateAvailability::Blocked(CandidateBlockReason::QuotaExhausted)
                        | CandidateAvailability::WaitUntil {
                            reason: CandidateBlockReason::RateLimited
                                | CandidateBlockReason::QuotaExhausted
                                | CandidateBlockReason::LinkedQuotaExhausted,
                            ..
                        }
                )
            })
    }

    fn within_quota_band(
        &self,
        request: &RotationRequest,
        candidate_id: &str,
        best: u64,
        now_ms: u64,
    ) -> bool {
        Self::in_ordinary_quota_band(self.fresh_quota_remaining(candidate_id, now_ms), best)
            || (self.protects_warm_quota(request, candidate_id, now_ms)
                && !self.quota_lead_over_warm_member(candidate_id, best, now_ms))
    }

    /// Follow a successful resource rebalance, not a temporary load spillover.
    /// Use the admission margins and fresh observations rather than request
    /// completion order to decide whether the durable cache owner should move.
    pub(crate) fn has_material_resource_lead(
        &self,
        candidate_id: &str,
        owner_id: &str,
        now_ms: u64,
    ) -> bool {
        if !self.mode.is_adaptive() {
            return false;
        }
        match self.fresh_quota_remaining(candidate_id, now_ms) {
            Some(remaining) => self.quota_lead_over_warm_member(owner_id, remaining, now_ms),
            None if self.fresh_quota_remaining(owner_id, now_ms).is_some() => false,
            None => match (
                self.fresh_provider_credits(candidate_id, now_ms),
                self.fresh_provider_credits(owner_id, now_ms),
            ) {
                (Some(credits), Some(owner_credits)) => {
                    credits.saturating_sub(owner_credits)
                        >= PROVIDER_CREDIT_SWITCH_MARGIN_MICRO_UNITS
                }
                (Some(_), None) => true,
                _ => false,
            },
        }
    }

    fn least_loaded_group(&self, ready_candidates: &[ReadyCandidate]) -> Vec<ReadyCandidate> {
        let compare_load = |left: &ReadyCandidate, right: &ReadyCandidate| {
            (u64::from(left.in_flight) * u64::from(right.effective_capacity))
                .cmp(&(u64::from(right.in_flight) * u64::from(left.effective_capacity)))
        };
        let Some(best) = ready_candidates
            .iter()
            .min_by(|left, right| compare_load(left, right))
        else {
            return Vec::new();
        };
        ready_candidates
            .iter()
            .filter(|candidate| compare_load(candidate, best).is_eq())
            .cloned()
            .collect()
    }

    fn cache_aware_load_group(
        &self,
        ready: &[ReadyCandidate],
        request: &RotationRequest,
    ) -> Vec<ReadyCandidate> {
        let mut candidates = self.least_loaded_group(ready);
        let Some(least_loaded) = candidates.first() else {
            return candidates;
        };
        let Some(preferred_id) = request.preferred.as_deref() else {
            return candidates;
        };
        let Some(preferred) = ready
            .iter()
            .find(|candidate| !candidate.recovery && candidate.id == preferred_id)
        else {
            return candidates;
        };

        // Keep a warm member eligible with at most one extra existing request
        // relative to the least normalized load. Readiness already enforces
        // physical capacity; quota, credits and soft health still filter this
        // group below. Do not queue or relax limits just to preserve a cache.
        let preferred_load = u64::from(
            preferred
                .in_flight
                .saturating_sub(CACHE_AFFINITY_EXTRA_REQUESTS),
        ) * u64::from(least_loaded.effective_capacity);
        let baseline_load =
            u64::from(least_loaded.in_flight) * u64::from(preferred.effective_capacity);
        if preferred_load <= baseline_load
            && !candidates
                .iter()
                .any(|candidate| candidate.id == preferred.id)
        {
            candidates.push(preferred.clone());
        }
        candidates
    }

    #[cfg(test)]
    pub(super) fn selection_group(
        &self,
        ready: &[ReadyCandidate],
        request: &RotationRequest,
        now_ms: u64,
    ) -> Vec<ReadyCandidate> {
        self.selection_group_observed(ready, request, now_ms, |_, _| {})
            .0
    }

    fn selection_group_observed(
        &self,
        ready: &[ReadyCandidate],
        request: &RotationRequest,
        now_ms: u64,
        mut observe: impl FnMut(RotationDecisionStageKind, &[ReadyCandidate]),
    ) -> (Vec<ReadyCandidate>, Option<RotationSelectionReason>) {
        // Exploration is arbitrated across the runtime, not separately for
        // each priority/model. A lower-priority due source must not starve.
        let recovery = ready
            .iter()
            .filter(|candidate| candidate.recovery)
            .min_by_key(|candidate| (candidate.due_at_ms, &candidate.id));
        if let Some(candidate) = recovery.filter(|_| self.mode != RotationMode::Failover) {
            let group = vec![candidate.clone()];
            observe(RotationDecisionStageKind::Recovery, &group);
            return (group, None);
        }
        match self.mode {
            RotationMode::Failover => {
                let group = ready
                    .iter()
                    .min_by(|left, right| {
                        right
                            .priority
                            .cmp(&left.priority)
                            .then_with(|| left.id.cmp(&right.id))
                    })
                    .cloned()
                    .into_iter()
                    .collect::<Vec<_>>();
                observe(RotationDecisionStageKind::ManualOrder, &group);
                (group, None)
            }
            RotationMode::RoundRobin | RotationMode::WeightedRoundRobin => (ready.to_vec(), None),
            RotationMode::Automatic | RotationMode::SubscriptionExpiry => {
                // Independent work may prefer an unreported SIWC plan before
                // comparing expiry, load, or headroom. Ready warm routes keep
                // the existing cache policy, including response-owner probes.
                let prioritized = (self.mode == RotationMode::Automatic
                    && Self::independent_request(ready, request)
                    && ready.iter().any(|candidate| candidate.siwc_plan_unreported)
                    && ready
                        .iter()
                        .any(|candidate| !candidate.siwc_plan_unreported))
                .then(|| {
                    ready
                        .iter()
                        .filter(|candidate| candidate.siwc_plan_unreported)
                        .cloned()
                        .collect::<Vec<_>>()
                });
                let plan_priority = prioritized.as_ref().map(|group| {
                    observe(RotationDecisionStageKind::SubscriptionPlan, group);
                    RotationSelectionReason::SubscriptionPlan
                });
                let ready = prioritized.as_deref().unwrap_or(ready);
                let load_group = self.cache_aware_load_group(ready, request);
                let resource_group = self.resource_group(load_group.clone(), request, now_ms);
                let candidates = self.soft_health_group(resource_group.clone());
                // If ordinary ranking removes all warm routes, compare resource
                // headroom against the actual expiry replacements. An unrelated
                // distant quota leader cannot justify a weaker cold replacement.
                let expiry_ready = Self::independent_request(&candidates, request).then(|| {
                    self.soft_health_group(
                        ready
                            .iter()
                            .filter(|candidate| !Self::warm_candidate(candidate, request))
                            .cloned()
                            .collect(),
                    )
                });
                if let Some(mut healthy) = expiry_ready
                    && let Some(mut group) = self.expiry_priority_group(&healthy, now_ms)
                {
                    let mut headroom = self.cold_expiry_headroom(&healthy, &group, now_ms);
                    let mut ranked_by_expiry = true;
                    if let Some(retained) = &headroom {
                        let dated = self.expiry_priority_group(retained, now_ms);
                        ranked_by_expiry = retained.len() > 1 && dated.is_some();
                        group = dated.unwrap_or_else(|| retained.clone());
                    }
                    let reconsidered = self
                        .soft_health_group(load_group.clone())
                        .into_iter()
                        .filter(|candidate| {
                            Self::warm_candidate(candidate, request)
                                && !resource_group
                                    .iter()
                                    .any(|member| member.id == candidate.id)
                        })
                        .collect::<Vec<_>>();
                    // Only resource-rejected warm routes can be reconsidered;
                    // availability, global load and health exclusions still hold.
                    healthy.extend(reconsidered.iter().cloned());
                    group.extend(reconsidered.iter().cloned());
                    if !Self::independent_request(ready, request) {
                        for (stage, retained) in [
                            (RotationDecisionStageKind::ParallelLoad, &load_group),
                            (RotationDecisionStageKind::Health, &reconsidered),
                        ] {
                            // Keep provisional resource exclusions out of the
                            // trace: the actual expiry comparison happens below.
                            // Cold replacements still use expiry before load.
                            let remaining = ready
                                .iter()
                                .filter(|candidate| {
                                    !Self::warm_candidate(candidate, request)
                                        || retained.iter().any(|member| member.id == candidate.id)
                                })
                                .cloned()
                                .collect::<Vec<_>>();
                            observe(stage, &remaining);
                        }
                    }
                    observe(RotationDecisionStageKind::Health, &healthy);
                    if let Some(retained) = &mut headroom {
                        retained.extend(reconsidered.iter().cloned());
                        observe(RotationDecisionStageKind::ResourceHeadroom, retained);
                    }
                    if ranked_by_expiry {
                        observe(RotationDecisionStageKind::SubscriptionExpiry, &group);
                    }
                    let mut candidates = self.cache_aware_load_group(&group, request);
                    observe(RotationDecisionStageKind::ParallelLoad, &candidates);
                    if !reconsidered.is_empty() || !ranked_by_expiry {
                        candidates = self.resource_group(candidates, request, now_ms);
                        observe(RotationDecisionStageKind::ResourceHeadroom, &candidates);
                        candidates = self.soft_health_group(candidates);
                        observe(RotationDecisionStageKind::Health, &candidates);
                    }
                    if ranked_by_expiry && Self::independent_request(&candidates, request) {
                        for candidate in &mut candidates {
                            candidate.weight = candidate
                                .weight
                                .saturating_mul(self.expiry_weight(&candidate.id, now_ms));
                        }
                    }
                    let reason = if ranked_by_expiry {
                        RotationSelectionReason::SubscriptionExpiry
                    } else {
                        RotationSelectionReason::QuotaHeadroom
                    };
                    return (candidates, plan_priority.or(Some(reason)));
                }
                observe(RotationDecisionStageKind::ParallelLoad, &load_group);
                observe(RotationDecisionStageKind::ResourceHeadroom, &resource_group);
                observe(RotationDecisionStageKind::Health, &candidates);
                (candidates, plan_priority)
            }
        }
    }

    fn independent_request(ready: &[ReadyCandidate], request: &RotationRequest) -> bool {
        request.owner.is_none()
            && !ready
                .iter()
                .any(|candidate| Self::warm_candidate(candidate, request))
    }

    fn warm_candidate(candidate: &ReadyCandidate, request: &RotationRequest) -> bool {
        request.preferred.as_deref() == Some(candidate.id.as_str())
            || request.warm_fallbacks.contains(&candidate.id)
    }

    fn resource_group(
        &self,
        mut candidates: Vec<ReadyCandidate>,
        request: &RotationRequest,
        now_ms: u64,
    ) -> Vec<ReadyCandidate> {
        let best_quota = candidates
            .iter()
            .filter_map(|candidate| self.fresh_quota_remaining(&candidate.id, now_ms))
            .max();
        if let Some(best_quota) = best_quota {
            let rebalance_owner = request
                .preferred
                .iter()
                .chain(&request.warm_fallbacks)
                .map(String::as_str)
                .find(|id| {
                    candidates.iter().any(|candidate| candidate.id == *id)
                        && self.protects_warm_quota(request, id, now_ms)
                })
                .filter(|id| !self.within_quota_band(request, id, best_quota, now_ms));
            candidates.retain(|candidate| {
                self.within_quota_band(request, &candidate.id, best_quota, now_ms)
                    && rebalance_owner.is_none_or(|owner| {
                        self.has_material_resource_lead(&candidate.id, owner, now_ms)
                    })
            });
        } else if let Some(best_credits) = candidates
            .iter()
            .filter_map(|candidate| self.fresh_provider_credits(&candidate.id, now_ms))
            .max()
        {
            candidates.retain(|candidate| {
                self.fresh_provider_credits(&candidate.id, now_ms)
                    .is_some_and(|credits| {
                        credits == best_credits
                            || (request.preferred.as_deref() == Some(candidate.id.as_str())
                                && best_credits.saturating_sub(credits)
                                    < PROVIDER_CREDIT_SWITCH_MARGIN_MICRO_UNITS)
                    })
            });
        }
        candidates
    }

    fn expiry_weight(&self, candidate_id: &str, now_ms: u64) -> u32 {
        self.candidates
            .get(candidate_id)
            .and_then(|runtime| runtime.candidate.spend_deadline)
            .zip(self.fresh_quota_remaining(candidate_id, now_ms))
            .map_or(1, |(deadline, remaining)| {
                deadline.rotation_weight(remaining, now_ms)
            })
    }

    fn expiry_priority_group(
        &self,
        candidates: &[ReadyCandidate],
        now_ms: u64,
    ) -> Option<Vec<ReadyCandidate>> {
        let group = |candidate: &ReadyCandidate| self.expiry_priority_key(&candidate.id, now_ms);
        let first = candidates.iter().filter_map(group).min()?;
        Some(
            candidates
                .iter()
                .filter(|candidate| group(candidate) == Some(first))
                .cloned()
                .collect(),
        )
    }

    /// Only an indirect, near-empty estimate can lose expiry priority.
    /// Compare against this request's healthy cold replacements, not global pool capacity.
    fn cold_expiry_headroom(
        &self,
        healthy: &[ReadyCandidate],
        nearest: &[ReadyCandidate],
        now_ms: u64,
    ) -> Option<Vec<ReadyCandidate>> {
        if self.mode != RotationMode::Automatic || healthy.len() < 2 {
            return None;
        }
        let low_estimate = |candidate: &ReadyCandidate| {
            if !self.uses_linked_siwc_quota(&candidate.id) {
                return None;
            }
            self.fresh_quota_observation(&candidate.id, now_ms)
                .filter(|remaining| *remaining <= SIWC_LINKED_QUOTA_LOW_WATER_BASIS_POINTS)
        };
        let lowest = nearest.iter().filter_map(low_estimate).min()?;
        let best = healthy
            .iter()
            .filter_map(|candidate| self.fresh_quota_remaining(&candidate.id, now_ms))
            .max()?;
        let enough_lead = |low| best.saturating_sub(low) >= MATERIAL_QUOTA_LEAD_BASIS_POINTS;
        if !enough_lead(lowest) {
            return None;
        }
        // Leaving the whole nearest band requires the actual replacement to
        // improve on every displaced member, not just share a pool with one that can.
        let replacement_floor = nearest.iter().try_fold(0, |floor, candidate| {
            let low = low_estimate(candidate).filter(|&low| enough_lead(low))?;
            Some(floor.max(low + MATERIAL_QUOTA_LEAD_BASIS_POINTS))
        });
        Some(
            healthy
                .iter()
                .filter(|candidate| match replacement_floor {
                    Some(floor) => self
                        .fresh_quota_remaining(&candidate.id, now_ms)
                        .is_some_and(|remaining| remaining >= floor),
                    None => !low_estimate(candidate).is_some_and(enough_lead),
                })
                .cloned()
                .collect(),
        )
    }

    pub(crate) fn expiry_priority_key(&self, candidate_id: &str, now_ms: u64) -> Option<u64> {
        // Date groups order independent work even when spending pressure is
        // neutral. Reset inventory changes shares within a group, not its rank.
        let deadline = self
            .candidates
            .get(candidate_id)?
            .candidate
            .spend_deadline?;
        self.fresh_quota_remaining(candidate_id, now_ms)?;
        let band = deadline.expiry_group(now_ms)?;
        Some(if self.mode == RotationMode::SubscriptionExpiry {
            deadline.expires_at_ms
        } else {
            band
        })
    }

    fn soft_health_group(&self, mut candidates: Vec<ReadyCandidate>) -> Vec<ReadyCandidate> {
        let Some(best_failure_score) = candidates
            .iter()
            .map(|candidate| candidate.failure_score_milli)
            .min()
        else {
            return candidates;
        };
        // Compare all members with one baseline. Pairwise switch margins do
        // not define a transitive ordering and can make selection depend on IDs.
        candidates.retain(|candidate| {
            candidate
                .failure_score_milli
                .saturating_sub(best_failure_score)
                < HEALTH_FAILURE_SWITCH_MARGIN_MILLI
        });
        let fastest = candidates
            .iter()
            .filter_map(|candidate| candidate.first_output_latency_ms)
            .map(|latency| latency.max(1))
            .min();
        if let Some(fastest) = fastest {
            candidates.retain(|candidate| {
                // Missing measurements remain eligible for ordinary rotation.
                candidate.first_output_latency_ms.is_none_or(|latency| {
                    u128::from(latency.max(1)) * 1_000
                        < u128::from(fastest)
                            * u128::from(1_000 + HEALTH_LATENCY_SWITCH_MARGIN_MILLI)
                })
            });
        }
        candidates
    }

    pub(super) fn mutable_availability(
        &self,
        runtime: &CandidateRuntime,
        route_key: &str,
        now_ms: u64,
    ) -> CandidateAvailability {
        match runtime.candidate.auth {
            AuthState::Ready => {}
            AuthState::NeedsRefresh => {
                return CandidateAvailability::Blocked(CandidateBlockReason::AuthRequired);
            }
            AuthState::Blocked => {
                return CandidateAvailability::Blocked(CandidateBlockReason::AuthBlocked);
            }
        }
        if runtime
            .candidate
            .quota_limit_blocks(now_ms, self.quota_stale_after_ms)
        {
            return CandidateAvailability::Blocked(CandidateBlockReason::AccountQuotaLimit);
        }
        let mut earliest_wait = runtime
            .candidate
            .linked_quota_wait_until(now_ms, self.quota_stale_after_ms)
            .map(|until| (until, CandidateBlockReason::LinkedQuotaExhausted));
        match runtime.candidate.quota {
            QuotaState::CreditFallback { .. }
                if self
                    .fresh_provider_credits(&runtime.candidate.id, now_ms)
                    .is_some() => {}
            QuotaState::Exhausted {
                reset_at_ms: Some(reset_at_ms),
            }
            | QuotaState::CreditFallback {
                reset_at_ms: Some(reset_at_ms),
            } if reset_at_ms > now_ms => {
                earliest_wait = Some((reset_at_ms, CandidateBlockReason::QuotaExhausted));
            }
            QuotaState::Exhausted { .. } | QuotaState::CreditFallback { .. } => {
                return CandidateAvailability::Blocked(CandidateBlockReason::QuotaExhausted);
            }
            QuotaState::Unknown | QuotaState::Available | QuotaState::Stale => {}
        }
        let model_route_rate = runtime
            .candidate
            .route_rates
            .get(route_key)
            .copied()
            .unwrap_or(runtime.candidate.rate);
        for rate in [runtime.candidate.rate, model_route_rate] {
            if let RateState::Limited { not_before_ms } = rate
                && not_before_ms > now_ms
                && earliest_wait.is_none_or(|(at, _)| not_before_ms > at)
            {
                earliest_wait = Some((not_before_ms, CandidateBlockReason::RateLimited));
            }
        }
        let circuit = self
            .circuits
            .get(&(runtime.candidate.id.clone(), route_key.to_owned()));
        if let Some(not_before_ms) = circuit
            .and_then(|state| state.not_before_ms)
            .filter(|at| *at > now_ms)
            && earliest_wait
                .is_none_or(|(previous_deadline_ms, _)| not_before_ms > previous_deadline_ms)
        {
            earliest_wait = Some((not_before_ms, CandidateBlockReason::CircuitOpen));
        }
        if let Some((at_ms, reason)) = earliest_wait {
            return CandidateAvailability::WaitUntil { at_ms, reason };
        }
        if self.runtime_capacity_full()
            || self.physical_capacity_full(&runtime.candidate.capacity_key)
        {
            return CandidateAvailability::Busy(CandidateBlockReason::CapacityBusy);
        }
        let recovery = match circuit.map(|state| state.state).unwrap_or_default() {
            CircuitState::Closed => false,
            CircuitState::Degraded | CircuitState::Open => {
                if circuit.is_some_and(|state| state.half_open_lease.is_some())
                    || self.recovery_in_flight >= self.recovery_policy.max_in_flight
                {
                    return CandidateAvailability::Busy(CandidateBlockReason::RecoveryBusy);
                }
                true
            }
            CircuitState::HalfOpen => {
                return CandidateAvailability::Busy(CandidateBlockReason::RecoveryBusy);
            }
        };
        if runtime.route_capacity_full() {
            return CandidateAvailability::Busy(CandidateBlockReason::CapacityBusy);
        }
        CandidateAvailability::Ready { recovery }
    }

    pub(super) fn ready_candidates(
        &self,
        request: &RotationRequest,
        now_ms: u64,
    ) -> Vec<ReadyCandidate> {
        self.collect_ready_members(
            self.request_availability(request, now_ms),
            &request.route_key,
            now_ms,
        )
    }

    fn collect_ready_members<'a>(
        &self,
        availability: impl Iterator<Item = (&'a str, CandidateAvailability)>,
        route_key: &str,
        now_ms: u64,
    ) -> Vec<ReadyCandidate> {
        let mut members = BTreeMap::new();
        for (id, availability) in availability {
            let CandidateAvailability::Ready { recovery } = availability else {
                continue;
            };
            let Some(candidate) = self.candidate(id) else {
                continue;
            };
            // The first compatible route represents the physical member.
            members
                .entry(candidate.capacity_key.as_str())
                .or_insert_with(|| self.ready_member(candidate, route_key, recovery, now_ms));
        }
        members.into_values().collect()
    }

    fn ready_member(
        &self,
        candidate: &RotationCandidate,
        route_key: &str,
        recovery: bool,
        now_ms: u64,
    ) -> ReadyCandidate {
        let key = (candidate.id.clone(), route_key.to_owned());
        let health = self.health.get(&key);
        ReadyCandidate {
            id: candidate.id.clone(),
            capacity_key: candidate.capacity_key.clone(),
            in_flight: self.capacity_in_flight(&candidate.capacity_key),
            effective_capacity: self.effective_capacity(&candidate.capacity_key),
            priority: candidate.priority,
            weight: if self.mode == RotationMode::RoundRobin {
                1
            } else {
                candidate.weight
            },
            recovery,
            siwc_plan_unreported: candidate.siwc_plan_unreported,
            due_at_ms: self
                .circuits
                .get(&key)
                .and_then(|circuit| circuit.not_before_ms),
            failure_score_milli: health
                .map_or(0, |health| self.decayed_failure_score(health, now_ms)),
            first_output_latency_ms: health
                .filter(|health| {
                    health.latency_window.has_sufficient_measurements(now_ms)
                        && health.latency_observed_at_ms.is_some_and(|observed_at_ms| {
                            observed_at_ms <= now_ms
                                && now_ms - observed_at_ms <= HEALTH_HALF_LIFE_MS
                        })
                })
                .and_then(|health| health.first_output_latency_ms),
        }
    }

    fn rotation_score(&self, route_key: &str, member: &ReadyCandidate, round: WeightRound) -> i64 {
        let credit = self
            .rotation_credit
            .get(&(route_key.to_owned(), member.capacity_key.clone()))
            .copied()
            .unwrap_or_default();
        round.score(credit, member.weight)
    }

    fn choose_weighted(
        &self,
        route_key: &str,
        candidates: &[ReadyCandidate],
    ) -> Option<ReadyCandidate> {
        if candidates.iter().all(|candidate| candidate.recovery) {
            return candidates
                .iter()
                .min_by(|left, right| {
                    left.due_at_ms
                        .unwrap_or_default()
                        .cmp(&right.due_at_ms.unwrap_or_default())
                        .then_with(|| right.id.cmp(&left.id))
                })
                .cloned();
        }
        let round = WeightRound::new(candidates);
        candidates
            .iter()
            .max_by_key(|&member| {
                let priority = if self.mode == RotationMode::WeightedRoundRobin {
                    member.priority
                } else {
                    0
                };
                (
                    self.rotation_score(route_key, member, round),
                    priority,
                    Reverse(member.id.as_str()),
                )
            })
            .cloned()
    }

    pub(super) fn advance_rotation_state(
        &mut self,
        route_key: &str,
        candidates: &[ReadyCandidate],
        selected_candidate_id: &str,
        advance_round_robin_cursor: bool,
    ) {
        if self.mode == RotationMode::RoundRobin {
            if advance_round_robin_cursor
                && let Some(candidate) = candidates
                    .iter()
                    .find(|candidate| candidate.id == selected_candidate_id)
            {
                let cursor = self
                    .round_robin_cursor
                    .entry(route_key.to_owned())
                    .or_default();
                cursor.capacity_key.clone_from(&candidate.capacity_key);
                cursor.priority = candidate.priority;
                cursor
                    .last_turn
                    .insert(candidate.capacity_key.clone(), self.next_lease_id);
            }
            return;
        }
        // A forced turn has no competing shares. Freeze credit for members
        // outside this request; configuration changes retire obsolete entries.
        if candidates.len() < 2 {
            return;
        }
        let round = WeightRound::new(candidates);
        for candidate in candidates {
            let credit_key = (route_key.to_owned(), candidate.capacity_key.clone());
            let candidate_credit = self.rotation_credit.entry(credit_key).or_default();
            let score = round.score(*candidate_credit, candidate.weight);
            let next_credit = if candidate.id == selected_candidate_id {
                score.saturating_sub(round.total)
            } else {
                score
            };
            *candidate_credit = round.bound(next_credit);
        }
    }
}
