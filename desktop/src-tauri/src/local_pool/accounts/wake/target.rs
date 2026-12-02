use crate::local_pool::{
    accounts::pool_resources::linked_quota_readers, models::LocalAccountRecord,
    state::AccountCredentialFacts, store::LocalPoolStore,
};
use std::collections::HashMap;
use zenith_relay_core::{
    accounts::{AccountAuthMode, AccountHealthState, AccountRecord},
    providers::chatgpt::OAuthClientKind,
    quota::{QuotaWindow, QuotaWindowKind, SubscriptionStatus},
    scheduler::QUOTA_STALE_AFTER_MS,
};

pub(in crate::local_pool) fn wake_member<'a>(
    store: &'a LocalPoolStore,
    account_id: &str,
) -> Option<&'a LocalAccountRecord> {
    let selected = store
        .gateway()
        .account_route_group(account_id)
        .map_or(account_id, |group| group.selected_account_id.as_str());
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
    if !subscription_current(&member.account, now_ms) {
        return None;
    }
    if kind != Some(OAuthClientKind::Siwc) {
        return member.can_monitor_quota().then_some(member);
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
    let (reader, _) = linked_quota_readers(group, id, store.accounts(), credentials, now_ms)
        .filter(|(record, _)| {
            record.account.health != AccountHealthState::Blocked
                && subscription_current(&record.account, now_ms)
        })
        .min_by_key(|(record, facts)| {
            (
                record.account.quota.error.is_some(),
                !record.account.quota.primary.as_ref().is_some_and(|window| {
                    window.available_basis_points.is_some() || window.explicitly_full.is_some()
                }),
                facts.oauth_client_kind != OAuthClientKind::ExcelBps,
                record.account.id.as_str(),
            )
        })?;
    store.account(&reader.account.id)
}

pub(in crate::local_pool) fn fresh_full_primary(
    account: &AccountRecord,
    now_ms: u64,
) -> Option<&QuotaWindow> {
    account.quota.primary.as_ref().filter(|window| {
        account.quota.error.is_none()
            && !account.quota.limit_reached
            && window.kind == QuotaWindowKind::Primary
            && window.is_fully_available()
            && window
                .reset_at_ms
                .is_none_or(|at| at <= window.observed_at_ms || at > now_ms)
            && now_ms
                .checked_sub(window.observed_at_ms)
                .is_some_and(|age| age <= QUOTA_STALE_AFTER_MS)
    })
}

fn subscription_current(account: &AccountRecord, now_ms: u64) -> bool {
    !matches!(
        account.subscription.status,
        SubscriptionStatus::Expired | SubscriptionStatus::Forbidden
    ) && account
        .subscription
        .active_until_ms
        .is_none_or(|at| at > now_ms)
}
