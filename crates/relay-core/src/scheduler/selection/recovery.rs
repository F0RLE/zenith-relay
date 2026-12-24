use super::*;
use std::collections::btree_map::Entry;

impl PoolScheduler {
    pub fn record_success(&mut self, candidate_id: &str, model: &str, now_ms: u64) -> bool {
        self.candidates.record_success(candidate_id, model, now_ms)
    }

    pub fn set_cooldown(&mut self, candidate_id: &str, model: &str, retry_at_ms: u64) -> bool {
        self.set_cooldown_with_reason(candidate_id, model, retry_at_ms, CooldownReason::Mandatory)
    }

    pub(crate) fn failure_state_for(
        &self,
        candidate_id: &str,
        model: &str,
        now_ms: u64,
    ) -> (u32, Option<(String, u64)>, Option<ProviderBackoff>) {
        let (streak, circuit_deadline) = self.circuit_state_for(candidate_id, model);
        let priority = |scope: &str, at| (at, scope == "*");
        let mut effective = None;
        let mut provider: Option<(&str, ProviderClock)> = None;
        if let Some(entry) = self.candidates.entry(candidate_id) {
            for (scope, at) in entry.candidate.active_cooldowns(model, now_ms) {
                if effective.is_none_or(|(previous, deadline)| {
                    priority(scope, at) >= priority(previous, deadline)
                }) {
                    effective = Some((scope, at));
                }
                if let Some(clock) = entry
                    .cooldown_metadata
                    .get(scope)
                    .and_then(|metadata| metadata.provider_clock)
                    .filter(|clock| now_ms < clock.not_before_ms && clock.not_before_ms <= at)
                    && provider.is_none_or(|(previous, current)| {
                        priority(scope, clock.not_before_ms)
                            >= priority(previous, current.not_before_ms)
                    })
                {
                    provider = Some((scope, clock));
                }
            }
        }
        // A member-wide block wins a tie with a model circuit.
        let effective = effective
            .into_iter()
            .chain(
                circuit_deadline
                    .filter(|&at| at > now_ms)
                    .map(|at| (model, at)),
            )
            .max_by_key(|&(scope, at)| priority(scope, at))
            .map(|(scope, at)| (scope.to_owned(), at));
        let provider = provider.map(|(scope, clock)| ProviderBackoff {
            scope: scope.to_owned(),
            not_before_ms: clock.not_before_ms,
            observed_at_ms: clock.observed_at_ms,
        });
        (streak, effective, provider)
    }

    pub(super) fn cooldown_reason_for(
        &self,
        candidate_id: &str,
        model: &str,
        now_ms: u64,
    ) -> CooldownReason {
        let Some(entry) = self.candidates.entry(candidate_id) else {
            return CooldownReason::Transient;
        };
        entry
            .candidate
            .active_cooldowns(model, now_ms)
            .map(|(scope, _)| {
                entry
                    .cooldown_metadata
                    .get(scope)
                    .and_then(|metadata| metadata.reason)
                    .unwrap_or(CooldownReason::Transient)
            })
            .reduce(CooldownReason::merge)
            .unwrap_or(CooldownReason::Transient)
    }

    pub(crate) fn set_cooldown_with_reason(
        &mut self,
        candidate_id: &str,
        model: &str,
        retry_at_ms: u64,
        reason: CooldownReason,
    ) -> bool {
        self.set_cooldown_with_reason_for_model_at(
            candidate_id,
            CooldownRequest {
                scope: model,
                retry_at_ms,
                reason,
                provider_clock: None,
            },
        )
    }

    pub(crate) fn set_cooldown_with_reason_for_model_at(
        &mut self,
        candidate_id: &str,
        request: CooldownRequest<'_>,
    ) -> bool {
        // Transient health is reduced exactly once by the dispatched rotation
        // lease. This map stores only provider/mandatory rate deadlines.
        if request.reason == CooldownReason::Transient {
            return false;
        }
        let Some(entry) = self.candidates.entry_mut(candidate_id) else {
            return false;
        };
        let scope = request.scope.to_ascii_lowercase();
        let deadline = entry.candidate.cooldowns.entry(scope.clone());
        let existing_deadline = match &deadline {
            Entry::Occupied(slot) => Some(*slot.get()),
            Entry::Vacant(_) => None,
        };
        let mut metadata = entry
            .cooldown_metadata
            .get(&scope)
            .copied()
            .unwrap_or_default();
        let previous_reason = metadata.reason;
        let payment = previous_reason.is_some_and(CooldownReason::is_payment);
        let should_store_reason = existing_deadline.is_none_or(|current_deadline| {
            request.retry_at_ms > current_deadline
                || (!payment
                    && previous_reason != Some(CooldownReason::Mandatory)
                    && ((request.retry_at_ms == current_deadline
                        && request.reason.is_rate_limit())
                        || request.reason == CooldownReason::Mandatory))
                || (request.reason.is_payment() && !payment)
        });
        deadline
            .and_modify(|at| *at = (*at).max(request.retry_at_ms))
            .or_insert(request.retry_at_ms);
        if should_store_reason {
            metadata.reason = Some(request.reason);
        }
        metadata.provider_clock = ProviderClock::latest(
            metadata.provider_clock.into_iter().chain(
                request
                    .provider_clock
                    .filter(|clock| clock.not_before_ms <= request.retry_at_ms),
            ),
        );
        if metadata.reason.is_some() || metadata.provider_clock.is_some() {
            entry.cooldown_metadata.insert(scope, metadata);
        }
        true
    }

    pub fn clear_cooldown(&mut self, candidate_id: &str, model: &str) -> bool {
        self.candidates
            .entry_mut(candidate_id)
            .is_some_and(|entry| {
                entry.retain_cooldowns(|scope, _| !scope.eq_ignore_ascii_case(model))
            })
    }
}
