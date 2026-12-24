use crate::local_pool::{
    accounts::{
        NativeSecretBackend,
        credentials::CredentialStore,
        proxy::{COMMON_PROXY_SECRET_REF, PROXY_POOL_SECRET_REF},
    },
    commands::profiles::restore_managed_profiles_before_reset,
    error::{CommandError, ErrorCode, LocalPoolError},
    state::DesktopState,
    store::secret_store,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufWriter, Write},
    path::Path,
};
use tauri::{AppHandle, State};
use zenith_relay_core::{
    atomic_file::{StagedWrite, StagingMode},
    protocol::UsageQuery,
};

#[tauri::command]
pub async fn recover_local_account(
    account_id: String,
    confirm_external_owner_stopped: bool,
    state: State<'_, DesktopState>,
) -> Result<(), CommandError> {
    let _mutation = state.setup_guard().await;
    state
        .store()?
        .recover_account_locally(&account_id, confirm_external_owner_stopped)?;
    Ok(())
}

mod export;
pub(crate) use export::write_account_export;
use export::{invalid_text, pick_json_export_path, write_export};

const MAX_EXPORT_TEXT: usize = 512;

#[tauri::command]
pub async fn export_request_diagnostics(
    request_id: String,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<Option<String>, CommandError> {
    if request_id.trim().is_empty() || invalid_text(&request_id) {
        return Err(LocalPoolError::invalid_state("Invalid request identifier").into());
    }
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let document = state.telemetry.request_diagnostics(&request_id)?;
        write_export("relay-request-diagnostics", &document, &app)
    })
    .await
    .map_err(|_| LocalPoolError::new(ErrorCode::Io, "Diagnostic export was interrupted"))?
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayFolder {
    Root,
    Config,
    Data,
    Database,
    #[cfg(not(target_os = "macos"))]
    Profiles,
    Recovery,
    Cache,
    Temp,
    Logs,
    ErrorLogs,
    CrashLogs,
    OperationLogs,
    ProfileBackups,
    ClaudeDesktopBackups,
    #[serde(rename = "opencode_backups")]
    OpenCodeBackups,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayStorageInfo {
    root_path: String,
    config_path: String,
    data_path: String,
    database_path: String,
    profiles_path: Option<String>,
    recovery_path: String,
    cache_path: String,
    temp_path: String,
    logs_path: String,
    error_logs_path: String,
    crash_logs_path: String,
    operation_logs_path: String,
}

#[tauri::command]
pub fn get_relay_storage_info(state: State<'_, DesktopState>) -> RelayStorageInfo {
    let paths = state.storage_paths();
    RelayStorageInfo {
        root_path: state.root.to_string_lossy().into_owned(),
        config_path: paths.config_root().to_string_lossy().into_owned(),
        data_path: state.data_root().to_string_lossy().into_owned(),
        database_path: paths.database_root().to_string_lossy().into_owned(),
        profiles_path: (!cfg!(target_os = "macos"))
            .then(|| paths.profiles_root().to_string_lossy().into_owned()),
        recovery_path: paths.recovery_root().to_string_lossy().into_owned(),
        cache_path: state.cache_root().to_string_lossy().into_owned(),
        temp_path: state.transient_root().to_string_lossy().into_owned(),
        logs_path: state.logs_root().to_string_lossy().into_owned(),
        error_logs_path: state.error_logs_root().to_string_lossy().into_owned(),
        crash_logs_path: state.crash_logs_root().to_string_lossy().into_owned(),
        operation_logs_path: state.operation_logs_root().to_string_lossy().into_owned(),
    }
}

#[tauri::command]
pub async fn open_relay_folder(
    folder: RelayFolder,
    state: State<'_, DesktopState>,
) -> Result<(), CommandError> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if matches!(folder, RelayFolder::Logs | RelayFolder::OperationLogs) {
            crate::diagnostics::memory::record_snapshot(&state, "logs_opened");
        }
        let paths = state.storage_paths();
        let folder_path = match folder {
            RelayFolder::Root => state.root.clone(),
            RelayFolder::Config => paths.config_root(),
            RelayFolder::Data => state.data_root(),
            RelayFolder::Database => paths.database_root(),
            #[cfg(not(target_os = "macos"))]
            RelayFolder::Profiles => paths.profiles_root(),
            RelayFolder::Recovery => paths.recovery_root(),
            RelayFolder::Cache => state.cache_root(),
            RelayFolder::Temp => state.transient_root(),
            RelayFolder::Logs => state.logs_root(),
            RelayFolder::ErrorLogs => state.error_logs_root(),
            RelayFolder::CrashLogs => state.crash_logs_root(),
            RelayFolder::OperationLogs => state.operation_logs_root(),
            RelayFolder::ProfileBackups => state.profile_backup_root(),
            RelayFolder::ClaudeDesktopBackups => state.claude_desktop_backup_root(),
            RelayFolder::OpenCodeBackups => state.opencode_backup_root(),
        };
        crate::platform::ensure_local_data_directory(&folder_path).map_err(io_error)?;
        open::that_detached(folder_path).map_err(|error| io_error(error.to_string()))
    })
    .await
    .map_err(|_| io_error("Opening the folder was interrupted"))?
}

#[tauri::command]
pub async fn reset_local_pool_data(state: State<'_, DesktopState>) -> Result<(), CommandError> {
    let _mutation = state.setup_guard().await;
    crate::local_pool::profiles::claude_desktop::restore_connection(&state)?;
    restore_managed_profiles_before_reset(&state).await?;
    state.gateway.stop().await;
    let (source_refs, account_ids, key_refs) = {
        let mut store = state.store()?;
        let refs = (
            store
                .sources()
                .iter()
                .map(|source| source.secret_ref.clone())
                .collect::<Vec<_>>(),
            store
                .accounts()
                .iter()
                .map(|account| account.account.id.clone())
                .chain(
                    store
                        .account_trash()
                        .iter()
                        .map(|entry| entry.record.account.id.clone()),
                )
                .collect::<Vec<_>>(),
            store
                .keys()
                .iter()
                .map(|key| key.secret_ref.clone())
                .collect::<Vec<_>>(),
        );
        store.reset_local_records()?;
        refs
    };
    state.telemetry.clear()?;

    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let mut failed = false;
    for secret_ref in source_refs.into_iter().chain(key_refs) {
        failed |= secret_store::delete(&secret_ref).is_err();
    }
    for account_id in account_ids {
        failed |= credentials.delete(&account_id).is_err();
    }
    state.application_proxies.revoke(|_| true);
    failed |= secret_store::delete(COMMON_PROXY_SECRET_REF).is_err();
    failed |= secret_store::delete(PROXY_POOL_SECRET_REF).is_err();
    failed |=
        secret_store::delete(super::super::accounts::protected_transfer::POLICY_SLOT).is_err();
    remove_transient_dir(state.transient_root().join("imports"), &mut failed);
    remove_transient_dir(state.transient_root().join("oauth_pending"), &mut failed);
    if failed {
        return Err(LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            "local records were reset, but some protected or transient data could not be removed",
        )
        .into());
    }
    Ok(())
}

#[tauri::command]
pub async fn export_usage(
    input: UsageQuery,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> Result<Option<String>, CommandError> {
    let telemetry = state.telemetry.clone();
    super::run_blocking(move || {
        let query = super::usage::normalize_usage_query(input);
        if [
            &query.model_query,
            &query.source_or_account_query,
            &query.error_category,
            &query.request_id_query,
            &query.request_id,
        ]
        .into_iter()
        .flatten()
        .any(|text| invalid_text(text))
        {
            return Err(LocalPoolError::invalid_state("Invalid usage export filter"));
        }
        let Some(path) = pick_json_export_path("usage", &app)? else {
            return Ok(None);
        };
        StagedWrite::prepare(
            &path,
            StagingMode::OwnerOnly,
            |file| {
                let mut output = BufWriter::new(file);
                telemetry.write_usage_export(&query, &mut output)?;
                output.flush().map_err(LocalPoolError::io)
            },
            LocalPoolError::io,
        )?
        .commit()
        .map_err(LocalPoolError::io)?;
        Ok(Some(path.to_string_lossy().into_owned()))
    })
    .await
    .map_err(Into::into)
}

fn remove_transient_dir(path: impl AsRef<Path>, failed: &mut bool) {
    let path = path.as_ref();
    if path.exists() {
        *failed |= fs::remove_dir_all(path).is_err();
    }
}

fn io_error(error: impl ToString) -> CommandError {
    LocalPoolError::new(ErrorCode::Io, error.to_string()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_folder_serializes_open_code_backup_directory_name() {
        let folder: RelayFolder = serde_json::from_str("\"opencode_backups\"").unwrap();
        assert!(matches!(folder, RelayFolder::OpenCodeBackups));
        let folder: RelayFolder = serde_json::from_str("\"claude_desktop_backups\"").unwrap();
        assert!(matches!(folder, RelayFolder::ClaudeDesktopBackups));
    }

    #[test]
    fn relay_folder_serializes_diagnostic_directories() {
        for (value, expected) in [
            ("logs", RelayFolder::Logs),
            ("error_logs", RelayFolder::ErrorLogs),
            ("crash_logs", RelayFolder::CrashLogs),
            ("operation_logs", RelayFolder::OperationLogs),
        ] {
            let parsed: RelayFolder =
                serde_json::from_str(&format!("\"{value}\"")).expect("diagnostic folder");
            assert!(matches!(
                (parsed, expected),
                (RelayFolder::Logs, RelayFolder::Logs)
                    | (RelayFolder::ErrorLogs, RelayFolder::ErrorLogs)
                    | (RelayFolder::CrashLogs, RelayFolder::CrashLogs)
                    | (RelayFolder::OperationLogs, RelayFolder::OperationLogs)
            ));
        }
    }
}
