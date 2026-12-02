//! Read projections of the same admission state used by request selection.

use super::*;
use crate::scheduler::rotation::{CandidateAvailability, CandidateBlockReason};

impl PoolScheduler {
    pub(crate) fn all_capacity_reserved(&mut self) -> bool {
        // Candidate changes are projected lazily. An empty/stale rotation registry
        // must never turn a newly configured, free route into a false reject.
        self.sync_all_rotation_candidates();
        self.rotation.all_capacity_reserved()
    }

    /// Recheck admission-only permission and evidence for a reserved route.
    /// The rotation engine checks auth/quota/rate/circuit generations separately;
    /// this closes the gap for an intervening Auth fence, capability removal
    /// or a newly protected quota reserve before the actual wire dispatch.
    pub(crate) fn dispatch_visible(
        &self,
        candidate_id: &str,
        model: &str,
        protocols: &[WireApi],
        scope: &CandidateScope,
        now_ms: u64,
    ) -> bool {
        self.candidates.get(candidate_id).is_some_and(|candidate| {
            self.rotation_visible(candidate, model, protocols, scope, now_ms)
        })
    }

    pub(crate) fn admission_ready_for(
        &mut self,
        selection_request: SelectionRequest<'_>,
        operation: RotationOperation,
    ) -> bool {
        self.has_availability_for(selection_request, operation, |availability| {
            matches!(availability, CandidateAvailability::Ready { .. })
        })
    }

    pub(super) fn retain_free_lanes(&self, request: &mut RotationRequest) {
        if let Some(allowed) = &mut request.allowed_candidates {
            let lane = request.operation.into();
            allowed.retain(|id| self.lane_allows(&self.candidates[id], lane));
        }
    }

    pub(super) fn model_operation(model: &str) -> RotationOperation {
        if crate::runtime::is_image_model_id(model) {
            RotationOperation::Image
        } else {
            RotationOperation::Text
        }
    }

    pub(crate) fn capacity_blocked_for(
        &mut self,
        selection_request: SelectionRequest<'_>,
        operation: RotationOperation,
    ) -> bool {
        self.has_availability_for(selection_request, operation, |availability| {
            matches!(availability, CandidateAvailability::Busy(_))
        })
    }

    /// Another principal has the turn. A free or occupied route can still queue.
    pub(crate) fn can_wait_for_turn(
        &mut self,
        selection_request: SelectionRequest<'_>,
        operation: RotationOperation,
    ) -> bool {
        self.has_availability_for(selection_request, operation, |availability| {
            matches!(
                availability,
                CandidateAvailability::Ready { .. } | CandidateAvailability::Busy(_)
            )
        })
    }

    fn has_availability_for(
        &mut self,
        selection_request: SelectionRequest<'_>,
        operation: RotationOperation,
        matches: impl Fn(CandidateAvailability) -> bool,
    ) -> bool {
        self.prepare_rotation_request(&selection_request, operation)
            .is_some_and(|projected| {
                self.projected_availability(&projected, selection_request.now_ms)
                    .any(|(_, availability)| matches(availability))
            })
    }

    fn projected_availability<'a>(
        &'a self,
        request: &'a RotationRequest,
        now_ms: u64,
    ) -> impl Iterator<Item = (&'a RuntimeCandidate, CandidateAvailability)> + 'a {
        let lane = request.operation.into();
        self.rotation
            .request_availability(request, now_ms)
            .filter_map(move |(id, availability)| {
                let candidate = self.candidates.get(id)?;
                // Engine settlement can precede release of the physical slot.
                let availability = match availability {
                    CandidateAvailability::Ready { .. } if !self.lane_allows(candidate, lane) => {
                        CandidateAvailability::Busy(CandidateBlockReason::CapacityBusy)
                    }
                    availability => availability,
                };
                Some((candidate, availability))
            })
    }

    pub(crate) fn recovery_retry_at_for(
        &mut self,
        selection_request: SelectionRequest<'_>,
        operation: RotationOperation,
    ) -> Option<u64> {
        let projected = self.prepare_rotation_request(&selection_request, operation)?;
        let mut next_wakeup: Option<u64> = None;
        for (_, availability) in self.projected_availability(&projected, selection_request.now_ms) {
            match availability {
                CandidateAvailability::Ready { .. } => return Some(selection_request.now_ms),
                CandidateAvailability::WaitUntil { at_ms, .. } => {
                    next_wakeup = Some(next_wakeup.map_or(at_ms, |next| next.min(at_ms)));
                }
                _ => {}
            }
        }
        next_wakeup
    }

    pub fn earliest_retry_at(&mut self, selection_request: SelectionRequest<'_>) -> Option<u64> {
        let operation = Self::model_operation(selection_request.model);
        self.earliest_retry_at_for(selection_request, operation)
    }

    pub(crate) fn earliest_retry_at_for(
        &mut self,
        selection_request: SelectionRequest<'_>,
        operation: RotationOperation,
    ) -> Option<u64> {
        let projected = self.prepare_rotation_request(&selection_request, operation)?;
        self.rotation
            .next_wakeup(&projected, selection_request.now_ms)
    }

    #[cfg(test)]
    pub(crate) fn all_applicable_cooldown(
        &mut self,
        selection_request: SelectionRequest<'_>,
    ) -> Option<(u64, CooldownReason)> {
        let operation = Self::model_operation(selection_request.model);
        self.all_applicable_cooldown_for(selection_request, operation)
    }

    pub(crate) fn all_applicable_cooldown_for(
        &mut self,
        selection_request: SelectionRequest<'_>,
        operation: RotationOperation,
    ) -> Option<(u64, CooldownReason)> {
        let projected = self.prepare_rotation_request(&selection_request, operation)?;
        let mut deadline: Option<u64> = None;
        let mut reason = CooldownReason::RateLimit;
        for (candidate, availability) in
            self.projected_availability(&projected, selection_request.now_ms)
        {
            match availability {
                CandidateAvailability::WaitUntil {
                    at_ms,
                    reason: block,
                } => {
                    deadline =
                        Some(deadline.map_or(at_ms, |known_deadline| known_deadline.min(at_ms)));
                    let next_reason = match block {
                        CandidateBlockReason::CircuitOpen => CooldownReason::Transient,
                        CandidateBlockReason::QuotaExhausted
                        | CandidateBlockReason::LinkedQuotaExhausted => CooldownReason::Mandatory,
                        _ => self.cooldown_reason_for(
                            candidate,
                            selection_request.model,
                            selection_request.now_ms,
                        ),
                    };
                    reason = Self::aggregate_cooldown_reason(reason, next_reason);
                }
                CandidateAvailability::Ready { .. } | CandidateAvailability::Busy(_) => {
                    return None;
                }
                CandidateAvailability::Blocked(_) => {}
            }
        }
        deadline.map(|at| (at, reason))
    }

    pub(super) fn is_eligible(
        &mut self,
        candidate_id: &str,
        model: &str,
        protocols: &[WireApi],
        scope: &CandidateScope,
        now_ms: u64,
    ) -> bool {
        if !self.dispatch_visible(candidate_id, model, protocols, scope, now_ms) {
            return false;
        }
        self.sync_all_rotation_candidates();
        let candidate_request = self.rotation_request(
            None,
            Some(candidate_id),
            model,
            Self::model_operation(model),
            BTreeSet::from([candidate_id.to_owned()]),
        );
        matches!(
            self.rotation
                .candidate_availability(&candidate_request, candidate_id, now_ms),
            CandidateAvailability::Ready { .. }
        )
    }
}

impl PoolScheduler {
    pub(super) fn cooldown_reason_for(
        &self,
        candidate: &RuntimeCandidate,
        model: &str,
        now_ms: u64,
    ) -> CooldownReason {
        let mut reason = None;
        for (candidate_model, retry_at) in &candidate.cooldowns {
            if *retry_at <= now_ms
                || (candidate_model.as_str() != "*" && !candidate_model.eq_ignore_ascii_case(model))
            {
                continue;
            }
            let candidate_reason = self
                .cooldown_metadata
                .get(&(candidate.id.clone(), candidate_model.clone()))
                .and_then(|metadata| metadata.reason)
                .unwrap_or(CooldownReason::Transient);
            reason = Some(Self::aggregate_cooldown_reason(
                reason.unwrap_or(CooldownReason::RateLimit),
                candidate_reason,
            ));
        }
        reason.unwrap_or(CooldownReason::Transient)
    }

    pub(super) fn aggregate_cooldown_reason(
        existing_reason: CooldownReason,
        incoming: CooldownReason,
    ) -> CooldownReason {
        match (existing_reason, incoming) {
            (CooldownReason::Mandatory, _) | (_, CooldownReason::Mandatory) => {
                CooldownReason::Mandatory
            }
            (CooldownReason::Transient, _) | (_, CooldownReason::Transient) => {
                CooldownReason::Transient
            }
            (CooldownReason::QuotaExhausted, _) | (_, CooldownReason::QuotaExhausted) => {
                CooldownReason::QuotaExhausted
            }
            _ => CooldownReason::RateLimit,
        }
    }
}
