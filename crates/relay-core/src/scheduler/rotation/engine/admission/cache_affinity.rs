use super::*;

impl RotationEngine {
    /// Read the same admission policy before reservation. No identifiers, keys,
    /// prompts or credentials are retained, and no rotation state is advanced.
    #[cfg(test)]
    pub(crate) fn cache_affinity_diagnostics(
        &self,
        request: &RotationRequest,
        preferred: Option<&str>,
        selected: &str,
        now_ms: u64,
    ) -> Option<CacheAffinityDiagnostics> {
        let plan = self.select(request, now_ms)?;
        assert_eq!(plan.candidate_id, selected);
        self.locality_diagnostics(request, preferred, &plan, now_ms)
    }

    pub(crate) fn locality_diagnostics(
        &self,
        request: &RotationRequest,
        preferred: Option<&str>,
        plan: &RotationSelection,
        now_ms: u64,
    ) -> Option<CacheAffinityDiagnostics> {
        let selected = plan.candidate_id.as_str();
        let soft = self.mode.is_adaptive()
            && request.owner.is_none()
            && preferred.is_some()
            && preferred == request.preferred.as_deref();
        let selected_member = self.cache_affinity_member(selected, &request.model, now_ms)?;
        let ready_warm = request
            .warm_fallbacks
            .iter()
            .filter(|id| {
                matches!(
                    self.candidate_availability(request, id, now_ms),
                    CandidateAvailability::Ready { recovery: false }
                )
            })
            .count();
        let mut diagnostics = CacheAffinityDiagnostics {
            selection: if preferred == Some(selected) {
                CacheAffinitySelection::Preferred
            } else if request.warm_fallbacks.iter().any(|id| id == selected) {
                CacheAffinitySelection::WarmAlternative
            } else {
                CacheAffinitySelection::Other
            },
            reason: if request.owner.is_some() {
                CacheAffinityReason::ResponseOwner
            } else {
                CacheAffinityReason::NoBinding
            },
            health_filter: None,
            latency_override: plan.locality.latency_override,
            latency_margin: None,
            owner_block_reason: None,
            warm_alternatives: request.warm_fallbacks.len().try_into().ok(),
            ready_warm_alternatives: ready_warm.try_into().ok(),
            warm_ranking: plan.locality.warm_ranking,
            preferred: preferred
                .and_then(|id| self.cache_affinity_member(id, &request.model, now_ms)),
            selected: selected_member,
            best_quota_remaining_basis_points: None,
            best_provider_credits_micro_units: None,
            best_provider_credits_unlimited: false,
            quota_low_water_basis_points: preferred
                .filter(|_| soft)
                .map(|id| self.warm_quota_low_water(id)),
            quota_switch_margin_basis_points: if soft {
                MATERIAL_QUOTA_LEAD_BASIS_POINTS
            } else {
                QUOTA_SWITCH_MARGIN_BASIS_POINTS
            },
            provider_credit_switch_margin_micro_units: PROVIDER_CREDIT_SWITCH_MARGIN_MICRO_UNITS,
            load_allowance_requests: request.warm_allowance(),
        };
        let Some(preferred) = preferred else {
            return Some(diagnostics);
        };
        diagnostics.reason = if request.owner.is_some() {
            CacheAffinityReason::ResponseOwner
        } else if preferred == selected {
            CacheAffinityReason::Retained
        } else if !self.mode.is_adaptive() {
            CacheAffinityReason::RoutingPolicy
        } else {
            match self.candidate_availability(request, preferred, now_ms) {
                CandidateAvailability::Blocked(reason)
                | CandidateAvailability::Busy(reason)
                | CandidateAvailability::WaitUntil { reason, .. } => {
                    diagnostics.owner_block_reason = Some(reason);
                    CacheAffinityReason::OwnerUnavailable
                }
                CandidateAvailability::Ready { recovery: true } => {
                    CacheAffinityReason::RecoveryProbe
                }
                CandidateAvailability::Ready { recovery: false } => {
                    diagnostics.health_filter = plan.locality.health_filter;
                    diagnostics.best_quota_remaining_basis_points = plan.locality.quota;
                    diagnostics.best_provider_credits_unlimited =
                        plan.locality.credits == Some(u64::MAX);
                    diagnostics.best_provider_credits_micro_units =
                        plan.locality.credits.filter(|v| *v != u64::MAX);
                    plan.locality
                        .rejected
                        .unwrap_or(CacheAffinityReason::RoutingPolicy)
                }
            }
        };
        Some(diagnostics)
    }

    fn cache_affinity_member(
        &self,
        id: &str,
        model: &str,
        now_ms: u64,
    ) -> Option<CacheAffinityMember> {
        let runtime = self.candidates.get(id)?;
        let credits = self.fresh_provider_credits(id, now_ms);
        Some(CacheAffinityMember {
            quota_remaining_basis_points: self.member_quota(&runtime.candidate, model, now_ms),
            provider_credits_micro_units: credits.filter(|value| *value != u64::MAX),
            provider_credits_unlimited: credits == Some(u64::MAX),
            in_flight: self.capacity_in_flight(&runtime.candidate.capacity_key),
            effective_capacity: self.dispatch_slots(&runtime.candidate.capacity_key, now_ms),
        })
    }
}
