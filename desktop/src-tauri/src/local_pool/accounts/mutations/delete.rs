use super::super::authority::{
    ProcessAccountGuard, ProcessAccountLocks, ProcessLockConfig, ProcessLockError,
};
use crate::local_pool::accounts::NativeSecretBackend;
use crate::local_pool::accounts::credentials::{
    CredentialStore, StoredCodexCredentials, credential_local_error,
};
use crate::local_pool::accounts::exports::normalize_account_ids;
use crate::local_pool::accounts::proxy::ProxyPool;
use crate::local_pool::error::{CommandError, ErrorCode, LocalPoolError, Result as LocalResult};
use crate::local_pool::models::{AutomationRecords, LocalAccountRecord};
use crate::local_pool::profiles::codex;
use crate::local_pool::runtime::{
    fail_closed, fence_runtime_candidates, refresh_active_codex_catalog_in_background,
};
use crate::local_pool::state::DesktopState;
use tauri::{AppHandle, State};
use zenith_relay_core::GatewayRuntime;
use zenith_relay_core::automations::prune_automation_accounts;
use zenith_relay_core::providers::chatgpt::connector::credentials::TokenRotationBackup;

type CommandResult<T> = std::result::Result<T, CommandError>;

mod cleanup;
mod prepare;
pub(crate) mod trash;
#[cfg(test)]
pub(in crate::local_pool::accounts) use prepare::PreparedAccountDelete;
pub(in crate::local_pool::accounts) use prepare::ensure_accounts_exist;
use prepare::{
    acquire_delete_credential_guards, ensure_delete_rollback_or_fail_closed,
    prepare_delete_local_account, rollback_batch_delete,
};

pub(in crate::local_pool::accounts) use cleanup::{
    restore_bound_account_profiles, rollback_deleted_account_side_effects,
};

#[tauri::command]
pub async fn delete_local_account(
    account_id: String,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    delete_accounts(vec![account_id], app, &state).await
}

#[tauri::command]
pub async fn delete_local_accounts(
    account_ids: Vec<String>,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> CommandResult<()> {
    delete_accounts(account_ids, app, &state).await
}

async fn delete_accounts(
    account_ids: Vec<String>,
    app: AppHandle,
    state: &DesktopState,
) -> CommandResult<()> {
    delete_records(state, account_ids).await?;
    refresh_active_codex_catalog_in_background(app);
    Ok(())
}

pub(in crate::local_pool::accounts) async fn delete_records(
    state: &DesktopState,
    account_ids: Vec<String>,
) -> CommandResult<()> {
    let account_ids = normalize_account_ids(account_ids)?;
    let _mutation = state.setup_guard().await;
    remove_local_account_batch(state, &account_ids, RemovalMode::Delete).await?;
    Ok(())
}

enum RemovalMode {
    Delete,
    Trash,
}

// The caller holds the setup guard through commit and retirement.
async fn remove_local_account_batch(
    state: &DesktopState,
    account_ids: &[String],
    mode: RemovalMode,
) -> LocalResult<()> {
    ensure_accounts_exist(state.store()?.accounts(), account_ids)?;
    let runtime = state.gateway.runtime().await;
    let _dispatch_fences = fence_runtime_candidates(runtime.as_deref(), account_ids, &[]);
    let account_id_refs = account_ids.iter().map(String::as_str).collect::<Vec<_>>();
    let _credential_guards = acquire_delete_credential_guards(state, &account_id_refs).await?;
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let initial_wake = state.wake_snapshot()?;
    let initial_automations = state.store()?.automations().clone();
    let initial_proxy_pool = ProxyPool::load()?;
    let mut automations = initial_automations.clone();
    let now_ms = crate::local_pool::runtime::current_time_ms();
    prune_automation_accounts(
        &mut automations.tasks,
        &account_id_refs.into_iter().collect(),
        |_| now_ms,
    );
    zenith_relay_core::accounts::removal::remove_accounts(
        &DesktopRemoval {
            state,
            credentials: &credentials,
            account_ids,
            fenced_runtime: runtime.as_deref(),
            initial_wake,
            initial_automations,
            initial_proxy_pool,
            mode,
            automations,
            #[cfg(windows)]
            sign_in_profiles: std::sync::Mutex::new(std::collections::HashMap::new()),
        },
        account_ids,
    )
    .await
}

struct DesktopRemoval<'a> {
    state: &'a DesktopState,
    credentials: &'a CredentialStore<NativeSecretBackend>,
    account_ids: &'a [String],
    fenced_runtime: Option<&'a GatewayRuntime>,
    initial_wake: zenith_relay_core::automations::WakeCoordinator,
    initial_automations: AutomationRecords,
    initial_proxy_pool: ProxyPool,
    mode: RemovalMode,
    automations: AutomationRecords,
    #[cfg(windows)]
    sign_in_profiles: std::sync::Mutex<
        std::collections::HashMap<
            String,
            crate::local_pool::commands::oauth::window::private_profile::ArchivedSignInProfile,
        >,
    >,
}

impl zenith_relay_core::accounts::removal::RemovalHost for DesktopRemoval<'_> {
    type Prepared = prepare::PreparedAccountDelete;
    type Error = LocalPoolError;

    async fn prepare(&self, id: &str) -> LocalResult<Self::Prepared> {
        match self.mode {
            RemovalMode::Delete => {
                prepare_delete_local_account(
                    id,
                    self.state,
                    self.credentials,
                    #[cfg(windows)]
                    &self.sign_in_profiles,
                )
                .await
            }
            RemovalMode::Trash => {
                prepare::prepare_trash_local_account(
                    id,
                    self.state,
                    self.credentials,
                    #[cfg(windows)]
                    &self.sign_in_profiles,
                )
                .await
            }
        }
    }
    fn commit(&self) -> LocalResult<()> {
        let mut store = self.state.store()?;
        match self.mode {
            RemovalMode::Delete => {
                store.delete_accounts_state(self.account_ids, Some(self.automations.clone()))
            }
            RemovalMode::Trash => store.trash_accounts(
                self.account_ids,
                self.automations.clone(),
                crate::local_pool::runtime::current_time_ms(),
            ),
        }
    }
    async fn rollback(
        &self,
        prepared: &[Self::Prepared],
        cause: &LocalPoolError,
    ) -> LocalResult<()> {
        ensure_delete_rollback_or_fail_closed(
            self.state,
            rollback_batch_delete(
                self.state,
                self.credentials,
                prepared,
                self.initial_wake.clone(),
                self.initial_automations.clone(),
                &self.initial_proxy_pool,
                cause,
            ),
        )
        .await
    }
    async fn retire(&self) {
        let trashed = matches!(self.mode, RemovalMode::Trash);
        let latest;
        let runtime = if trashed {
            self.fenced_runtime
        } else {
            latest = self.state.gateway.runtime().await;
            latest.as_deref()
        };
        for id in self.account_ids {
            if let Some(runtime) = runtime {
                runtime.remove_candidate(id);
            }
            self.state.token_authority().remove(id);
            if trashed {
                self.state.remove_account_refresh(id);
            }
            let _ = self.state.remove_quota_account_lock(id);
            #[cfg(windows)]
            let sign_in_profile = if matches!(self.mode, RemovalMode::Delete) {
                zenith_relay_core::poison::mutex(&self.sign_in_profiles).remove(id)
            } else {
                None
            };
            #[cfg(windows)]
            if let Some(profile) = sign_in_profile
                && profile.commit().await.is_err()
            {
                crate::diagnostics::record_error(
                    "account-sign-in-storage",
                    Some("cleanup_incomplete"),
                    "account sign-in storage cleanup is incomplete",
                    &[],
                );
            }
        }
    }
}

#[cfg(test)]
mod tests;
