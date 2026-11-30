use super::*;

const MAX_FALLBACK_RANKS: usize = 256;

impl RotationEngine {
    /// Inspect the same admission gates and selector used by dispatch. This
    /// method reads a fixed snapshot; it acquires no leases or recovery permits.
    pub fn decision_trace(&self, request: &RotationRequest, now_ms: u64) -> RotationDecisionTrace {
        let mut candidates = Vec::with_capacity(self.candidates.len());
        let availability = self.candidates.values().map(|runtime| {
            let candidate = &runtime.candidate;
            let availability = self.candidate_availability(request, &candidate.id, now_ms);
            candidates.push(self.candidate_decision(candidate, availability, request, now_ms));
            (candidate.id.as_str(), availability)
        });
        let ready = self.collect_ready_members(availability, &request.route_key, now_ms);
        let mut stages = vec![RotationDecisionStage {
            kind: RotationDecisionStageKind::Eligibility,
            remaining: candidates
                .iter()
                .filter(|candidate| candidate.availability == RotationDecisionAvailability::Ready)
                .count(),
        }];
        let observe = |kind, remaining: &[ReadyCandidate]| {
            let ids = remaining
                .iter()
                .map(|candidate| candidate.id.as_str())
                .collect::<BTreeSet<_>>();
            for candidate in &mut candidates {
                if candidate.eliminated_at.is_none()
                    && !ids.contains(candidate.candidate_id.as_str())
                {
                    candidate.eliminated_at = Some(kind);
                }
            }
            stages.push(RotationDecisionStage {
                kind,
                remaining: remaining.len(),
            });
        };
        let RankedCandidates {
            group, selected, ..
        } = self.rank_candidates_observed(ready, request, now_ms, observe);
        let weights = (self.mode.is_adaptive() || self.mode == RotationMode::WeightedRoundRobin)
            .then(|| WeightRound::new(&group));
        for candidate in &mut candidates {
            let Some(member) = group
                .iter()
                .find(|member| member.id == candidate.candidate_id)
            else {
                continue;
            };
            candidate.effective_weight = Some(member.weight);
            candidate.rotation_score =
                weights.map(|round| self.rotation_score(&request.route_key, member, round));
        }

        let selected_candidate_id = selected.as_ref().map(|member| member.id.clone());
        let mut next = selected;
        let mut fallback = request.clone();
        let mut rank = 1;
        // Bound repeated selection work on unusually large diagnostic pools.
        while let Some(member) = next.as_ref().filter(|_| rank <= MAX_FALLBACK_RANKS) {
            if let Some(candidate) = candidates
                .iter_mut()
                .find(|candidate| candidate.candidate_id == member.id)
            {
                candidate.fallback_rank = Some(rank);
            }
            for runtime in self
                .candidates
                .values()
                .filter(|runtime| runtime.candidate.capacity_key == member.capacity_key)
            {
                fallback.tried.insert(runtime.candidate.id.clone());
            }
            rank += 1;
            next = self.rank_candidates(&fallback, now_ms).selected;
        }
        candidates.sort_by(|left, right| {
            left.fallback_rank
                .unwrap_or(usize::MAX)
                .cmp(&right.fallback_rank.unwrap_or(usize::MAX))
                .then_with(|| left.candidate_id.cmp(&right.candidate_id))
        });
        RotationDecisionTrace {
            observed_at_ms: now_ms,
            mode: self.mode,
            selected_candidate_id,
            owner_candidate_id: request.owner.clone(),
            fallback_order_complete: next.is_none(),
            stages,
            candidates,
        }
    }

    fn candidate_decision(
        &self,
        candidate: &RotationCandidate,
        availability: CandidateAvailability,
        request: &RotationRequest,
        now_ms: u64,
    ) -> RotationCandidateDecision {
        let (availability, block_reason, retry_at_ms) = match availability {
            CandidateAvailability::Ready { .. } => {
                (RotationDecisionAvailability::Ready, None, None)
            }
            CandidateAvailability::Busy(reason) => {
                (RotationDecisionAvailability::Busy, Some(reason), None)
            }
            CandidateAvailability::WaitUntil { at_ms, reason } => (
                RotationDecisionAvailability::Waiting,
                Some(reason),
                Some(at_ms),
            ),
            CandidateAvailability::Blocked(reason) => {
                (RotationDecisionAvailability::Blocked, Some(reason), None)
            }
        };
        let quota_remaining = self.fresh_quota_observation(&candidate.id, now_ms);
        let credits = self.fresh_provider_credits(&candidate.id, now_ms);
        let expiry = candidate.spend_deadline.and_then(|deadline| {
            Some(RotationExpiryEvidence {
                expires_at_ms: deadline.expires_at_ms,
                valid_until_ms: deadline.valid_until_ms,
                band: deadline.expiry_group(now_ms)?,
                reset_credits: deadline.fresh_reset_count(now_ms),
                urgency_multiplier: quota_remaining
                    .map_or(1, |remaining| deadline.rotation_weight(remaining, now_ms)),
            })
        });
        RotationCandidateDecision {
            candidate_id: candidate.id.clone(),
            fallback_rank: None,
            availability,
            block_reason,
            configuration_block: None,
            retry_at_ms,
            eliminated_at: (availability != RotationDecisionAvailability::Ready)
                .then_some(RotationDecisionStageKind::Eligibility),
            priority: candidate.priority,
            configured_weight: candidate.weight,
            effective_weight: None,
            rotation_score: None,
            in_flight: self.capacity_in_flight(&candidate.capacity_key),
            effective_capacity: self.effective_capacity(&candidate.capacity_key),
            quota_remaining_basis_points: quota_remaining,
            provider_credits_micro_units: credits.filter(|credits| *credits != u64::MAX),
            provider_credits_unlimited: credits == Some(u64::MAX),
            expiry,
            preferred: request.preferred.as_deref() == Some(&candidate.id),
            warm_alternative: request.warm_fallbacks.contains(&candidate.id),
        }
    }
}
