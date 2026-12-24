#[cfg(test)]
use super::accounts::quota_refresh::{AccountQuotaOutcome, AccountQuotaRefreshResponse};
use super::state::DesktopState;
use tauri::{AppHandle, Manager};
#[cfg(test)]
use zenith_relay_core::automations::{WakePermit, WakeVerificationOutcome};

mod loops;
mod wake_policy;
mod wake_worker;
mod weekly_capacity;

pub(crate) use loops::refresh_account_models_in_background;

pub(super) use wake_policy::codex_wake_policy;
#[cfg(test)]
use wake_worker::{execute_wake_permit, verification_from_refresh};

const WAKE_BATCH_SIZE: usize = 2;
const WORKER_ERROR_RETRY_MS: u64 = 60_000;

pub(crate) fn start(app: AppHandle) {
    weekly_capacity::start(app.clone());
    crate::diagnostics::record_operation("background", "workers_started", &[]);
    if let Err(error) = app.state::<DesktopState>().start_refresh() {
        crate::diagnostics::record_error(
            "account-refresh",
            Some("start_failed"),
            &error.message,
            &[],
        );
    }
    loops::start_catalog_refresh(&app);
    let _codex_release_worker = tauri::async_runtime::spawn(loops::codex_release_loop());
    let maintenance_app = app.clone();
    let _maintenance_worker = tauri::async_runtime::spawn(async move {
        loops::usage_maintenance_loop(maintenance_app).await;
    });
    let _wake_worker = tauri::async_runtime::spawn(async move {
        wake_worker::wake_loop(app).await;
    });
}
#[cfg(test)]
mod tests;
