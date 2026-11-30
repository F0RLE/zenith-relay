use super::super::{
    GatewayRuntime, RuntimeCandidatePolicy, RuntimeSourcePolicyUpdate, apply_candidate_policy,
    model_rules,
};
use crate::{CandidateKind, CandidateScope};
use std::collections::BTreeSet;
use std::sync::atomic::Ordering;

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
            update.policy.weight == 0
                || update.recovery_delay_seconds > crate::MAX_SOURCE_RECOVERY_DELAY_SECONDS
                || !seen.insert(update.source_id.as_str())
                || self.source_state.candidate(&update.source_id).is_none()
        }) {
            return false;
        }

        let mut scheduler = self.lock_scheduler();
        let mut prepared = Vec::with_capacity(updates.len());
        for update in updates {
            let source_id = update.source_id.as_str();
            let Some(mut candidate) = scheduler
                .candidate_for_update(source_id)
                .filter(|candidate| {
                    candidate.kind == CandidateKind::ApiSource && candidate.source_id == source_id
                })
                .cloned()
            else {
                return false;
            };
            let rules = model_rules(
                &update.policy.allowed_models,
                &update.policy.excluded_models,
            );
            apply_candidate_policy(&mut candidate, &update.policy, &rules);
            prepared.push((
                candidate,
                update.recovery_delay_seconds.saturating_mul(1_000),
            ));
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
        if policy.weight == 0 {
            return false;
        }
        let rules = model_rules(&policy.allowed_models, &policy.excluded_models);
        let mut scheduler = self.lock_scheduler();
        let Some(mut candidate) = scheduler.account_candidate_for_update(account_id).cloned()
        else {
            return false;
        };
        apply_candidate_policy(&mut candidate, &policy, &rules);
        scheduler.upsert(candidate);
        drop(scheduler);
        self.candidate_availability.notify_waiters();
        true
    }

    pub fn update_key_scope(&self, key_id: &str, scope: CandidateScope) -> bool {
        let Some(key) = self.keys.iter().find(|key| key.enabled && key.id == key_id) else {
            return false;
        };
        let mut scope_guard = crate::poison::write(&key.scope);
        if *scope_guard == scope {
            return true;
        }
        *scope_guard = scope;
        // The scope write lock makes this revision atomic with the permission
        // edit from the perspective of both reservation and final dispatch.
        key.scope_revision.fetch_add(1, Ordering::AcqRel);
        drop(scope_guard);
        self.candidate_availability.notify_waiters();
        true
    }
}
