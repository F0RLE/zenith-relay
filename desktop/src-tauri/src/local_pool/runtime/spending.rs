use crate::local_pool::state::AccountCredentialFacts;
use crate::local_pool::{
    accounts::pool_resources::weekly_reset_targets,
    models::{GatewaySettings, LocalAccountRecord},
};
use std::collections::{BTreeMap, HashMap};
use zenith_relay_core::{
    CandidateQuotaReference,
    automations::{
        WakeTask,
        reset_resources::{ResetTarget, rule_matches},
    },
    providers::chatgpt::SUBSCRIPTION_REFRESH_INTERVAL_MS,
    quota::{QuotaSpendDeadline, QuotaSpendResets, SubscriptionStatus},
};

pub(super) fn account_spend_deadlines(
    accounts: &[LocalAccountRecord],
    now_ms: u64,
) -> BTreeMap<String, QuotaSpendDeadline> {
    accounts
        .iter()
        .filter_map(|record| {
            if record.recovery.is_some() {
                return None;
            }
            QuotaSpendDeadline::from_subscription(
                &record.account.subscription,
                now_ms,
                SUBSCRIPTION_REFRESH_INTERVAL_MS,
            )
            .map(|deadline| (record.account.id.clone(), deadline))
        })
        .collect()
}

pub(super) fn inherit_linked_deadlines(
    deadlines: &mut BTreeMap<String, QuotaSpendDeadline>,
    accounts: &[LocalAccountRecord],
    references: &BTreeMap<String, CandidateQuotaReference>,
) {
    for (selected_id, reference) in references {
        if deadlines.contains_key(selected_id) {
            continue;
        }
        let Some(selected) = accounts.iter().find(|r| r.account.id == *selected_id) else {
            continue;
        };
        let Some(reader) = accounts
            .iter()
            .find(|r| r.account.id == reference.source_account_id)
        else {
            continue;
        };
        let subscription = &selected.account.subscription;
        if matches!(
            subscription.status,
            SubscriptionStatus::Expired | SubscriptionStatus::Forbidden
        ) || subscription.is_free_plan()
            || subscription
                .plan_type
                .as_ref()
                .is_some_and(|plan| reader.account.subscription.plan_type.as_ref() != Some(plan))
        {
            continue;
        }
        if let Some(mut deadline) = deadlines.get(&reader.account.id).copied() {
            deadline.valid_until_ms = deadline
                .valid_until_ms
                .min(reference.valid_until_ms.unwrap_or(u64::MAX));
            deadlines.insert(selected_id.clone(), deadline);
        }
    }
}

pub(super) fn apply_reset_budgets(
    deadlines: &mut BTreeMap<String, QuotaSpendDeadline>,
    settings: &GatewaySettings,
    accounts: &[LocalAccountRecord],
    wake_tasks: &[WakeTask],
    credentials: &HashMap<String, Option<AccountCredentialFacts>>,
    now_ms: u64,
) {
    if wake_tasks.is_empty() || deadlines.is_empty() {
        return;
    }
    for ResetTarget { reader, selected } in weekly_reset_targets(settings, accounts, credentials) {
        if !wake_tasks
            .iter()
            .any(|task| rule_matches(task, reader, selected))
        {
            continue;
        }
        let Some(deadline) = deadlines.get_mut(&selected.account.id) else {
            continue;
        };
        deadline.reset_credits = QuotaSpendResets::from_snapshot(
            &reader.account.quota,
            now_ms,
            zenith_relay_core::QUOTA_STALE_AFTER_MS,
        );
    }
}

pub(in crate::local_pool) async fn refresh_spending_policy(
    state: &crate::local_pool::state::DesktopState,
) -> crate::local_pool::error::Result<()> {
    if let Some(runtime) = state.gateway.runtime().await {
        let store = state.store()?;
        super::sync_account_scheduling_resources(state, &runtime, &store)?;
    }
    Ok(())
}
