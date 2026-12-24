use super::*;

pub(in crate::local_pool::accounts) fn ensure_accounts_exist(
    accounts: &[LocalAccountRecord],
    account_ids: &[String],
) -> LocalResult<()> {
    if let Some(account_id) = account_ids.iter().find(|account_id| {
        !accounts
            .iter()
            .any(|account| account.account.id == **account_id)
    }) {
        return Err(LocalPoolError::new(
            ErrorCode::NotFound,
            format!("account not found: {account_id}"),
        ));
    }
    Ok(())
}

/// A token refresh owns this process lock until its secret write finishes.
/// Acquire it before any delete side effects and keep it through rollback or
/// authority retirement, so an old refresh cannot recreate a deleted secret.
pub(super) async fn acquire_delete_credential_guards(
    state: &DesktopState,
    account_ids: &[&str],
) -> LocalResult<Vec<ProcessAccountGuard>> {
    let locks =
        ProcessAccountLocks::with_config(state.transient_root(), ProcessLockConfig::default())
            .map_err(|_| {
                LocalPoolError::invalid_state("account credential locks are unavailable")
            })?;
    let mut sorted_account_ids = account_ids.to_vec();
    sorted_account_ids.sort_unstable();
    let mut guards = Vec::with_capacity(sorted_account_ids.len());
    for account_id in sorted_account_ids {
        guards.push(locks.acquire(account_id).await.map_err(|error| {
            let code = if error == ProcessLockError::Timeout {
                ErrorCode::Conflict
            } else {
                ErrorCode::Io
            };
            LocalPoolError::new(
                code,
                "account credential lock is unavailable; retry deletion",
            )
        })?);
    }
    Ok(guards)
}

pub(in crate::local_pool::accounts) struct PreparedAccountDelete {
    pub(in crate::local_pool::accounts) provider_revoked: bool,
    pub(in crate::local_pool::accounts) old_credential: Option<StoredCodexCredentials>,
    pub(in crate::local_pool::accounts) old_rotation: Option<TokenRotationBackup>,
    pub(in crate::local_pool::accounts) previous_wake:
        zenith_relay_core::automations::WakeCoordinator,
    pub(in crate::local_pool::accounts) old_automations: AutomationRecords,
    pub(in crate::local_pool::accounts) restored_bindings: Vec<codex::ProfileBinding>,
    pub(in crate::local_pool::accounts) previous_proxy_pool: Option<ProxyPool>,
    #[cfg(windows)]
    pub(in crate::local_pool::accounts) sign_in_profile:
        Option<crate::local_pool::commands::oauth::window::private_profile::ArchivedSignInProfile>,
}

pub(super) async fn prepare_delete_local_account(
    account_id: &str,
    state: &DesktopState,
    credentials: &CredentialStore<NativeSecretBackend>,
    #[cfg(windows)] profiles: &std::sync::Mutex<
        std::collections::HashMap<
            String,
            crate::local_pool::commands::oauth::window::private_profile::ArchivedSignInProfile,
        >,
    >,
) -> LocalResult<PreparedAccountDelete> {
    prepare_account_removal(
        account_id,
        state,
        credentials,
        true,
        #[cfg(windows)]
        profiles,
    )
    .await
}

pub(super) async fn prepare_trash_local_account(
    account_id: &str,
    state: &DesktopState,
    credentials: &CredentialStore<NativeSecretBackend>,
    #[cfg(windows)] profiles: &std::sync::Mutex<
        std::collections::HashMap<
            String,
            crate::local_pool::commands::oauth::window::private_profile::ArchivedSignInProfile,
        >,
    >,
) -> LocalResult<PreparedAccountDelete> {
    prepare_account_removal(
        account_id,
        state,
        credentials,
        false,
        #[cfg(windows)]
        profiles,
    )
    .await
}

async fn prepare_account_removal(
    account_id: &str,
    state: &DesktopState,
    credentials: &CredentialStore<NativeSecretBackend>,
    delete_credentials: bool,
    #[cfg(windows)] profiles: &std::sync::Mutex<
        std::collections::HashMap<
            String,
            crate::local_pool::commands::oauth::window::private_profile::ArchivedSignInProfile,
        >,
    >,
) -> LocalResult<PreparedAccountDelete> {
    let old_accounts = state.store()?.accounts().to_vec();
    if !old_accounts
        .iter()
        .any(|account| account.account.id == account_id)
    {
        return Err(LocalPoolError::new(
            ErrorCode::NotFound,
            "account not found",
        ));
    }
    let old_credential = credentials
        .load(account_id)
        .map_err(credential_local_error)?;
    let old_rotation = delete_credentials
        .then(|| credentials.backup_token_rotation(account_id))
        .transpose()
        .map_err(credential_local_error)?;
    let old_automations = state.store()?.automations().clone();
    let previous_wake = state.wake_snapshot()?;
    let bindings = codex::account_bindings(&state.profile_backup_root())?
        .into_iter()
        .filter(|binding| binding.credential_id == account_id)
        .collect::<Vec<_>>();
    #[cfg(windows)]
    let sign_in_profile = if delete_credentials {
        crate::local_pool::commands::oauth::window::private_profile::ArchivedSignInProfile::archive(
            &state.data_root(),
            account_id,
        )
        .map_err(|_| {
            LocalPoolError::new(
                ErrorCode::Io,
                "Account sign-in storage is busy; close its sign-in page and retry",
            )
        })?
    } else {
        None
    };
    #[cfg(windows)]
    if let Some(profile) = sign_in_profile.as_ref() {
        zenith_relay_core::poison::mutex(profiles).insert(account_id.to_string(), profile.clone());
    }
    let mut prepared = PreparedAccountDelete {
        provider_revoked: false,
        old_credential,
        old_rotation: None,
        previous_wake,
        old_automations,
        restored_bindings: Vec::new(),
        previous_proxy_pool: None,
        #[cfg(windows)]
        sign_in_profile,
    };
    if !bindings.is_empty() && prepared.old_credential.is_none() {
        let error = LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            "account profile binding exists without stored credentials",
        );
        return rollback_failed_delete_step(state, credentials, &prepared, error).await;
    }
    if let Err(error) = state
        .store()
        .and_then(|mut store| store.invalidate_account_refresh(&[account_id]))
    {
        return rollback_failed_delete_step(state, credentials, &prepared, error).await;
    }
    state.remove_account_refresh(account_id);
    match restore_bound_account_profiles(state, &bindings, prepared.old_credential.as_ref()) {
        Ok(restored) => prepared.restored_bindings = restored,
        // A failed profile reattach may leave credentials and the saved route
        // out of sync. A recovery error must not reopen the old runtime.
        Err(error) if error.code == ErrorCode::RecoveryRequired => {
            #[cfg(windows)]
            if let Err(restore_error) =
                cleanup::restore_sign_in_profile(prepared.sign_in_profile.as_ref(), &error)
            {
                return Err(fail_closed(state, restore_error.to_string()).await);
            }
            return Err(fail_closed(state, error.to_string()).await);
        }
        Err(error) => {
            return rollback_failed_delete_step(state, credentials, &prepared, error).await;
        }
    }
    if let Err(error) = state.remove_pending_wakes_for_account(account_id) {
        return rollback_failed_delete_step(state, credentials, &prepared, error).await;
    }
    prepared.previous_proxy_pool = match release_account_proxy(account_id) {
        Ok(previous_pool) => previous_pool,
        Err(error) => {
            return rollback_failed_delete_step(state, credentials, &prepared, error).await;
        }
    };
    if let Some(rotation) = old_rotation {
        let revocation =
            revoke_siwc_before_delete(state, credentials, prepared.old_credential.as_ref()).await;
        match revocation {
            Ok(revoked) => prepared.provider_revoked = revoked,
            Err(error) => {
                return rollback_failed_delete_step(state, credentials, &prepared, error).await;
            }
        }
        prepared.old_rotation = Some(rotation);
        if let Err(error) = credentials
            .delete(account_id)
            .map_err(credential_local_error)
        {
            return rollback_failed_delete_step(state, credentials, &prepared, error).await;
        }
    }
    Ok(prepared)
}

async fn revoke_siwc_before_delete(
    state: &DesktopState,
    credentials: &CredentialStore<NativeSecretBackend>,
    secret: Option<&StoredCodexCredentials>,
) -> LocalResult<bool> {
    let Some(secret) = secret else {
        return Ok(false);
    };
    let Some(registration) = secret.siwc_registration() else {
        return Ok(false);
    };
    // A disabled issuer permits local disposal, not a network operation.
    // Do not report provider revocation for an offline removal.
    if !zenith_relay_core::providers::access::AuthSwitches::desktop_account(
        secret.oauth_client_kind(),
    ) {
        return Ok(false);
    }
    let Some(token) = credentials
        .siwc_revocation_token(secret)
        .map_err(credential_local_error)?
    else {
        return Ok(false);
    };
    let proxy =
        super::super::super::proxy::effective_proxy_config(state.store()?.gateway(), secret)?;
    let client = super::super::super::oauth::CodexOAuthClient::new_with_proxy(proxy.as_ref())
        .map_err(LocalPoolError::invalid_state)?;
    client.revoke_siwc(registration, &token).await.map_err(|_| LocalPoolError::new(ErrorCode::InvalidState, "SIWC revocation could not be confirmed; connection retained. Retry when OpenAI is reachable."))?;
    Ok(true)
}

pub(super) fn ensure_provider_rollback_possible(revoked: bool) -> LocalResult<()> {
    if revoked {
        return Err(LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            "SIWC was revoked but local deletion failed. Sign in again before restarting the gateway.",
        ));
    }
    Ok(())
}

/// Keep the dispatch fence held until an incomplete delete rollback has
/// retired the old runtime and stopped its listener. A failed credential or
/// profile restore must never turn into a newly dispatchable old account.
pub(super) async fn ensure_delete_rollback_or_fail_closed(
    state: &DesktopState,
    rollback: LocalResult<()>,
) -> LocalResult<()> {
    match rollback {
        Ok(()) => Ok(()),
        Err(error) => Err(fail_closed(state, error.to_string()).await),
    }
}

async fn rollback_failed_delete_step(
    state: &DesktopState,
    credentials: &CredentialStore<NativeSecretBackend>,
    prepared: &PreparedAccountDelete,
    error: LocalPoolError,
) -> LocalResult<PreparedAccountDelete> {
    ensure_delete_rollback_or_fail_closed(
        state,
        rollback_deleted_account_side_effects(state, credentials, prepared, &error),
    )
    .await?;
    Err(error)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn rollback_batch_delete(
    state: &DesktopState,
    credentials: &CredentialStore<NativeSecretBackend>,
    deleted: &[PreparedAccountDelete],
    previous_wake: zenith_relay_core::automations::WakeCoordinator,
    old_automations: AutomationRecords,
    previous_proxy_pool: &ProxyPool,
    cause: &LocalPoolError,
) -> LocalResult<()> {
    let mut restored = Ok(());
    for account in deleted.iter().rev() {
        let result = cleanup::restore_credential_local(
            credentials,
            account.old_credential.as_ref(),
            account.old_rotation.as_ref(),
            cause,
        )
        .and_then(|()| {
            cleanup::reattach_account_profiles(
                state,
                &account.restored_bindings,
                account.old_credential.as_ref(),
                cause,
            )
        });
        #[cfg(windows)]
        let result = {
            let profile = cleanup::restore_sign_in_profile(account.sign_in_profile.as_ref(), cause);
            result.and(profile)
        };
        restored = restored.and(result);
    }
    restored?;
    state.store()?.notify_refresh_changed();
    state
        .restore_wake(previous_wake, old_automations)
        .map_err(|error| cleanup::recovery_after_delete(cause, "wake state", error))?;
    previous_proxy_pool
        .save()
        .map_err(|error| cleanup::recovery_after_delete(cause, "proxy assignment", error))?;
    ensure_provider_rollback_possible(deleted.iter().any(|account| account.provider_revoked))
}

pub(super) fn release_account_proxy(account_id: &str) -> LocalResult<Option<ProxyPool>> {
    let previous_proxy_pool = ProxyPool::load()?;
    let mut updated_proxy_pool = previous_proxy_pool.clone();
    updated_proxy_pool.release(account_id);
    if updated_proxy_pool == previous_proxy_pool {
        return Ok(None);
    }
    updated_proxy_pool.save()?;
    Ok(Some(previous_proxy_pool))
}
