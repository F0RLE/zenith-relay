use crate::local_pool::{
    error::Result, state::DesktopState, weekly_capacity::WeeklyCapacityInputs,
};
use std::{sync::Arc, time::Duration};
use tauri::{AppHandle, Emitter, Listener, Manager};
use tokio::sync::Notify;

#[cfg(test)]
mod tests;

/// One coalesced worker follows existing persisted-state events even while the
/// window is hidden. No provider polling and no full UI snapshot/model projection.
pub(super) fn start(app: AppHandle) {
    let changed = Arc::new(Notify::new());
    let notify = changed.clone();
    app.listen("zenith-state-changed", move |_| notify.notify_one());
    changed.notify_one();
    tauri::async_runtime::spawn(async move {
        loop {
            changed.notified().await;
            tokio::time::sleep(Duration::from_millis(250)).await;
            let state = app.state::<DesktopState>().inner().clone();
            let result = tauri::async_runtime::spawn_blocking(move || collect(&state)).await;
            match result {
                Ok(Ok(true)) => {
                    let _ = app.emit("zenith-state-changed", ());
                }
                Ok(Ok(false)) => {}
                _ => crate::diagnostics::record_error(
                    "weekly-capacity",
                    Some("observation_failed"),
                    "Weekly capacity observation could not be stored",
                    &[],
                ),
            }
        }
    });
}

fn collect(state: &DesktopState) -> Result<bool> {
    let (accounts, routes, coverage) = {
        let store = state.store()?;
        (
            store.accounts().to_vec(),
            store.gateway().account_routes.clone(),
            store.gateway().weekly_capacity_coverage.clone(),
        )
    };
    let facts = state.cached_account_credential_facts(&accounts)?;
    let catalog = state.pricing_catalog();
    let before = state.telemetry.weekly_capacity_revision();
    WeeklyCapacityInputs::new(
        &accounts,
        &routes,
        &facts,
        &coverage,
        &catalog,
        zenith_relay_core::unix_time_ms(),
    )
    .record(&state.telemetry)?;
    Ok(before != state.telemetry.weekly_capacity_revision())
}
