//! Read projections of the same admission state used by request selection.

use super::*;
use crate::scheduler::rotation::{CandidateAvailability, CandidateBlockReason};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AdmissionMiss {
    Unavailable,
    Capacity { retry_at_ms: Option<u64> },
}

impl PoolScheduler {
    /// Waiting is optional, never a reservation. Only an actual large-prefix
    /// read and an otherwise admissible but full owner justify delaying a spare.
    pub(crate) fn busy_cache_owner(
        &mut self,
        query: SelectionQuery<'_>,
        operation: RotationOperation,
    ) -> bool {
        let now = query.request.now_ms;
        let Some(key) = query.request.prompt_affinity_key else {
            return false;
        };
        if !self.rotation.mode().is_adaptive() || !query.initial_unowned_text(operation) {
            return false;
        }
        let Some((id, _)) = self.prompt_affinity.get_with_expiry(key, now) else {
            return false;
        };
        if self.prompt_affinity.read_units(key, id, now) == 0
            || self
                .rotation
                .candidate(id)
                .is_none_or(|member| self.rotation.capacity_in_flight(&member.capacity_key) == 0)
        {
            return false;
        }
        let Some(request) = self.prepare_rotation_request(&query, operation) else {
            return false;
        };
        if request.cache_read_units == 0 {
            return false;
        }
        let mut busy = false;
        let mut spare = false;
        for (member, availability) in self.projected_availability(&request, now) {
            if request.preferred.as_ref() == Some(&member.id) {
                busy =
                    availability == CandidateAvailability::Busy(CandidateBlockReason::CapacityBusy);
            } else if matches!(
                availability,
                CandidateAvailability::Ready { recovery: false }
            ) {
                spare = true;
            }
            if busy && spare {
                return true;
            }
        }
        false
    }

    pub(crate) fn all_capacity_reserved(&mut self, now_ms: u64) -> bool {
        // Candidate changes are projected lazily. An empty/stale rotation registry
        // must never turn a newly configured, free route into a false reject.
        self.sync_all_rotation_candidates();
        self.rotation.all_capacity_reserved(now_ms)
    }

    /// Recheck structural permission for a reserved route before dispatch.
    /// Auth, quota, rate limits and circuits are checked by the rotation engine.
    pub(crate) fn dispatch_visible(
        &self,
        candidate_id: &str,
        model: &str,
        protocols: &[WireApi],
        scope: &CandidateScope,
        now_ms: u64,
    ) -> bool {
        self.candidates.get(candidate_id).is_some_and(|candidate| {
            self.rotation_visible(candidate, model, protocols, scope)
                && self
                    .allowed_supply(model, protocols, scope, now_ms)
                    .is_none_or(|kind| kind == candidate.supply_class())
        })
    }

    /// Check one preselected account without cloning the entire scheduler or
    /// constructing a management preview for every model. No turn is consumed.
    pub(crate) fn account_text_ready(
        &mut self,
        id: &str,
        model: &str,
        scope: &CandidateScope,
        now_ms: u64,
    ) -> bool {
        if !self.dispatch_visible(id, model, &[WireApi::Responses], scope, now_ms)
            || !self.candidates.get(id).is_some_and(|c| {
                c.kind == CandidateKind::OAuthAccount
                    && self.lane_allows(c, RotationOperation::Text.into())
            })
        {
            return false;
        }
        self.sync_all_rotation_candidates();
        let request = self.rotation_request(
            None,
            Some(id),
            model,
            RotationOperation::Text,
            BTreeSet::from([id.to_owned()]),
        );
        matches!(
            self.rotation.candidate_availability(&request, id, now_ms),
            CandidateAvailability::Ready { .. }
        )
    }

    pub(crate) fn admission_ready_for(
        &mut self,
        query: SelectionQuery<'_>,
        operation: RotationOperation,
    ) -> bool {
        self.prepare_rotation_request(&query, operation)
            .is_some_and(|projected| {
                self.projected_availability(&projected, query.request.now_ms)
                    .any(|(_, availability)| {
                        matches!(availability, CandidateAvailability::Ready { .. })
                    })
            })
    }

    pub(super) fn retain_free_lanes(
        &self,
        request: &mut RotationRequest,
        removed: impl FnMut(String),
    ) {
        if let Some(allowed) = &mut request.allowed_candidates {
            let lane = request.operation.into();
            allowed
                .extract_if(.., |id| !self.lane_allows(&self.candidates[id], lane))
                .for_each(removed);
        }
    }

    pub(super) fn model_operation(model: &str) -> RotationOperation {
        if crate::runtime::is_image_model_id(model) {
            RotationOperation::Image
        } else {
            RotationOperation::Text
        }
    }

    /// A ready route can queue only when another waiter has the turn.
    pub(crate) fn capacity_wait_for(
        &mut self,
        query: SelectionQuery<'_>,
        operation: RotationOperation,
        waiting_for_turn: bool,
    ) -> AdmissionMiss {
        let Some(projected) = self.prepare_rotation_request(&query, operation) else {
            return AdmissionMiss::Unavailable;
        };
        self.projected_capacity_wait(&projected, query.request.now_ms, waiting_for_turn)
    }

    pub(super) fn projected_capacity_wait(
        &self,
        request: &RotationRequest,
        now_ms: u64,
        waiting_for_turn: bool,
    ) -> AdmissionMiss {
        let mut can_wait = false;
        let mut retry_at_ms: Option<u64> = None;
        // A timed alternative can wake a capacity waiter, but cannot put it in
        // the queue on its own. Cooldown-only requests use recovery admission.
        for (_, availability) in self.projected_availability(request, now_ms) {
            match availability {
                CandidateAvailability::Busy(_) => can_wait = true,
                CandidateAvailability::Ready { .. } if waiting_for_turn => can_wait = true,
                CandidateAvailability::WaitUntil { at_ms, .. } if at_ms > now_ms => {
                    retry_at_ms = Some(retry_at_ms.map_or(at_ms, |next| next.min(at_ms)));
                }
                _ => {}
            }
        }
        if can_wait {
            AdmissionMiss::Capacity { retry_at_ms }
        } else {
            AdmissionMiss::Unavailable
        }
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
        query: SelectionQuery<'_>,
        operation: RotationOperation,
    ) -> Option<u64> {
        let projected = self.prepare_rotation_request(&query, operation)?;
        let now_ms = query.request.now_ms;
        let mut next_wakeup: Option<u64> = None;
        for (_, availability) in self.projected_availability(&projected, now_ms) {
            match availability {
                CandidateAvailability::Ready { .. } => return Some(now_ms),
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
        self.earliest_retry_at_for(selection_request.into(), operation)
    }

    pub(crate) fn earliest_retry_at_for(
        &mut self,
        query: SelectionQuery<'_>,
        operation: RotationOperation,
    ) -> Option<u64> {
        let projected = self.prepare_rotation_request(&query, operation)?;
        self.rotation.next_wakeup(&projected, query.request.now_ms)
    }

    #[cfg(test)]
    pub(crate) fn all_applicable_cooldown(
        &mut self,
        selection_request: SelectionRequest<'_>,
    ) -> Option<(u64, CooldownReason)> {
        let operation = Self::model_operation(selection_request.model);
        self.all_applicable_cooldown_for(selection_request.into(), operation)
    }

    pub(crate) fn all_applicable_cooldown_for(
        &mut self,
        query: SelectionQuery<'_>,
        operation: RotationOperation,
    ) -> Option<(u64, CooldownReason)> {
        let projected = self.prepare_rotation_request(&query, operation)?;
        let selection_request = &query.request;
        let mut deadline: Option<u64> = None;
        let mut reason: Option<CooldownReason> = None;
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
                            &candidate.id,
                            selection_request.model,
                            selection_request.now_ms,
                        ),
                    };
                    reason = Some(reason.map_or(next_reason, |known| known.shared(next_reason)));
                }
                CandidateAvailability::Ready { .. } | CandidateAvailability::Busy(_) => {
                    return None;
                }
                CandidateAvailability::Blocked(_) => {}
            }
        }
        deadline.zip(reason)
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
