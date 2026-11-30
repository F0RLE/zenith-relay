use super::*;
use crate::local_pool::models::AutomationRecords;

use zenith_relay_core::automations::reset_resources::{
    PENDING_SUFFIX as PENDING, THRESHOLD_PREFIX as PREFIX, threshold_window,
};

fn current_threshold_deadline(
    state: &DesktopState,
    response: &AccountQuotaRefreshResponse,
    fence: &AccountRefreshFence,
    member_fence: &AccountRefreshFence,
    now_ms: u64,
) -> Result<Option<u64>> {
    let store = state.store()?;
    store.ensure_account_refresh_current(fence)?;
    store.ensure_account_refresh_current(member_fence)?;
    let credentials = linked_credential_facts(state, &store, [fence.account_id.as_str()])?;
    let Some(ResetTarget { reader, selected }) =
        current_weekly_reset_target(&store, response, &fence.account_id, &credentials)
    else {
        return Ok(None);
    };
    if selected.account.id != member_fence.account_id {
        return Ok(None);
    }
    let records = store.automations();
    let Some(deadline) = threshold_window(
        reader,
        selected,
        &records.tasks,
        matches!(response.quota, AccountQuotaOutcome::Updated { .. }),
        now_ms,
    )
    .and_then(|window| window.reset_at_ms) else {
        return Ok(None);
    };
    if has_pending_confirmation(
        records,
        store.accounts(),
        store.gateway(),
        &fence.account_id,
    ) || already_attempted(records, store.gateway(), &fence.account_id, now_ms)
    {
        return Ok(None);
    }
    Ok(Some(deadline))
}

#[cfg(test)]
fn has_pending_redemption(
    records: &AutomationRecords,
    settings: &crate::local_pool::models::GatewaySettings,
    account_id: &str,
) -> bool {
    zenith_relay_core::automations::reset_resources::has_pending_redemption(
        &settings.account_routes,
        &records.weekly_reset_fingerprints,
        account_id,
    )
}

pub(super) fn has_pending_confirmation(
    records: &AutomationRecords,
    accounts: &[crate::local_pool::models::LocalAccountRecord],
    settings: &crate::local_pool::models::GatewaySettings,
    account_id: &str,
) -> bool {
    zenith_relay_core::automations::reset_resources::has_pending_confirmation(
        &settings.account_routes,
        &records.weekly_reset_fingerprints,
        accounts,
        account_id,
    )
}

fn already_attempted(
    records: &AutomationRecords,
    settings: &crate::local_pool::models::GatewaySettings,
    account_id: &str,
    now_ms: u64,
) -> bool {
    zenith_relay_core::automations::reset_resources::already_attempted(
        &settings.account_routes,
        &records.weekly_reset_fingerprints,
        account_id,
        now_ms,
    )
}

/// Only a fresh complete weekly ledger confirms an ambiguous redemption.
pub(super) fn confirm_redemption(
    state: &DesktopState,
    response: &AccountQuotaRefreshResponse,
    fence: &AccountRefreshFence,
) -> Result<()> {
    if !matches!(response.quota, AccountQuotaOutcome::Updated { .. })
        || fresh_weekly_reset_window(&response.account.account.quota, current_time_ms()).is_none_or(
            |window| {
                window.available_basis_points != Some(10_000)
                    || window.explicitly_full == Some(false)
            },
        )
    {
        return Ok(());
    }
    let mut store = state.store()?;
    store.ensure_account_refresh_current(fence)?;
    if store
        .account(&fence.account_id)
        .is_none_or(|account| account.account.quota != response.account.account.quota)
    {
        return Ok(());
    }
    let mut records = store.automations().clone();
    let Some(marker) = records.weekly_reset_fingerprints.get_mut(&fence.account_id) else {
        return Ok(());
    };
    if marker.starts_with(PREFIX) && marker.ends_with(PENDING) {
        marker.truncate(marker.len() - PENDING.len());
        store.replace_automations(records)?;
    }
    Ok(())
}

pub(super) async fn evaluate(
    state: &DesktopState,
    response: &AccountQuotaRefreshResponse,
    fence: &AccountRefreshFence,
    member_fence: &AccountRefreshFence,
) -> Result<Option<AccountQuotaRefreshResponse>> {
    let _reset = state.reset_redemption_guard().await;
    let Some(deadline) =
        current_threshold_deadline(state, response, fence, member_fence, current_time_ms())?
    else {
        return Ok(None);
    };
    let fingerprint = format!("{PREFIX}{deadline}{PENDING}");
    let attempt = ResetAttempt::new(ResetOrigin::WeeklyThreshold(
        &response.account.account.quota,
    ));
    let redeemed = consume_reset_credit_when(
        state,
        fence,
        Some(&fingerprint),
        &attempt,
        |expiry| async move {
            let now_ms = current_time_ms();
            if expiry.is_some_and(|expiry| expiry <= now_ms) {
                return Ok(false);
            }
            Ok(
                current_threshold_deadline(state, response, fence, member_fence, now_ms)?
                    == Some(deadline),
            )
        },
    )
    .await;
    if !redeemed.is_ok_and(|redeemed| redeemed) {
        return Ok(None);
    }
    let Some(refreshed) = verify_automatic_weekly_reset(state, fence, &attempt).await? else {
        return Ok(None);
    };
    confirm_redemption(state, &refreshed, fence)?;
    Ok(Some(refreshed))
}

#[cfg(test)]
mod tests;
