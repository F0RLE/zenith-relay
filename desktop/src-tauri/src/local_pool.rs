pub(crate) mod account_move;
pub(crate) mod accounts;
pub(crate) mod applications;
mod auth_page_patterns;
pub(crate) mod background;
mod client_auth_watchdog;
pub mod commands;
mod error;
mod host;
pub(crate) mod hosted_copy;
mod models;
pub(crate) mod profiles;
mod refresh;
mod response_affinity;
mod runtime;
mod source_connection;
mod state;
mod store;
mod usage_writer;
mod weekly_capacity;

use std::{fs, path::Path, time::Instant};

pub use state::DesktopState;

pub(crate) fn prepare_storage(root: &Path) -> error::Result<()> {
    create_storage_directory(root)?;
    state::migrate_storage_layout(root)
}

pub fn initialize(
    app: &tauri::AppHandle,
    relay_root: std::path::PathBuf,
    directory_ready: std::time::Duration,
) -> error::Result<DesktopState> {
    applications::validate();
    let started = Instant::now();
    let vault_started = Instant::now();
    let storage_paths = crate::storage_paths::StoragePaths::from_root(&relay_root);
    store::secret_store::initialize(&storage_paths.vault_root(), &storage_paths.migration_root())?;
    if accounts::oauth_flow::retire_legacy(&storage_paths.transient_root()).is_err() {
        crate::diagnostics::record_error(
            "desktop-startup",
            Some("oauth_cleanup_incomplete"),
            "Previous OAuth sign-in cleanup incomplete; check temporary storage.",
            &[],
        );
    }
    let continuation_state = zenith_relay_core::RuntimeContinuationStores::with_agent_message_key(
        store::secret_store::agent_message_key(&storage_paths.vault_root())?,
    );
    let vault_ms = vault_started.elapsed().as_secs_f64() * 1_000.0;
    let secrets_ready = started.elapsed();
    let desktop_state = DesktopState::open_with_continuation_state(relay_root, continuation_state)?;
    store::gateway_keys::retire_user_gateway_keys(&desktop_state)?;
    let state_ready = started.elapsed();
    desktop_state.set_app_handle(app.clone());
    let _ = desktop_state.record_performance("vault", vault_ms, Some("startup"));
    let _ = desktop_state.record_performance(
        "sqlite",
        desktop_state.telemetry.open_duration_ms(),
        Some("startup"),
    );
    if cfg!(debug_assertions) {
        eprintln!(
            "[startup] storage_dir={}ms secret_store={}ms local_state={}ms total={}ms",
            directory_ready.as_millis(),
            secrets_ready.as_millis(),
            (state_ready - secrets_ready).as_millis(),
            (directory_ready + state_ready).as_millis(),
        );
    }
    Ok(desktop_state)
}

/// Starts observers only after `DesktopState` has been registered in Tauri.
/// The watchdog obtains that state from `AppHandle`, so starting it during
/// initialization could race `app.manage` in optimized builds and abort the
/// desktop process before its first window was created.
pub(crate) fn start_client_auth_watchdog(app: tauri::AppHandle) {
    client_auth_watchdog::start(app);
}

fn create_storage_directory(path: &Path) -> error::Result<()> {
    fs::create_dir_all(path).map_err(|error| {
        layout_error(format!(
            "failed to create relay data directory {}: {error}",
            path.display()
        ))
    })?;
    let metadata = fs::symlink_metadata(path).map_err(|error| layout_error(error.to_string()))?;
    if !crate::files::is_real_directory(&metadata) {
        return Err(layout_error(format!(
            "relay data path must be a real directory: {}",
            path.display()
        )));
    }
    Ok(())
}

fn layout_error(message: impl Into<String>) -> error::LocalPoolError {
    error::LocalPoolError::new(error::ErrorCode::Io, message)
}
