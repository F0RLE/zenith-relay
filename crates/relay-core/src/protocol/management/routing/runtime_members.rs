use crate::{CandidateKind, CandidateRuntimeSnapshot, PoolMemberKind};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AccountRuntimeAvailability {
    /// A full lane is still operational, though it cannot admit a new request.
    pub operational: bool,
    pub quota_wait: bool,
}

/// Shared presentation facts for one routing snapshot, not scheduler admission.
#[derive(Default)]
pub struct RuntimeMemberIndex<'a> {
    accounts: HashMap<&'a str, MemberRuntime>,
    sources: HashMap<&'a str, MemberRuntime>,
}

impl<'a> RuntimeMemberIndex<'a> {
    pub fn new(routing_order: &'a [CandidateRuntimeSnapshot], now_ms: u64) -> Self {
        let mut index = Self::default();
        for (rank, candidate) in routing_order.iter().enumerate() {
            let (kind, members) = match candidate.kind {
                CandidateKind::OAuthAccount => (PoolMemberKind::Account, &mut index.accounts),
                CandidateKind::ApiSource => (PoolMemberKind::Source, &mut index.sources),
            };
            let Some(id) = kind.member_id(&candidate.member_key) else {
                continue;
            };
            let member = members.entry(id).or_insert_with(|| MemberRuntime {
                first_rank: rank,
                first_operational: candidate.available || candidate.capacity_wait,
                ..Default::default()
            });
            member.available |= candidate.available;
            member.capacity_wait |= candidate.capacity_wait;
            member.quota_wait |= candidate.quota_wait;
            member.retrying |= candidate.next_retry_at_ms.is_some();
            member.active |= candidate.active_request_count > 0;
            if let Some(at) = candidate.recovery_at_ms.filter(|at| *at > now_ms) {
                let earliest = member.recovery_at_ms.get_or_insert(at);
                *earliest = (*earliest).min(at);
            }
        }
        index
    }

    pub fn account(&self, id: &str) -> Option<AccountRuntimeAvailability> {
        let member = self.member(PoolMemberKind::Account, id)?;
        Some(AccountRuntimeAvailability {
            // Account summaries use the first route and any quota signal.
            operational: member.first_operational,
            quota_wait: member.quota_wait,
        })
    }

    pub fn source_available(&self, id: &str) -> bool {
        self.member(PoolMemberKind::Source, id)
            .is_some_and(|member| member.available)
    }

    pub(super) fn member(&self, kind: PoolMemberKind, id: &str) -> Option<&MemberRuntime> {
        match kind {
            PoolMemberKind::Account => self.accounts.get(id),
            PoolMemberKind::Source => self.sources.get(id),
        }
    }
}

#[derive(Default)]
pub(super) struct MemberRuntime {
    pub(super) first_rank: usize,
    pub(super) active: bool,
    pub(super) quota_wait: bool,
    first_operational: bool,
    available: bool,
    capacity_wait: bool,
    retrying: bool,
    recovery_at_ms: Option<u64>,
}

impl MemberRuntime {
    pub(super) fn operational(&self) -> bool {
        self.available || self.capacity_wait
    }

    pub(super) fn waiting(&self) -> bool {
        !self.available && (self.quota_wait || self.capacity_wait || self.retrying)
    }

    pub(super) fn recovery_at_ms(&self) -> Option<u64> {
        if self.operational() {
            return None;
        }
        self.recovery_at_ms
    }
}
