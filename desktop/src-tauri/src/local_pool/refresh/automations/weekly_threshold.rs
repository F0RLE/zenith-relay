use super::*;
use crate::local_pool::models::AutomationRecords;

use zenith_relay_core::automations::reset_resources::{
    self, resolve_threshold_redemption, threshold_pending_marker, threshold_window,
};

fn current_threshold_deadline(
    state: &DesktopState,
    response: &AccountQuotaRefreshResponse,
    fence: &AccountRefreshFence,
    member_fence: &AccountRefreshFence,
    now_ms: u64,
) -> Result<Option<u64>> {
    let store = state.store()?;
    let Some(ResetTarget { reader, selected }) =
        recheck_weekly_reset_target(state, &store, response, fence, member_fence)?
    else {
        return Ok(None);
    };
    let records = store.automations();
    Ok(threshold_window(
        reader,
        selected,
        &records.tasks,
        matches!(response.quota, AccountQuotaOutcome::Updated { .. }),
        now_ms,
    )
    .and_then(|window| window.reset_at_ms)
    .filter(|_| !already_attempted(records, store.gateway(), &fence.account_id, now_ms)))
}

#[cfg(test)]
fn has_pending_redemption(
    records: &AutomationRecords,
    settings: &crate::local_pool::models::GatewaySettings,
    account_id: &str,
) -> bool {
    reset_resources::has_pending_redemption(
        settings.account_route_scope(account_id),
        &records.weekly_reset_fingerprints,
    )
}

pub(super) fn has_pending_confirmation(
    records: &AutomationRecords,
    accounts: &[crate::local_pool::models::LocalAccountRecord],
    settings: &crate::local_pool::models::GatewaySettings,
    account_id: &str,
) -> bool {
    reset_resources::has_pending_confirmation(
        settings.account_route_scope(account_id),
        &records.weekly_reset_fingerprints,
        accounts,
    )
}

pub(super) fn already_attempted(
    records: &AutomationRecords,
    settings: &crate::local_pool::models::GatewaySettings,
    account_id: &str,
    now_ms: u64,
) -> bool {
    reset_resources::already_attempted(
        settings.account_route_scope(account_id),
        &records.weekly_reset_fingerprints,
        now_ms,
    )
}

pub(super) fn resolve_redemption(
    state: &DesktopState,
    response: &AccountQuotaRefreshResponse,
    fence: &AccountRefreshFence,
) -> Result<()> {
    if response.account.account.id != fence.account_id
        || !matches!(response.quota, AccountQuotaOutcome::Updated { .. })
    {
        return Ok(());
    }
    let mut store = state.store()?;
    let Some(settled) = store
        .automations()
        .weekly_reset_fingerprints
        .get(&fence.account_id)
        .and_then(|marker| {
            resolve_threshold_redemption(marker, &response.account.account.quota, current_time_ms())
        })
    else {
        return Ok(());
    };
    store.ensure_account_refresh_current(fence)?;
    if store
        .account(&fence.account_id)
        .is_none_or(|account| account.account.quota != response.account.account.quota)
    {
        return Ok(());
    }
    let mut records = store.automations().clone();
    records
        .weekly_reset_fingerprints
        .insert(fence.account_id.clone(), settled);
    store.replace_automations(records)
}

pub(super) async fn evaluate(
    run: &WeeklyResetRun<'_>,
) -> Result<Option<AccountQuotaRefreshResponse>> {
    let WeeklyResetRun {
        state,
        response,
        fence,
        member_fence,
        ..
    } = *run;
    let _reset = state.reset_redemption_guard().await;
    let Some(deadline) =
        current_threshold_deadline(state, response, fence, member_fence, current_time_ms())?
    else {
        return Ok(None);
    };
    let fingerprint = threshold_pending_marker(deadline);
    let refreshed = run
        .redeem(&fingerprint, |expiry| async move {
            let now_ms = current_time_ms();
            if expiry.is_some_and(|expiry| expiry <= now_ms) {
                return Ok(false);
            }
            Ok(
                current_threshold_deadline(state, response, fence, member_fence, now_ms)?
                    == Some(deadline),
            )
        })
        .await?;
    if let Some(response) = &refreshed {
        resolve_redemption(state, response, fence)?;
    }
    Ok(refreshed)
}

#[cfg(test)]
mod tests;
