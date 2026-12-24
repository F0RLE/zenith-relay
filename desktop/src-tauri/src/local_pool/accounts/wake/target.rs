use crate::local_pool::{
    accounts::pool_resources::{can_read_linked_quota, linked_account_connections},
    models::LocalAccountRecord,
    state::AccountCredentialFacts,
    store::LocalPoolStore,
};
use std::collections::HashMap;
use zenith_relay_core::{
    accounts::{
        AccountAuthMode, AccountHealthState,
        linked_quota::{QuotaReader, supports_native_quota, uses_linked_quota},
    },
    automations::wake_quota_reader_rank,
};

pub(in crate::local_pool) fn wake_member<'a>(
    store: &'a LocalPoolStore,
    account_id: &str,
) -> Option<&'a LocalAccountRecord> {
    let selected = store
        .gateway()
        .account_route_scope(account_id)
        .selected_id();
    store.account(selected).filter(|record| {
        record.recovery.is_none()
            && record.account.auth_mode == AccountAuthMode::OAuth
            && record.account.is_wake_eligible()
    })
}
pub(in crate::local_pool) fn wake_quota_reader<'a>(
    store: &'a LocalPoolStore,
    member: &'a LocalAccountRecord,
    credentials: &HashMap<String, Option<AccountCredentialFacts>>,
    now_ms: u64,
) -> Option<&'a LocalAccountRecord> {
    let id = member.account.id.as_str();
    let facts = credentials.get(id).and_then(Option::as_ref);
    let kind = facts
        .map(|facts| facts.oauth_client_kind)
        .or(member.oauth_client_kind);
    if member.account.subscription.is_expired_or_forbidden(now_ms) {
        return None;
    }
    if !kind.is_some_and(uses_linked_quota) {
        return (kind.is_none_or(supports_native_quota) && member.can_monitor_quota())
            .then_some(member);
    }
    if !facts.is_some_and(|facts| {
        facts.has_oauth
            && facts.plan_use_enabled
            && facts.access_only_expiry_ms().is_none_or(|at| at > now_ms)
    }) {
        return None;
    }
    let group = store.gateway().account_route_group(id)?;
    // Prefer a functioning ledger, then use a stable order among equals.
    let (reader, _) = linked_account_connections(group, id, store.accounts(), credentials)
        .filter(|(record, facts)| {
            can_read_linked_quota(record, *facts, now_ms)
                && record.account.health != AccountHealthState::Blocked
                && !record.account.subscription.is_expired_or_forbidden(now_ms)
        })
        .min_by_key(|(record, facts)| {
            (
                wake_quota_reader_rank(
                    &record.account.quota,
                    QuotaReader::from(facts.oauth_client_kind) == QuotaReader::SharedLimit,
                ),
                record.account.id.as_str(),
            )
        })?;
    store.account(&reader.account.id)
}
