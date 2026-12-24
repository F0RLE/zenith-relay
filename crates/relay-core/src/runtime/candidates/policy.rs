use super::super::{
    GatewayRuntime, RuntimeCandidatePolicy, RuntimeSourcePolicyUpdate, model_rules,
};
use crate::sources::checked_source_recovery_delay_ms;
use crate::{CandidateKind, Error, ModelRules, Result, RuntimeCandidate};
use std::collections::BTreeSet;

fn validate_candidate_weight(weight: u32, kind: CandidateKind) -> Result<()> {
    if weight == 0 {
        let member = match kind {
            CandidateKind::ApiSource => "source",
            CandidateKind::OAuthAccount => "account",
        };
        return Err(Error::Validation(format!(
            "{member} weight must be at least one"
        )));
    }
    Ok(())
}

pub(in crate::runtime) struct PreparedCandidatePolicy<'a> {
    policy: &'a RuntimeCandidatePolicy,
    rules: ModelRules,
}

impl RuntimeCandidatePolicy {
    pub(in crate::runtime) fn prepare(
        &self,
        kind: CandidateKind,
    ) -> Result<PreparedCandidatePolicy<'_>> {
        validate_candidate_weight(self.weight, kind)?;
        Ok(PreparedCandidatePolicy {
            policy: self,
            rules: model_rules(&self.allowed_models, &self.excluded_models),
        })
    }
}

impl PreparedCandidatePolicy<'_> {
    pub(in crate::runtime) fn apply(self, candidate: &mut RuntimeCandidate) {
        candidate.enabled = self.policy.enabled;
        candidate.draining = self.policy.draining;
        candidate.priority = self.policy.priority;
        candidate.weight = self.policy.weight;
        candidate.model_rules = self.rules;
    }
}

impl GatewayRuntime {
    /// Applies source routing rules without rebuilding its HTTP executor.
    pub fn update_source_policy(
        &self,
        source_id: &str,
        policy: RuntimeCandidatePolicy,
        recovery_delay_seconds: u64,
    ) -> bool {
        self.update_source_policies(&[RuntimeSourcePolicyUpdate {
            source_id: source_id.to_string(),
            policy,
            recovery_delay_seconds,
        }])
    }

    /// Applies a whole group of source policies as one scheduler update.
    pub fn update_source_policies(&self, updates: &[RuntimeSourcePolicyUpdate]) -> bool {
        let mut seen = BTreeSet::new();
        if updates.iter().any(|update| {
            !seen.insert(update.source_id.as_str())
                || self.source_state.candidate(&update.source_id).is_none()
        }) {
            return false;
        }

        let mut scheduler = self.lock_scheduler();
        let mut prepared = Vec::with_capacity(updates.len());
        for update in updates {
            let source_id = update.source_id.as_str();
            let Ok(policy) = update.policy.prepare(CandidateKind::ApiSource) else {
                return false;
            };
            let Ok(delay_ms) = checked_source_recovery_delay_ms(update.recovery_delay_seconds)
            else {
                return false;
            };
            let Some(mut candidate) = scheduler
                .candidate_for_update(source_id)
                .filter(|candidate| {
                    candidate.kind == CandidateKind::ApiSource && candidate.source_id == source_id
                })
                .cloned()
            else {
                return false;
            };
            policy.apply(&mut candidate);
            prepared.push((candidate, delay_ms));
        }
        // Publish both halves under scheduler -> recovery-delay lock order.
        // Releasing the scheduler first lets a newer edit overtake this delay.
        let mut recovery_delays = crate::poison::mutex(&self.source_state.recovery_delays_ms);
        for (candidate, delay_ms) in prepared {
            if delay_ms == 0 {
                recovery_delays.remove(&candidate.id);
            } else {
                recovery_delays.insert(candidate.id.clone(), delay_ms);
            }
            scheduler.upsert(candidate);
        }
        drop(recovery_delays);
        drop(scheduler);
        self.candidate_availability.notify_waiters();
        true
    }

    /// Applies an account's scheduling policy without replacing its OAuth
    /// executor or interrupting in-flight streams.
    pub fn update_account_policy(&self, account_id: &str, policy: RuntimeCandidatePolicy) -> bool {
        let Ok(policy) = policy.prepare(CandidateKind::OAuthAccount) else {
            return false;
        };
        let mut scheduler = self.lock_scheduler();
        let Some(mut candidate) = scheduler.account_candidate_for_update(account_id).cloned()
        else {
            return false;
        };
        policy.apply(&mut candidate);
        scheduler.upsert(candidate);
        drop(scheduler);
        self.candidate_availability.notify_waiters();
        true
    }
}
