use super::*;
use zenith_relay_core::protocol::TrashedAccountSummary;

#[tauri::command]
pub async fn list_local_account_trash(
    state: State<'_, DesktopState>,
) -> CommandResult<Vec<TrashedAccountSummary>> {
    let state = state.inner().clone();
    crate::local_pool::commands::run_blocking(move || {
        Ok(state
            .store()?
            .account_trash()
            .iter()
            .map(|entry| TrashedAccountSummary {
                id: entry.record.account.id.clone(),
                label: entry.record.account.label.clone(),
                trashed_at_ms: entry.trashed_at_ms,
            })
            .collect())
    })
    .await
    .map_err(Into::into)
}

#[tauri::command]
pub async fn trash_local_accounts(
    account_ids: Vec<String>,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let account_ids = normalize_account_ids(account_ids)?;
    let mutation = state.setup_guard().await;
    remove_local_account_batch(&state, &account_ids, RemovalMode::Trash).await?;
    drop(mutation);
    refresh_active_codex_catalog_in_background(app);
    Ok(())
}

#[tauri::command]
pub async fn restore_local_account_trash(
    account_ids: Vec<String>,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let account_ids = normalize_account_ids(account_ids)?;
    let _mutation = state.setup_guard().await;
    state.store()?.restore_trashed_accounts(&account_ids)?;
    Ok(())
}

#[tauri::command]
pub async fn purge_local_account_trash(
    account_ids: Vec<String>,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let account_ids = normalize_account_ids(account_ids)?;
    let _mutation = state.setup_guard().await;
    {
        let store = state.store()?;
        for account_id in &account_ids {
            if !store
                .account_trash()
                .iter()
                .any(|entry| entry.record.account.id == *account_id)
            {
                return Err(
                    LocalPoolError::new(ErrorCode::NotFound, "trashed account not found").into(),
                );
            }
        }
    }
    let account_id_refs = account_ids.iter().map(String::as_str).collect::<Vec<_>>();
    let _credential_guards = acquire_delete_credential_guards(&state, &account_id_refs).await?;
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let previous_credentials = account_ids
        .iter()
        .map(|account_id| credentials.load(account_id).map_err(credential_local_error))
        .collect::<LocalResult<Vec<_>>>()?;
    let delete_result = (|| -> LocalResult<()> {
        for account_id in &account_ids {
            credentials
                .delete(account_id)
                .map_err(credential_local_error)?;
        }
        state.store()?.purge_trashed_accounts(&account_ids)
    })();
    if let Err(error) = delete_result {
        let rollback = previous_credentials.iter().try_for_each(|previous| {
            cleanup::restore_credential_local(&credentials, previous.as_ref(), &error)
        });
        ensure_delete_rollback_or_fail_closed(&state, rollback).await?;
        return Err(error.into());
    }
    for account_id in &account_ids {
        state.token_authority().remove(account_id);
    }
    Ok(())
}
