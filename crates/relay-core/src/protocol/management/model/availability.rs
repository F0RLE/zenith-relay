use super::{AccountSummary, OperationalStatus, SourceSummary};
use crate::{CandidateKind, CandidateRuntimeSnapshot};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AccountRuntimeAvailability {
    /// A full lane is still operational, though it cannot admit a new request.
    pub operational: bool,
    pub quota_wait: bool,
}

/// Presentation lookups for one routing snapshot, not scheduler admission.
#[derive(Default)]
pub struct RuntimeMemberAvailability<'a> {
    accounts: HashMap<&'a str, AccountRuntimeAvailability>,
    available_sources: HashSet<&'a str>,
}

impl<'a> RuntimeMemberAvailability<'a> {
    pub fn new(routing_order: &'a [CandidateRuntimeSnapshot]) -> Self {
        let mut index = Self::default();
        for candidate in routing_order {
            let id = candidate.candidate_id.as_str();
            match candidate.kind {
                CandidateKind::OAuthAccount => {
                    // Keep the first candidate's availability, but any quota wait.
                    index
                        .accounts
                        .entry(id)
                        .and_modify(|status| status.quota_wait |= candidate.quota_wait)
                        .or_insert(AccountRuntimeAvailability {
                            operational: candidate.available || candidate.capacity_wait,
                            quota_wait: candidate.quota_wait,
                        });
                }
                CandidateKind::ApiSource if candidate.available => {
                    index.available_sources.insert(id);
                    // Both exact IDs and `source::protocol` children match.
                    for (offset, _) in id.match_indices(':') {
                        if id[offset..].starts_with("::") {
                            index.available_sources.insert(&id[..offset]);
                        }
                    }
                }
                CandidateKind::ApiSource => {}
            }
        }
        index
    }

    pub fn account(&self, id: &str) -> Option<AccountRuntimeAvailability> {
        self.accounts.get(id).copied()
    }

    pub fn source_available(&self, id: &str) -> bool {
        self.available_sources.contains(id)
    }
}

/// Counts pooled source and account candidates that are currently eligible
/// for rotation. This is a snapshot statistic, not scheduler admission.
pub fn pool_candidate_count(sources: &[SourceSummary], accounts: &[AccountSummary]) -> usize {
    sources
        .iter()
        .filter(|source| {
            source.in_pool
                && source.supports_any_wire_api()
                && source.operational_status == OperationalStatus::Rotation
        })
        .count()
        + accounts
            .iter()
            .filter(|account| {
                account.in_pool && account.operational_status == OperationalStatus::Rotation
            })
            .count()
}

/// Returns whether an enabled pooled API source has a route for this model.
/// Account membership is counted separately by callers.
pub fn model_has_api_source_route(sources: &[SourceSummary], model: &str) -> bool {
    sources.iter().any(|source| {
        source.enabled
            && source.in_pool
            && !source.draining
            && source.secret_available
            && source
                .models_for_any_wire_api()
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(model))
    })
}
