use super::*;

const MAX_FALLBACK_RANKS: usize = 256;

impl RotationEngine {
    /// Inspect the same admission gates and selector used by dispatch. This
    /// method reads a fixed snapshot; it acquires no leases or recovery permits.
    pub fn decision_trace(&self, request: &RotationRequest, now_ms: u64) -> RotationDecisionTrace {
        let mut candidates = Vec::with_capacity(self.candidates.len());
        let availability = self.candidates.values().filter_map(|runtime| {
            let candidate = &runtime.candidate;
            let result = self.scoped_admission(request, &candidate.id, now_ms);
            let availability = match &result {
                Ok(entry) => entry.availability(),
                Err(state) => *state,
            };
            candidates.push(self.candidate_decision(candidate, availability, request, now_ms));
            result.ok()
        });
        let mut ready = self.collect_ready_members(availability, request, now_ms, None);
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
                .map(|candidate| candidate.keys.id.as_str())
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
        } = self.plan(ready.clone(), request, now_ms, None, observe);
        let weights = (self.mode.is_adaptive() || self.mode == RotationMode::WeightedRoundRobin)
            .then(|| WeightRound::new(&group));
        let indexes: BTreeMap<_, _> = candidates
            .iter()
            .enumerate()
            .map(|(index, candidate)| (candidate.candidate_id.clone(), index))
            .collect();
        let credits = self.rotation_credit.get(&request.route_key);
        for member in &group {
            let candidate = &mut candidates[indexes[&member.keys.id]];
            candidate.effective_weight = Some(member.weight);
            candidate.rotation_score =
                weights.map(|round| Self::rotation_score(credits, member, round));
        }

        let selected_candidate_id = selected.as_ref().map(|member| member.keys.id.clone());
        let mut next = selected;
        let mut rank = 1;
        let mut fallback = request.clone();
        fallback.retry_wave = true;
        // Reuse the physical snapshots. After the first choice, a due
        // quarantine probe is not a fallback, even if it has a recovery credit.
        while let Some(member) = next.as_ref().filter(|_| rank <= MAX_FALLBACK_RANKS) {
            candidates[indexes[&member.keys.id]].fallback_rank = Some(rank);
            ready.retain(|m| {
                m.keys.capacity_key != member.keys.capacity_key
                    && !(rank == 1
                        && m.recovery
                        && self
                            .circuits
                            .get(&m.keys.id, &request.route_key)
                            .is_some_and(|c| c.internal_closes.quarantined()))
            });
            rank += 1;
            next = self
                .plan(ready.clone(), &fallback, now_ms, None, |_, _| {})
                .selected;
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
        use crate::quota::{QuotaFreshness, QuotaOrigin};
        use RotationExecutionStatus as Execution;
        use RotationQuotaStatus as Quota;
        let budget =
            candidate
                .provider_budget
                .reading(&request.model, now_ms, self.quota_stale_after_ms);
        let verified_zero = budget.verified_zero;
        let retained_block = budget.wait_until.is_some() && budget.remaining != Some(0);
        let (quota_remaining, mut quota_origin, freshness) =
            self.combined_quota(candidate, budget, now_ms);
        // An expired sample can still block until its reset, but cannot
        // substantiate a positive balance from a different window.
        let quota_status = match candidate.quota {
            QuotaState::Exhausted { reset_at_ms } | QuotaState::CreditFallback { reset_at_ms } => {
                quota_origin = Some(QuotaOrigin::NativeAccount);
                if reset_at_ms.is_some_and(|at| at <= now_ms) {
                    Quota::Stale
                } else {
                    Quota::VerifiedExhausted
                }
            }
            _ if verified_zero => Quota::VerifiedExhausted,
            _ if candidate
                .linked_quota_wait_until(now_ms, self.quota_stale_after_ms)
                .is_some() =>
            {
                quota_origin = Some(QuotaOrigin::LinkedAccount);
                Quota::VerifiedExhausted
            }
            _ if retained_block || freshness == QuotaFreshness::Stale => Quota::Stale,
            _ if quota_remaining == Some(0) && quota_origin == Some(QuotaOrigin::NativeAccount) => {
                Quota::VerifiedExhausted
            }
            _ if quota_remaining.is_some_and(|bp| bp > 0) => Quota::VerifiedAvailable,
            _ => Quota::Unknown,
        };
        let execution_status = match block_reason {
            None => Execution::Ready,
            Some(CandidateBlockReason::AuthRequired | CandidateBlockReason::AuthBlocked) => {
                Execution::AuthorizationRequired
            }
            Some(CandidateBlockReason::RateLimited) => Execution::RateLimited,
            _ => Execution::Unavailable,
        };
        let credits = self.member_credits(candidate, now_ms);
        let load = self.member_load(candidate);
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
            execution_status,
            quota_status,
            quota_origin,
            block_reason,
            configuration_block: None,
            retry_at_ms,
            siwc_internal_close: self
                .circuits
                .get(&candidate.id, &request.route_key)
                .and_then(|c| c.internal_close_evidence(now_ms)),
            eliminated_at: (availability != RotationDecisionAvailability::Ready)
                .then_some(RotationDecisionStageKind::Eligibility),
            priority: candidate.priority,
            configured_weight: candidate.weight,
            effective_weight: None,
            rotation_score: None,
            in_flight: load.in_flight,
            effective_capacity: self.dispatch_slots(&candidate.capacity_key, now_ms),
            load_target: load.target(now_ms),
            affinity_work: load.affinity_work(request, &candidate.capacity_key, now_ms),
            reserve_guard: self.near_reserve(&candidate.capacity_key, now_ms)
                || self
                    .model_guard(&candidate.capacity_key, &request.model, now_ms)
                    .is_some(),
            quota_unobserved: candidate.quota_unobserved(quota_remaining),
            active_work: load.active_work(request, &candidate.capacity_key, self.mode),
            requested_work: self.predicted_work(request, &candidate.id, now_ms),
            quota_remaining_basis_points: quota_remaining,
            provider_credits_micro_units: credits.filter(|credits| *credits != u64::MAX),
            provider_credits_unlimited: credits == Some(u64::MAX),
            expiry,
            preferred: request.preferred.as_deref() == Some(&candidate.id),
            warm_alternative: request.warm_fallbacks.contains(&candidate.id),
        }
    }
}
