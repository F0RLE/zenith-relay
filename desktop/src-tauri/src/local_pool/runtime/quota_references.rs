use crate::local_pool::{
    accounts::pool_resources::{can_share_linked_metadata, linked_account_connections},
    models::{AccountRouteGroup, GatewaySettings, LocalAccountRecord},
    state::AccountCredentialFacts,
};
use std::collections::{BTreeMap, HashMap};
use zenith_relay_core::{
    AccountSchedulingResources,
    accounts::linked_quota::{LinkedQuotaProjection, LinkedQuotaSource, accepts_linked_quota},
    quota::LinkedAccountQuotaEvidence,
};

pub(super) fn project_linked_quota_references(
    resources: &mut AccountSchedulingResources,
    settings: &GatewaySettings,
    accounts: &[LocalAccountRecord],
    credentials: &HashMap<String, Option<AccountCredentialFacts>>,
    now_ms: u64,
) {
    for (group, selected) in selected_route_accounts(settings, accounts) {
        LinkedQuotaProjection::from_sources(
            linked_quota_sources(group, selected, accounts, credentials, now_ms),
            now_ms,
        )
        .apply_to(
            resources,
            &selected.account.id,
            &selected.account.subscription,
            selected.account.subscription.plan_type.as_deref(),
            now_ms,
            |id| {
                let reader = accounts.iter().find(|row| row.account.id == id)?;
                super::spending::reader_deadline(reader, now_ms)
            },
        );
    }
}

pub(in crate::local_pool) fn account_quota_limit_references(
    settings: &GatewaySettings,
    accounts: &[LocalAccountRecord],
    credentials: &HashMap<String, Option<AccountCredentialFacts>>,
    now_ms: u64,
) -> BTreeMap<String, Vec<LinkedAccountQuotaEvidence>> {
    selected_route_accounts(settings, accounts)
        .filter_map(|(group, selected)| {
            let readers =
                linked_quota_limit_readers(group, selected, accounts, credentials, now_ms);
            (!readers.is_empty()).then(|| (selected.account.id.clone(), readers))
        })
        .collect()
}

pub(in crate::local_pool) fn linked_quota_limit_readers(
    group: &AccountRouteGroup,
    selected: &LocalAccountRecord,
    accounts: &[LocalAccountRecord],
    credentials: &HashMap<String, Option<AccountCredentialFacts>>,
    now_ms: u64,
) -> Vec<LinkedAccountQuotaEvidence> {
    linked_quota_sources(group, selected, accounts, credentials, now_ms)
        .filter_map(|source| source.limit_evidence())
        .collect()
}

fn selected_route_accounts<'a>(
    settings: &'a GatewaySettings,
    accounts: &'a [LocalAccountRecord],
) -> impl Iterator<Item = (&'a AccountRouteGroup, &'a LocalAccountRecord)> {
    settings.account_routes.iter().filter_map(move |group| {
        let selected = accounts
            .iter()
            .find(|account| account.account.id == group.selected_account_id)?;
        Some((group, selected))
    })
}

fn linked_quota_sources<'a>(
    group: &'a AccountRouteGroup,
    selected: &'a LocalAccountRecord,
    accounts: &'a [LocalAccountRecord],
    credentials: &'a HashMap<String, Option<AccountCredentialFacts>>,
    now_ms: u64,
) -> impl Iterator<Item = LinkedQuotaSource<'a>> {
    let account = &selected.account;
    let use_linked = credentials
        .get(&account.id)
        .and_then(Option::as_ref)
        .is_some_and(|facts| {
            group.selected_account_id == account.id
                && facts.plan_use_enabled
                && selected.can_monitor_quota()
                && accepts_linked_quota(
                    facts.oauth_client_kind,
                    account.candidate_health(),
                    account.draining,
                    &account.quota,
                )
        });
    use_linked
        .then(|| linked_account_connections(group, &account.id, accounts, credentials))
        .into_iter()
        .flatten()
        .filter_map(move |(record, facts)| {
            if !facts.has_oauth || !can_share_linked_metadata(record, facts, now_ms) {
                return None;
            }
            let account = &record.account;
            LinkedQuotaSource::from_reader(
                account.id.as_str(),
                facts.oauth_client_kind,
                &account.quota,
                account.subscription.active_until_ms,
                facts.access_only_expiry_ms(),
            )
        })
}

#[cfg(test)]
mod tests;
