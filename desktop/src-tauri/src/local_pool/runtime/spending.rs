use crate::local_pool::models::LocalAccountRecord;
use crate::local_pool::refresh::ExcelReader;
use std::collections::BTreeMap;
use zenith_relay_core::{
    providers::chatgpt::{OAuthClientKind, SUBSCRIPTION_REFRESH_INTERVAL_MS},
    quota::QuotaSpendDeadline,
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

pub(super) fn reader_deadline(
    reader: &LocalAccountRecord,
    now_ms: u64,
) -> Option<(Option<&str>, QuotaSpendDeadline)> {
    let subscription = &reader.account.subscription;
    let interval =
        if reader.oauth_client_kind == Some(OAuthClientKind::ExcelBps) && !reader.account.in_pool {
            ExcelReader::subscription_interval(subscription, now_ms)
        } else {
            SUBSCRIPTION_REFRESH_INTERVAL_MS
        };
    Some((
        subscription.plan_type.as_deref(),
        QuotaSpendDeadline::from_subscription(subscription, now_ms, interval)?,
    ))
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
