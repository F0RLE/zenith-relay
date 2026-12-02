use crate::local_pool::{
    accounts::{pool_resources::linked_quota_readers, records::candidate_health},
    models::{AccountRouteGroup, GatewaySettings, LocalAccountRecord},
    state::AccountCredentialFacts,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use zenith_relay_core::{
    CandidateQuotaReference, QUOTA_STALE_AFTER_MS,
    accounts::{AccountAuthState, AccountHealthState},
    providers::chatgpt::OAuthClientKind,
    quota::{AccountQuotaEvidence, LinkedAccountQuotaEvidence},
};

pub(super) fn siwc_accounts_without_plan(
    settings: &GatewaySettings,
    accounts: &[LocalAccountRecord],
    credentials: &HashMap<String, Option<AccountCredentialFacts>>,
) -> BTreeSet<String> {
    let mut unreported = BTreeSet::new();
    let mut linked_plans = HashSet::new();
    for record in accounts {
        let account = &record.account;
        let Some(facts) = credentials.get(&account.id).and_then(Option::as_ref) else {
            continue;
        };
        let has_plan = account
            .subscription
            .plan_type
            .as_deref()
            .is_some_and(|plan| !plan.trim().is_empty());
        if facts.oauth_client_kind == OAuthClientKind::Siwc {
            if account.in_pool && !has_plan {
                unreported.insert(account.id.clone());
            }
        } else if has_plan
            && record.can_monitor_quota()
            && !account.draining
            && account.auth_state != AccountAuthState::Error
            && !matches!(
                account.health,
                AccountHealthState::Blocked | AccountHealthState::Unhealthy
            )
        {
            // Like the plan badge, count a linked plan independently of quota or expiry.
            linked_plans.insert(account.id.as_str());
        }
    }
    for group in &settings.account_routes {
        let has_linked_plan = group
            .account_ids
            .iter()
            .any(|id| linked_plans.contains(id.as_str()));
        for id in &group.account_ids {
            if has_linked_plan || id != &group.selected_account_id {
                unreported.remove(id);
            }
        }
    }
    unreported
}

pub(super) fn account_quota_references(
    settings: &GatewaySettings,
    accounts: &[LocalAccountRecord],
    credentials: &HashMap<String, Option<AccountCredentialFacts>>,
    now_ms: u64,
) -> BTreeMap<String, CandidateQuotaReference> {
    let mut references = BTreeMap::new();
    for (group, selected) in selected_route_accounts(settings, accounts) {
        let Some(readers) = siwc_quota_readers(group, selected, accounts, credentials, now_ms)
        else {
            continue;
        };
        let reference = readers
            .filter_map(|(account, facts)| quota_reference(account, facts, now_ms))
            .reduce(|current, next| {
                if (next.block_when_exhausted, next.observed_at_ms)
                    > (current.block_when_exhausted, current.observed_at_ms)
                {
                    next
                } else {
                    current
                }
            });
        if let Some(reference) = reference {
            references.insert(selected.account.id.clone(), reference);
        }
    }
    references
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
    let Some(readers) = siwc_quota_readers(group, selected, accounts, credentials, now_ms) else {
        return Vec::new();
    };
    readers
        .filter_map(|(account, facts)| {
            Some(LinkedAccountQuotaEvidence {
                source_account_id: account.account.id.clone(),
                windows: AccountQuotaEvidence::from_snapshot(&account.account.quota)
                    .with_source_expiry(quota_reader_expiry(account, facts)?),
                excel_bps: facts.oauth_client_kind == OAuthClientKind::ExcelBps,
            })
        })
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

fn siwc_quota_readers<'a>(
    group: &'a AccountRouteGroup,
    selected: &'a LocalAccountRecord,
    accounts: &'a [LocalAccountRecord],
    credentials: &'a HashMap<String, Option<AccountCredentialFacts>>,
    now_ms: u64,
) -> Option<impl Iterator<Item = (&'a LocalAccountRecord, AccountCredentialFacts)> + 'a> {
    let account = &selected.account;
    let facts = credentials.get(&account.id)?.as_ref()?;
    (group.selected_account_id == account.id
        && facts.oauth_client_kind == OAuthClientKind::Siwc
        && facts.plan_use_enabled
        && selected.can_monitor_quota()
        && !account.draining
        && candidate_health(account).is_eligible()
        && !account.quota.has_reported_base_quota())
    .then(|| linked_quota_readers(group, &account.id, accounts, credentials, now_ms))
}

fn quota_reader_expiry(account: &LocalAccountRecord, facts: AccountCredentialFacts) -> Option<u64> {
    if !facts.has_oauth
        || !candidate_health(&account.account).is_eligible()
        || account.account.quota.error.is_some()
    {
        return None;
    }
    Some(
        account
            .account
            .subscription
            .active_until_ms
            .into_iter()
            .chain(facts.access_only_expiry_ms())
            .min()
            .unwrap_or(u64::MAX),
    )
}

fn quota_reference(
    account: &LocalAccountRecord,
    facts: AccountCredentialFacts,
    now_ms: u64,
) -> Option<CandidateQuotaReference> {
    let quota = &account.account.quota;
    let bps = facts.oauth_client_kind == OAuthClientKind::ExcelBps;
    let source_expiry_ms = quota_reader_expiry(account, facts)?;
    let valid_until = |observed_at_ms: u64, reset_at_ms: Option<u64>| {
        (observed_at_ms != 0 && observed_at_ms <= now_ms)
            .then(|| {
                source_expiry_ms
                    .min(observed_at_ms.saturating_add(QUOTA_STALE_AFTER_MS))
                    .min(reset_at_ms.unwrap_or(u64::MAX))
            })
            .filter(|&until| until > now_ms)
    };
    let reference =
        |remaining_basis_points, observed_at_ms, valid_until_ms, expected_reset_at_ms| {
            CandidateQuotaReference {
                source_account_id: account.account.id.clone(),
                remaining_basis_points,
                observed_at_ms,
                valid_until_ms: Some(valid_until_ms),
                block_when_exhausted: bps,
                expected_reset_at_ms,
            }
        };
    if bps {
        // A single fresh exhausted window suffices. Resetting a different
        // window does not reopen this one or renew its observation.
        let mut exhausted = quota
            .standard_windows()
            .filter(|window| window.available_basis_points == Some(0))
            .peekable();
        if exhausted.peek().is_some() {
            let mut expected_reset = Some(0);
            return exhausted
                .filter_map(|window| {
                    let until = valid_until(window.observed_at_ms, window.reset_at_ms)?;
                    expected_reset = expected_reset
                        .zip(window.reset_at_ms)
                        .map(|(latest, reset)| reset.max(latest));
                    Some((until, window.observed_at_ms))
                })
                .max()
                .map(|(until, observed)| {
                    reference(
                        0,
                        observed,
                        until,
                        expected_reset.filter(|&reset| reset < source_expiry_ms),
                    )
                });
        }
        if quota.limit_reached {
            let observed = quota.quota_observed_at_ms()?;
            let until = valid_until(
                observed,
                quota
                    .standard_windows()
                    .filter_map(|window| window.reset_at_ms)
                    .min(),
            )?;
            return Some(reference(0, observed, until, None));
        }
    }
    let mut observed_at_ms = None;
    let mut remaining = 10_000_u64;
    let mut valid_until_ms = source_expiry_ms;
    for window in quota.standard_windows() {
        let value = u64::from(window.available_basis_points?);
        if value > 10_000 {
            return None;
        }
        valid_until_ms =
            valid_until_ms.min(valid_until(window.observed_at_ms, window.reset_at_ms)?);
        remaining = remaining.min(value);
        observed_at_ms = Some(
            observed_at_ms.map_or(window.observed_at_ms, |previous: u64| {
                previous.min(window.observed_at_ms)
            }),
        );
    }
    Some(reference(
        if quota.limit_reached { 0 } else { remaining },
        observed_at_ms?,
        valid_until_ms,
        None,
    ))
}

#[cfg(test)]
mod tests;
