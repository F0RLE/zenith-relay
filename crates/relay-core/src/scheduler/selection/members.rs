//! Physical member identity, saved policy and protocol-route preference.

use super::*;
use crate::{PoolMemberKind, PoolRoutingMember, PoolRoutingPolicy};
use std::cmp::Ordering;

/// Physical member ids used by routing, refresh fences, and activity.
/// Credential `secret_ref` values are a different namespace.
pub fn account_member_key(account_id: &str) -> String {
    PoolMemberKind::Account.member_key(account_id)
}

/// Source member id in the same namespace as [`account_member_key`].
pub fn source_member_key(source_id: &str) -> String {
    PoolMemberKind::Source.member_key(source_id)
}

pub(super) fn member_key(candidate: &RuntimeCandidate) -> String {
    let (kind, id) = identity(candidate);
    kind.member_key(id)
}

pub(super) fn identity(candidate: &RuntimeCandidate) -> (PoolMemberKind, &str) {
    match candidate.kind {
        CandidateKind::OAuthAccount => (
            PoolMemberKind::Account,
            candidate.account_id.as_deref().unwrap_or(&candidate.id),
        ),
        CandidateKind::ApiSource => (PoolMemberKind::Source, &candidate.source_id),
    }
}

/// A policy checked before entering the scheduler's publication step.
pub(crate) struct ValidatedPoolRoutingPolicy(PoolRoutingPolicy);

impl TryFrom<PoolRoutingPolicy> for ValidatedPoolRoutingPolicy {
    type Error = crate::Error;

    fn try_from(policy: PoolRoutingPolicy) -> crate::Result<Self> {
        policy
            .validate_activation()
            .map_err(|message| crate::Error::Validation(message.into()))?;
        Ok(Self(policy))
    }
}

impl PoolScheduler {
    // Visibility, authorization and continuation still use the grant. Only
    // concurrency, work and retry budgets follow the physical card.
    pub(super) fn capacity_key(&self, candidate: &RuntimeCandidate) -> String {
        self.account_resources
            .capacity_cards
            .get(&candidate.id)
            .map_or_else(|| member_key(candidate), |id| account_member_key(id))
    }

    pub(super) fn member_key_for(&self, candidate_id: &str) -> Option<String> {
        self.candidates.get(candidate_id).map(member_key)
    }

    pub(crate) fn active_member_keys(&self, now_ms: u64, recent_ms: u64) -> BTreeSet<String> {
        // Pending sends and both lanes are counted from reservation until
        // release, even if a route has since changed its registration.
        let mut members: BTreeSet<_> = self.reservations.active_members().cloned().collect();
        if recent_ms != 0 {
            for candidate in self.candidates.values() {
                if !self.retired_candidates.contains(&candidate.id)
                    && candidate
                        .last_used_at
                        .is_some_and(|at| at <= now_ms && now_ms.saturating_sub(at) < recent_ms)
                {
                    members.insert(self.capacity_key(candidate));
                }
            }
        }
        members
    }

    #[cfg(test)]
    pub(crate) fn set_native_route(&mut self, candidate_id: &str, native: bool) {
        if native {
            self.native_routes.insert(candidate_id.to_string());
        } else {
            self.native_routes.remove(candidate_id);
        }
    }

    pub(super) fn compare_member_routes(
        &self,
        left: &RuntimeCandidate,
        right: &RuntimeCandidate,
    ) -> Ordering {
        if identity(left) == identity(right) {
            self.native_routes
                .contains(&left.id)
                .cmp(&self.native_routes.contains(&right.id))
        } else {
            Ordering::Equal
        }
    }
    pub fn set_pool_routing(&mut self, policy: PoolRoutingPolicy) -> crate::Result<()> {
        self.apply_pool_routing(policy.try_into()?);
        Ok(())
    }

    pub(crate) fn apply_pool_routing(&mut self, policy: ValidatedPoolRoutingPolicy) {
        let ValidatedPoolRoutingPolicy(policy) = policy;
        if self.pool_routing.as_ref() != Some(&policy) {
            if self.pool_routing.as_ref().is_none_or(|previous| {
                previous.members != policy.members || previous.conservative != policy.conservative
            }) {
                self.member_ranks.clear();
                for (rank, member) in policy.members.iter().enumerate() {
                    self.member_ranks
                        .entry(member.kind)
                        .or_default()
                        .insert(member.id.clone(), rank);
                }
                self.candidates.mark_where(|_| true);
            }
            self.pool_routing = Some(policy);
            self.sync_rotation_mode();
        }
    }

    /// Hosts supply the complete configured inventory, including unavailable
    /// members. Direct core callers migrate their candidate inventory here.
    pub fn migrated_pool_routing(&self) -> PoolRoutingPolicy {
        let mut seen = BTreeSet::new();
        let members = self
            .candidates
            .values()
            .filter_map(|candidate| {
                let (kind, id) = identity(candidate);
                seen.insert((kind, id))
                    .then(|| (kind, id.to_owned(), candidate.priority, candidate.weight))
            })
            .collect();
        crate::resolve_pool_routing(Some(&PoolRoutingPolicy::default()), members)
    }

    pub(super) fn member_policy(
        &self,
        candidate: &RuntimeCandidate,
    ) -> Option<(usize, &PoolRoutingMember)> {
        let (kind, id) = identity(candidate);
        let rank = *self.member_ranks.get(&kind)?.get(id)?;
        Some((rank, &self.pool_routing.as_ref()?.members[rank]))
    }

    pub(super) fn conservative_mode(&self) -> bool {
        self.pool_routing
            .as_ref()
            .is_some_and(|policy| policy.conservative)
    }

    pub(super) fn conservative_account(&self, candidate: &RuntimeCandidate) -> bool {
        candidate.kind == CandidateKind::OAuthAccount && self.conservative_mode()
    }

    pub(super) fn session_affinity_enabled(&self, candidate: &RuntimeCandidate) -> bool {
        candidate
            .behavior
            .is_none_or(|behavior| behavior.session_affinity)
    }

    pub(super) fn member_capacity_allows(&self, candidate: &RuntimeCandidate) -> bool {
        let active = self
            .reservations
            .member_active_count(&self.capacity_key(candidate));
        if self.conservative_account(candidate) {
            return active < 1;
        }
        self.member_policy(candidate).is_none_or(|(_, member)| {
            member.max_concurrency == 0 || active < member.max_concurrency
        })
    }
}
