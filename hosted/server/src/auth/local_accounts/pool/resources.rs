use super::{Account, Store, automations, can_dispatch, health, linked_quota_reader, now_ms};
use std::collections::HashMap;
use zenith_relay_core::{
    AccountSchedulingResources, GatewayRuntime,
    accounts::linked_quota::{LinkedQuotaProjection, LinkedQuotaSource, accepts_linked_quota},
    providers::chatgpt::SUBSCRIPTION_REFRESH_INTERVAL_MS,
    quota::QuotaSpendDeadline,
};

pub(super) fn publish(runtime: &GatewayRuntime, store: &Store) {
    runtime.set_account_scheduling_resources(project(store, now_ms()));
}

pub(super) fn project(store: &Store, now: u64) -> AccountSchedulingResources {
    let mut resources = AccountSchedulingResources::default();
    for (card, route) in
        super::rotation::inventory(&store.accounts, &store.routes).selected_by_card()
    {
        resources
            .capacity_cards
            .insert(route.operating.binding.to_string(), card);
    }
    for row in store
        .accounts
        .iter()
        .filter(|row| store.auth.account(row.method) && can_dispatch(row, now))
    {
        let key = row.operating.binding.to_string();
        if let Some(deadline) = spend_deadline(row, now) {
            resources.spend_deadlines.insert(key, deadline);
        }
    }
    resources.quota_limits.extend(
        store
            .accounts
            .iter()
            .filter(|row| {
                row.trash.is_none()
                    && store.auth.account(row.method)
                    && row.operating.in_pool
                    && !row.operating.quota_limits.is_unlimited()
            })
            .map(|row| {
                (
                    row.operating.binding.to_string(),
                    row.operating.quota_limits,
                )
            }),
    );
    let rows: HashMap<_, _> = store
        .accounts
        .iter()
        .filter(|row| store.auth.account(row.method))
        .map(|row| (row.id.to_string(), row))
        .collect();
    for group in &store.routes {
        let Some(&selected) = rows.get(&group.selected_account_id) else {
            continue;
        };
        if !can_dispatch(selected, now) {
            continue;
        }
        let key = selected.operating.binding.to_string();
        let mut peers = group
            .account_ids
            .iter()
            .filter_map(|id| rows.get(id).copied());
        LinkedQuotaProjection::from_sources(
            linked_quota_sources(selected, peers.clone(), now),
            now,
        )
        .apply_to(
            &mut resources,
            &key,
            &selected.operating.subscription,
            selected.observed_plan(),
            now,
            |id| {
                let binding = uuid::Uuid::parse_str(id).ok()?;
                let reader = peers.find(|row| row.operating.binding == binding)?;
                Some((reader.observed_plan(), spend_deadline(reader, now)?))
            },
        );
    }
    automations::apply_reset_budgets(store, &mut resources.spend_deadlines, now);
    resources
}

fn spend_deadline(account: &Account, now: u64) -> Option<QuotaSpendDeadline> {
    QuotaSpendDeadline::from_subscription(
        &account.operating.subscription,
        now,
        SUBSCRIPTION_REFRESH_INTERVAL_MS,
    )
}

fn usable_reader(row: &Account, now: u64) -> Option<Option<u64>> {
    if !health(row).is_eligible() {
        return None;
    }
    linked_quota_reader(row, now)
}

pub(super) fn linked_quota_sources<'a>(
    selected: &Account,
    readers: impl Iterator<Item = &'a Account>,
    now: u64,
) -> impl Iterator<Item = LinkedQuotaSource<'a>> {
    let allowed = selected.operating.enabled
        && accepts_linked_quota(
            selected.method,
            health(selected),
            selected.operating.member_rules.draining,
            &selected.operating.quota,
        );
    readers.filter_map(move |row| {
        if !allowed {
            return None;
        }
        LinkedQuotaSource::from_reader(
            row.operating.binding.to_string(),
            row.method,
            &row.operating.quota,
            row.operating.subscription.active_until_ms,
            usable_reader(row, now)?,
        )
    })
}
