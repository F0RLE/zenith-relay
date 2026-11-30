use crate::local_pool::{
    error::{CommandError, ErrorCode, LocalPoolError, Result},
    state::DesktopState,
    weekly_capacity::subscription_ledgers,
};
use serde::Deserialize;
use tauri::State;
use zenith_relay_core::unix_time_ms;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetWeeklyCapacityCoverageInput {
    account_id: String,
    ledger_key: String,
    mixed_usage: bool,
    expected_mixed_usage: bool,
}

#[tauri::command]
pub async fn set_local_weekly_capacity_coverage(
    input: SetWeeklyCapacityCoverageInput,
    state: State<'_, DesktopState>,
) -> std::result::Result<(), CommandError> {
    let _mutation = state.setup_guard().await;
    let worker = state.inner().clone();
    if super::super::run_blocking(move || update_coverage(&worker, input)).await? {
        state.oauth_events.emit_state_changed();
    }
    Ok(())
}

fn update_coverage(state: &DesktopState, input: SetWeeklyCapacityCoverageInput) -> Result<bool> {
    let (accounts, routes) = {
        let store = state.store()?;
        (
            store.accounts().to_vec(),
            store.gateway().account_routes.clone(),
        )
    };
    let facts = state.cached_account_credential_facts(&accounts)?;
    let ledger = subscription_ledgers(&accounts, &routes, &facts, unix_time_ms())
        .into_iter()
        .find(|ledger| ledger.account_ids.contains(&input.account_id))
        .ok_or_else(stale_coverage)?;
    let mut store = state.store()?;
    let mut gateway = store.gateway().clone();
    let coverage = &mut gateway.weekly_capacity_coverage;
    if ledger.ledger != input.ledger_key
        || coverage.relay_only_since(&ledger.ledger).is_none() != input.expected_mixed_usage
    {
        return Err(stale_coverage());
    }
    if !coverage.set_mixed(ledger.ledger, input.mixed_usage, unix_time_ms()) {
        return Ok(false);
    }
    store.replace_gateway(gateway)?;
    state.telemetry.mark_weekly_capacity_changed();
    Ok(true)
}

fn stale_coverage() -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::Conflict,
        "Subscription coverage changed. Refresh and try again.",
    )
}
