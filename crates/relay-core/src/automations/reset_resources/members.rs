use super::ResetAccountView;
use crate::accounts::{AccountAuthState, AccountHealthState, AccountRouteGroup, AccountRouteScope};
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

fn registration_eligible<A: ResetAccountView>(record: &A) -> bool {
    let account = record.record();
    !record.recovering()
        && account.enabled
        && !account.draining
        && account.auth_state == AccountAuthState::Active
        && (account.health == AccountHealthState::Healthy
            || (account.health == AccountHealthState::Degraded
                && account.last_error_code.as_deref() == Some("upstream_route_degraded")))
}

pub(super) fn pool_member_eligible<A: ResetAccountView>(record: &A) -> bool {
    record.record().in_pool && registration_eligible(record)
}

fn elect_target<'a, A: ResetAccountView>(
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
                peer.record().id != selected.record().id
                    && registration_eligible(*peer)
                    && can_reset(peer, scope)
            })
            .min_by_key(|peer| &peer.record().id)?
    };
    Some(ResetTarget { reader, selected })
}

/// Check one requester against current membership and connector capability.
pub fn reset_member<'a, A: ResetAccountView>(
    groups: &[AccountRouteGroup],
    accounts: &'a [A],
    reader: &A,
    mut can_reset: impl FnMut(&A, ResetScope) -> bool,
) -> Option<&'a A> {
    if !registration_eligible(reader) {
        return None;
    }
    let id = reader.record().id.as_str();
    let scope = AccountRouteScope::resolve(groups, id);
    let selected = accounts
        .iter()
        .find(|record| record.record().id == scope.selected_id())?;
    let target = match scope {
        AccountRouteScope::Linked(group) => elect_target(
            selected,
            accounts
                .iter()
                .filter(|record| group.contains(&record.record().id)),
            ResetScope::Linked,
            can_reset,
        ),
        AccountRouteScope::Standalone(_) => elect_target(
            selected,
            std::iter::empty(),
            ResetScope::Standalone,
            |_, scope| can_reset(reader, scope),
        ),
    }?;
    (target.reader.record().id == id).then_some(target.selected)
}

/// Elect once per validated, disjoint route group and yield owners in inventory order.
/// The caller supplies connector capability, not quota evidence.
pub fn reset_targets<'a, A: ResetAccountView>(
    groups: &'a [AccountRouteGroup],
    accounts: &'a [A],
    mut can_reset: impl FnMut(&A, ResetScope) -> bool + 'a,
) -> impl Iterator<Item = ResetTarget<'a, A>> + 'a {
    let mut linked = HashMap::new();
    if !groups.is_empty() {
        let by_id: HashMap<_, _> = accounts
            .iter()
            .map(|record| (record.record().id.as_str(), record))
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
                    .filter(|target| target.reader.record().id == *id)
                    .map(|target| target.selected);
                linked.insert(id.as_str(), selected);
            }
        }
    }
    accounts.iter().filter_map(move |reader| {
        if let Some(selected) = linked.get(reader.record().id.as_str()) {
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
