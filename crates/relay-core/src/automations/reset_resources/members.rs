use crate::accounts::{
    AccountAuthState, AccountHealthState, AccountRouteGroup, management::ManagedAccount,
};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResetScope {
    Standalone,
    Linked,
}

pub struct ResetTarget<'a, A> {
    pub reader: &'a A,
    pub selected: &'a A,
}

fn registration_eligible<A: ManagedAccount>(record: &A) -> bool {
    let account = record.account();
    !record.requires_recovery()
        && account.enabled
        && !account.draining
        && account.auth_state == AccountAuthState::Active
        && (account.health == AccountHealthState::Healthy
            || (account.health == AccountHealthState::Degraded
                && account.last_error_code.as_deref() == Some("upstream_route_degraded")))
}

pub(super) fn pool_member_eligible<A: ManagedAccount>(record: &A) -> bool {
    record.account().in_pool && registration_eligible(record)
}

fn elect_target<'a, A: ManagedAccount>(
    selected: &'a A,
    peers: impl Iterator<Item = &'a A>,
    scope: ResetScope,
    mut can_reset: impl FnMut(&A, ResetScope) -> bool,
) -> Option<ResetTarget<'a, A>> {
    if !pool_member_eligible(selected) {
        return None;
    }
    let reader = if can_reset(selected, scope) {
        selected
    } else {
        peers
            .filter(|peer| {
                peer.account().id != selected.account().id
                    && registration_eligible(*peer)
                    && can_reset(peer, scope)
            })
            .min_by_key(|peer| &peer.account().id)?
    };
    Some(ResetTarget { reader, selected })
}

/// Check one requester against current membership and connector capability.
pub fn reset_member<'a, A: ManagedAccount>(
    groups: &[AccountRouteGroup],
    accounts: &'a [A],
    reader: &A,
    mut can_reset: impl FnMut(&A, ResetScope) -> bool,
) -> Option<&'a A> {
    if !registration_eligible(reader) {
        return None;
    }
    let id = &reader.account().id;
    let group = groups.iter().find(|group| group.account_ids.contains(id));
    let selected_id = group.map_or(id, |group| &group.selected_account_id);
    let selected = accounts
        .iter()
        .find(|record| record.account().id == *selected_id)?;
    let target = match group {
        Some(group) => elect_target(
            selected,
            accounts
                .iter()
                .filter(|record| group.account_ids.contains(&record.account().id)),
            ResetScope::Linked,
            can_reset,
        ),
        None => elect_target(
            selected,
            std::iter::empty(),
            ResetScope::Standalone,
            |_, scope| can_reset(reader, scope),
        ),
    }?;
    (target.reader.account().id == *id).then_some(target.selected)
}

/// Elect once per validated, disjoint route group and yield owners in inventory order.
/// The caller supplies connector capability, not quota evidence.
pub fn reset_targets<'a, A: ManagedAccount>(
    groups: &'a [AccountRouteGroup],
    accounts: &'a [A],
    mut can_reset: impl FnMut(&A, ResetScope) -> bool + 'a,
) -> impl Iterator<Item = ResetTarget<'a, A>> + 'a {
    let mut linked = HashMap::new();
    if !groups.is_empty() {
        let by_id: HashMap<_, _> = accounts
            .iter()
            .map(|record| (record.account().id.as_str(), record))
            .collect();
        for group in groups {
            let target = by_id
                .get(group.selected_account_id.as_str())
                .copied()
                .and_then(|selected| {
                    let peers = group
                        .account_ids
                        .iter()
                        .filter_map(|id| by_id.get(id.as_str()).copied());
                    elect_target(selected, peers, ResetScope::Linked, &mut can_reset)
                });
            for id in &group.account_ids {
                let selected = target
                    .as_ref()
                    .filter(|target| target.reader.account().id == *id)
                    .map(|target| target.selected);
                linked.insert(id.as_str(), selected);
            }
        }
    }
    accounts.iter().filter_map(move |reader| {
        if let Some(selected) = linked.get(reader.account().id.as_str()) {
            return selected.map(|selected| ResetTarget { reader, selected });
        }
        elect_target(
            reader,
            std::iter::empty(),
            ResetScope::Standalone,
            &mut can_reset,
        )
    })
}
