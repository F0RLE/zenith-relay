use super::{
    current_time_ms, fence_runtime_candidates, pick_export_path, restart_or_rollback, run_blocking,
};
use crate::files::{atomic_write, atomic_write_bytes, read_regular_file_bounded};
use crate::local_pool::{
    accounts::{
        NativeSecretBackend,
        credentials::CredentialStore,
        protected_transfer,
        proxy::MAX_PROXY_POOL_ENTRIES,
        proxy::{ProxyPool, ProxyPoolSummary, reputation, speed, speed::ProxySpeedTestResult},
    },
    error::{CommandError, ErrorCode, LocalPoolError},
    state::DesktopState,
};
use std::collections::HashSet;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use zeroize::Zeroizing;

mod apply;
mod types;

use crate::local_pool::accounts::proxy::observations::load_reconciled_pool;
pub(crate) use apply::set_account_proxy_inner;
use apply::{apply_choices, normalize_ids};
use types::{
    AssignFreeProxiesInput, AssignStoredProxyInput, DeleteStoredProxiesInput, ImportProxyPoolInput,
    ProxyChoice, ProxyPoolImportResult, SetStoredProxyAccountsInput, StoredProxyAssignmentResult,
};

#[tauri::command]
pub async fn rename_local_stored_proxy(
    proxy_id: String,
    label: String,
    state: State<'_, DesktopState>,
) -> std::result::Result<ProxyPoolSummary, CommandError> {
    let _mutation = state.setup_guard().await;
    let mut pool = ProxyPool::load()?;
    pool.rename(proxy_id.trim(), &label)?;
    pool.save()?;
    Ok(pool.summary())
}

#[tauri::command]
pub async fn get_local_proxy_pool(
    state: State<'_, DesktopState>,
) -> std::result::Result<ProxyPoolSummary, CommandError> {
    let _mutation = state.setup_guard().await;
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    Ok(load_reconciled_pool(&state, &credentials)?.summary())
}

#[tauri::command]
pub async fn import_local_proxy_pool(
    input: ImportProxyPoolInput,
    state: State<'_, DesktopState>,
) -> std::result::Result<ProxyPoolImportResult, CommandError> {
    import_urls(&state, &Zeroizing::new(input.proxy_urls)).await
}

#[tauri::command]
pub async fn import_local_protected_proxy_pool(
    file_password: String,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> std::result::Result<Option<ProxyPoolImportResult>, CommandError> {
    let password = protected_transfer::export_password(file_password)?;
    let urls = run_blocking(move || {
        let Some(file) = app
            .dialog()
            .file()
            .add_filter("age", &["age"])
            .blocking_pick_file()
        else {
            return Ok(None);
        };
        let path = file
            .into_path()
            .map_err(|_| LocalPoolError::invalid_state("invalid proxy file"))?;
        let bytes = read_regular_file_bounded(&path, protected_transfer::MAX_FILE_BYTES as u64)
            .map_err(|_| LocalPoolError::io("could not read protected proxy export"))?;
        let plain = protected_transfer::decrypt(&bytes, password)?;
        let text = std::str::from_utf8(&plain)
            .map_err(|_| LocalPoolError::invalid_state("invalid protected proxy export"))?;
        let urls = text
            .lines()
            .take(MAX_PROXY_POOL_ENTRIES + 1)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        Ok(Some(Zeroizing::new(urls)))
    })
    .await?;
    let Some(urls) = urls else { return Ok(None) };
    import_urls(&state, &urls).await.map(Some)
}

async fn import_urls(
    state: &DesktopState,
    urls: &[String],
) -> std::result::Result<ProxyPoolImportResult, CommandError> {
    let _mutation = state.setup_guard().await;
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let mut pool = load_reconciled_pool(state, &credentials)?;
    let previous_ids: HashSet<_> = pool
        .summary()
        .entries
        .into_iter()
        .map(|proxy_summary| proxy_summary.id)
        .collect();
    let (added, duplicates) = pool.import(urls, current_time_ms())?;
    pool.save()?;
    state.store()?.notify_refresh_changed();
    state.oauth_events.emit_proxy_pool_changed();
    let summary = pool.summary();
    Ok(ProxyPoolImportResult {
        added,
        duplicates,
        added_proxy_ids: summary
            .entries
            .iter()
            .filter(|proxy_summary| !previous_ids.contains(&proxy_summary.id))
            .map(|proxy_summary| proxy_summary.id.clone())
            .collect(),
        pool: summary,
    })
}

#[tauri::command]
pub async fn export_local_proxy_pool(
    proxy_ids: Vec<String>,
    file_password: Option<String>,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> std::result::Result<bool, CommandError> {
    let password = file_password
        .map(protected_transfer::export_password)
        .transpose()?;
    if password.is_none() {
        protected_transfer::require_plaintext_permission()?;
    }
    let content = {
        let _mutation = state.setup_guard().await;
        Zeroizing::new(ProxyPool::load()?.export_text(&proxy_ids)?)
    };
    run_blocking(move || {
        let filename = format!(
            "zenith-relay-proxies-{}.txt",
            chrono::Utc::now().format("%Y%m%d-%H%M%S")
        );
        let (filename, label, extension) = if password.is_some() {
            (format!("{filename}.age"), "age", "age")
        } else {
            (filename, "TXT", "txt")
        };
        let Some(path) = pick_export_path(&app, filename, label, extension)? else {
            return Ok(false);
        };
        if let Some(password) = password {
            let bytes = protected_transfer::encrypt(content.as_bytes(), password)?;
            atomic_write_bytes(&path, &bytes)
        } else {
            protected_transfer::require_plaintext_permission()?;
            atomic_write(&path, &content)
        }
        .map_err(|_| LocalPoolError::new(ErrorCode::Io, "could not save proxy export"))?;
        Ok(true)
    })
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub async fn export_local_proxy_pool_text(
    proxy_ids: Vec<String>,
    state: State<'_, DesktopState>,
) -> std::result::Result<String, CommandError> {
    let _mutation = state.setup_guard().await;
    protected_transfer::require_plaintext_permission()?;
    Ok(ProxyPool::load()?.export_text(&proxy_ids)?)
}

#[tauri::command]
pub async fn check_local_stored_proxy(
    proxy_id: String,
    state: State<'_, DesktopState>,
) -> std::result::Result<crate::local_pool::accounts::proxy::check::ProxyCheckResult, CommandError>
{
    crate::local_pool::refresh::proxies::request(&state, proxy_id.trim())
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn delete_local_stored_proxy(
    proxy_id: String,
    state: State<'_, DesktopState>,
) -> std::result::Result<ProxyPoolSummary, CommandError> {
    let _mutation = state.setup_guard().await;
    let proxy_ids = normalize_ids(vec![proxy_id], false)?;
    apply::delete_proxies(&state, &proxy_ids)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn test_local_stored_proxy_speed(
    proxy_id: String,
    run_id: String,
    limit_mb: u16,
    on_progress: tauri::ipc::Channel<ProxySpeedTestResult>,
    state: State<'_, DesktopState>,
) -> std::result::Result<Option<ProxySpeedTestResult>, CommandError> {
    let result = speed::queued(&proxy_id, run_id, async {
        // Resolve after FIFO admission. Never start a queued job on a deleted route.
        let (proxy, url) = {
            let _mutation = state.setup_guard().await;
            let pool = ProxyPool::load()?;
            (pool.config(&proxy_id)?, pool.stored_url(&proxy_id)?)
        };
        let result = speed::test(proxy_id.clone(), &proxy, limit_mb, |sample| {
            on_progress.send(sample.clone()).is_ok()
        })
        .await;
        Ok((result, url))
    })
    .await?;
    let Some((mut sample, url)) = result else {
        return Ok(None);
    };
    if sample.error_code.is_none() {
        let _mutation = state.setup_guard().await;
        let pool = ProxyPool::load()?;
        if pool.stored_url(&proxy_id)? != url {
            return Ok(None);
        }
        let ids = pool.refresh_scopes().map(|entry| entry.id).collect();
        sample.history_unavailable =
            speed::history::update(&state.cache_root(), &ids, Some(&sample)).is_err();
    }
    Ok(Some(sample))
}

#[tauri::command]
pub fn cancel_local_proxy_speed(proxy_id: String, run_id: String) -> bool {
    speed::cancel(&proxy_id, &run_id)
}

#[tauri::command]
pub async fn get_local_proxy_speed_history(
    state: State<'_, DesktopState>,
) -> std::result::Result<Vec<ProxySpeedTestResult>, CommandError> {
    let _mutation = state.setup_guard().await;
    let pool = ProxyPool::load()?;
    let ids = pool.refresh_scopes().map(|entry| entry.id).collect();
    speed::history::read(&state.cache_root(), &ids).map_err(Into::into)
}

#[tauri::command]
pub async fn check_local_proxy_reputation(
    input: reputation::Lookup,
    state: State<'_, DesktopState>,
) -> std::result::Result<reputation::Report, CommandError> {
    let proxy = {
        let _mutation = state.setup_guard().await;
        input.validate(&ProxyPool::load()?, current_time_ms())?
    };
    Ok(input.check(&proxy, &state.cache_root()).await)
}

#[tauri::command]
pub async fn delete_local_stored_proxies(
    input: DeleteStoredProxiesInput,
    state: State<'_, DesktopState>,
) -> std::result::Result<ProxyPoolSummary, CommandError> {
    let _mutation = state.setup_guard().await;
    let proxy_ids = normalize_ids(input.proxy_ids, false)?;
    apply::delete_proxies(&state, &proxy_ids)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn assign_local_stored_proxy(
    input: AssignStoredProxyInput,
    state: State<'_, DesktopState>,
) -> std::result::Result<StoredProxyAssignmentResult, CommandError> {
    let _mutation = state.setup_guard().await;
    apply_choices(
        &state,
        vec![(input.account_id, ProxyChoice::Stored(input.proxy_id))],
    )
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub async fn set_local_stored_proxy_accounts(
    input: SetStoredProxyAccountsInput,
    state: State<'_, DesktopState>,
) -> std::result::Result<StoredProxyAssignmentResult, CommandError> {
    let _mutation = state.setup_guard().await;
    let proxy_id = input.proxy_id.trim().to_string();
    let account_ids = normalize_ids(input.account_ids, true)?;
    apply::set_proxy_accounts(&state, &proxy_id, account_ids)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn assign_free_local_account_proxies(
    input: AssignFreeProxiesInput,
    state: State<'_, DesktopState>,
) -> std::result::Result<StoredProxyAssignmentResult, CommandError> {
    let _mutation = state.setup_guard().await;
    let account_ids = normalize_ids(input.account_ids, false)?;
    apply_choices(
        &state,
        account_ids
            .into_iter()
            .map(|account_id| (account_id, ProxyChoice::Automatic))
            .collect(),
    )
    .await
    .map_err(Into::into)
}
