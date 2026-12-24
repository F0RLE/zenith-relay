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
                id: entry.trash_id.clone(),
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
    trash_ids: Vec<String>,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    let _mutation = state.setup_guard().await;
    state.store()?.restore_trashed_accounts(&trash_ids)?;
    Ok(())
}

#[tauri::command]
pub async fn purge_local_account_trash(
    trash_ids: Vec<String>,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    purge_account_trash(&state, &trash_ids).await?;
    Ok(())
}

struct TrashBackup {
    primary: Option<StoredCodexCredentials>,
    rotation: TokenRotationBackup,
    #[cfg(windows)]
    sign_in_profile:
        Option<crate::local_pool::commands::oauth::window::private_profile::ArchivedSignInProfile>,
}

impl TrashBackup {
    fn restore(
        &self,
        credentials: &CredentialStore<NativeSecretBackend>,
        restore_credentials: bool,
        cause: &LocalPoolError,
    ) -> LocalResult<()> {
        #[cfg(windows)]
        let profile = cleanup::restore_sign_in_profile(self.sign_in_profile.as_ref(), cause);
        #[cfg(not(windows))]
        let profile: LocalResult<()> = Ok(());
        let credentials = if restore_credentials {
            cleanup::restore_credential_local(
                credentials,
                self.primary.as_ref(),
                Some(&self.rotation),
                cause,
            )
        } else {
            Ok(())
        };
        profile.and(credentials)
    }
}

pub(super) async fn purge_account_trash(
    state: &DesktopState,
    trash_ids: &[String],
) -> LocalResult<()> {
    let _mutation = state.setup_guard().await;
    let account_ids = state
        .store()?
        .resolve_trashed_accounts(trash_ids)?
        .into_iter()
        .map(|entry| entry.record.account.id.clone())
        .collect::<Vec<_>>();
    let account_id_refs = account_ids.iter().map(String::as_str).collect::<Vec<_>>();
    let _credential_guards = acquire_delete_credential_guards(state, &account_id_refs).await?;
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let mut backups = Vec::with_capacity(account_ids.len());
    for account_id in &account_ids {
        let backup = (|| -> LocalResult<TrashBackup> {
            let primary = credentials
                .load(account_id)
                .map_err(credential_local_error)?;
            let rotation = credentials
                .backup_token_rotation(account_id)
                .map_err(credential_local_error)?;
            #[cfg(windows)]
            let sign_in_profile =
                crate::local_pool::commands::oauth::window::private_profile::ArchivedSignInProfile::archive(
                    &state.data_root(),
                    account_id,
                )
                .map_err(|_| LocalPoolError::new(ErrorCode::Io, "Account sign-in storage cannot be retired"))?;
            Ok(TrashBackup {
                primary,
                rotation,
                #[cfg(windows)]
                sign_in_profile,
            })
        })();
        match backup {
            Ok(backup) => backups.push(backup),
            Err(error) => {
                // No credentials were deleted yet; return every staged profile.
                let rollback = backups
                    .iter()
                    .rev()
                    .map(|backup| backup.restore(&credentials, false, &error))
                    .fold(Ok(()), std::result::Result::and);
                ensure_delete_rollback_or_fail_closed(state, rollback).await?;
                return Err(error);
            }
        }
    }
    let mut attempted = 0;
    let delete_result = (|| -> LocalResult<()> {
        for account_id in &account_ids {
            attempted += 1;
            credentials
                .delete(account_id)
                .map_err(credential_local_error)?;
        }
        state.store()?.purge_trashed_accounts(trash_ids)
    })();
    if let Err(error) = delete_result {
        let rollback = backups
            .iter()
            .enumerate()
            .rev()
            .map(|(index, backup)| backup.restore(&credentials, index < attempted, &error))
            .fold(Ok(()), std::result::Result::and);
        ensure_delete_rollback_or_fail_closed(state, rollback).await?;
        return Err(error);
    }
    for account_id in &account_ids {
        state.token_authority().remove(account_id);
    }
    #[cfg(windows)]
    {
        let mut cleanup_error = None;
        for backup in backups {
            let Some(profile) = backup.sign_in_profile else {
                continue;
            };
            if profile.commit().await.is_err() && cleanup_error.is_none() {
                cleanup_error = Some(LocalPoolError::new(
                    ErrorCode::RecoveryRequired,
                    "Account was removed but its sign-in storage cleanup is incomplete",
                ));
            }
        }
        if let Some(error) = cleanup_error {
            return Err(error);
        }
    }
    Ok(())
}
