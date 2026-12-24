use super::import_orchestrator::{ImportItemError, ImportItemStatus};
#[cfg(test)]
use super::refresh_observations::model_refresh_error_kind;
use super::refresh_observations::{
    AccountRefreshScope, RefreshReadKind, SubscriptionObservation, apply_models_read,
    apply_quota_read, record_read_error,
};
use crate::local_pool::accounts::NativeSecretBackend;
use crate::local_pool::accounts::authority::{
    ProcessAccountLocks, ProcessLockConfig, ProcessLockError, account_refresh_adapter,
    credential_persistence,
};
use crate::local_pool::accounts::credentials::{
    CredentialStore, StoredCodexCredentials, bearer_authorization, credential_local_error,
};
use crate::local_pool::accounts::proxy::{effective_proxy_config, refresh_client};
use crate::local_pool::error::{CommandError, ErrorCode, LocalPoolError, Result as LocalResult};
use crate::local_pool::models::{LocalAccountRecord, ProviderSourceRecord};
use crate::local_pool::profiles::codex;
use crate::local_pool::refresh::{self, RefreshRead};
use crate::local_pool::runtime::{
    current_time_ms, sync_account_state_if_running, sync_refreshed_account_or_rollback,
};
use crate::local_pool::state::DesktopState;
use futures_util::{StreamExt, stream};
use reqwest::header::HeaderValue;
use reqwest::redirect::Policy;
use serde::Serialize;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, State};
use zenith_relay_core::ProxyConfig;
use zenith_relay_core::accounts::{
    AccountAuthState, AccountAuthorizationSnapshot, ReauthReason, TokenSet,
};
use zenith_relay_core::error_codes;
#[cfg(test)]
use zenith_relay_core::providers::chatgpt::CodexSubscriptionMetadata;
use zenith_relay_core::providers::chatgpt::{
    AccountModelsClient, AgentIdentityCredential, CodexQuotaClient, CodexSubscriptionClient,
    CodexSubscriptionRead, ModelDiscoveryFailure, ModelDiscoveryFailureCode, QuotaRefreshOutcome,
};
use zenith_relay_core::providers::connectors::AccountAction;
use zenith_relay_core::quota::{QuotaRefreshFailure, Subscription};
use zenith_relay_core::scheduler::refresh::{RefreshKind, http::ManagementHttpScope};

type CommandResult<T> = std::result::Result<T, CommandError>;

mod access;
mod credentials;
mod profile;
mod quota;
mod reads;
mod types;
pub(in crate::local_pool::accounts) use quota::verify_reset_account_quota;

use access::AccountUse;
pub(in crate::local_pool) use access::NativeProfile;
pub(in crate::local_pool::accounts) use credentials::reconcile_registered_account_record;
pub(crate) use credentials::sync_account_profile_bindings;
pub(crate) use profile::sync_managed_account_profile;
#[cfg(test)]
pub(in crate::local_pool) use quota::inventory_quota_source;
pub(crate) use quota::prepare_account_credentials;
use quota::refresh_manual_account_quota;
#[cfg(test)]
pub(in crate::local_pool::accounts) use reads::{
    apply_subscription_metadata, model_discovery_was_unauthorized, quota_refresh_was_unauthorized,
};
pub(in crate::local_pool::accounts) use reads::{
    ensure_local_agent_identity_task, mark_access_only_reauthentication,
    recover_account_authorization,
};
pub(in crate::local_pool) use reads::{
    prepare_account_request_authorization, read_account_models_once, read_account_quota_once,
};
pub(crate) use reads::{refresh_account_models_once, refresh_account_quota_once};
pub(in crate::local_pool) use types::PreparedAccountAuthorization;
pub(crate) use types::PreparedAccountCredentials;
pub use types::{
    AccountQuotaOutcome, AccountQuotaRefreshItemResult, AccountQuotaRefreshResponse,
    AccountQuotaRefreshStatus, ConfirmAccountImportResponse, ImportItemResult,
};
pub(in crate::local_pool::accounts) use types::{
    QUOTA_COMMAND_TIMEOUT_OVERHEAD, QUOTA_REFRESH_BATCH_SIZE, TOKEN_REFRESH_SKEW_MS,
};

#[cfg(test)]
pub(in crate::local_pool::accounts) use credentials::is_credential_refresh_error_code;
pub(in crate::local_pool::accounts) use credentials::persist_authorization_failure;
pub(in crate::local_pool::accounts) use types::MANAGED_PROFILE_OBSERVATION_LOCK;

struct AccountProjectionErrors {
    persist: &'static str,
    missing: &'static str,
    policy: &'static str,
}

/// Registers newer tokens, then reads the current authorization, which may
/// already belong to a later login or refresh.
pub(in crate::local_pool) async fn register_and_read_authorization(
    state: &DesktopState,
    account_id: &str,
    tokens: TokenSet,
    auth_state: AccountAuthState,
    register_error: &str,
    missing_authorization: &str,
) -> LocalResult<AccountAuthorizationSnapshot> {
    let authority = state.token_authority();
    if let Err(error) = authority
        .register_if_newer(account_id, tokens, auth_state)
        .await
    {
        return Err(crate::local_pool::runtime::fail_closed(
            state,
            format!("{register_error}: {error}"),
        )
        .await);
    }
    let Some(authorization) = authority.authorization_snapshot(account_id).await else {
        return Err(crate::local_pool::runtime::fail_closed(
            state,
            missing_authorization.to_string(),
        )
        .await);
    };
    Ok(authorization)
}

async fn project_registered_account(
    state: &DesktopState,
    account_id: &str,
    tokens: &TokenSet,
    authorization: &AccountAuthorizationSnapshot,
    errors: AccountProjectionErrors,
) -> LocalResult<()> {
    let authority_state_changed = authorization.tokens.version() > tokens.version()
        || authorization.auth_state != AccountAuthState::Active;
    if authority_state_changed
        && reconcile_registered_account_record(state, account_id, tokens, authorization).is_err()
    {
        return Err(
            crate::local_pool::runtime::fail_closed(state, errors.persist.to_string()).await,
        );
    }
    let account = match state.store().and_then(|store| {
        store
            .account(account_id)
            .cloned()
            .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "account not found"))
    }) {
        Ok(account) => account,
        Err(_) => {
            return Err(
                crate::local_pool::runtime::fail_closed(state, errors.missing.to_string()).await,
            );
        }
    };
    if !sync_account_state_if_running(state, &account.account.id).await {
        return Err(
            crate::local_pool::runtime::fail_closed(state, errors.policy.to_string()).await,
        );
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountCardRefreshResponse {
    #[serde(flatten)]
    observation: AccountQuotaRefreshResponse,
    models_updated: bool,
}

#[tauri::command]
pub async fn refresh_local_account_quota(
    account_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<AccountCardRefreshResponse> {
    let fence = {
        let store = state.store()?;
        if !store.gateway().account_route_is_selected(&account_id) {
            return Err(LocalPoolError::new(ErrorCode::Conflict, "account route changed").into());
        }
        store.account_refresh_scope(&account_id)?.1
    };
    // Discovery prepares the selected grant through the existing Auth job.
    // The quota job may use a different, linked grant; neither replaces the other.
    let (observation, models) = tokio::join!(
        Box::pin(refresh_manual_account_quota(&state, &account_id)),
        Box::pin(refresh::request(&state, &account_id, RefreshKind::Models)),
    );
    let store = state.store()?;
    store.ensure_account_refresh_current(&fence)?;
    if !store.gateway().account_route_is_selected(&account_id) {
        return Err(LocalPoolError::new(ErrorCode::Conflict, "account route changed").into());
    }
    Ok(AccountCardRefreshResponse {
        observation: observation?,
        models_updated: matches!(models?, RefreshRead::Models { succeeded: true }),
    })
}

#[tauri::command]
pub async fn refresh_local_account_quotas(
    pool_account_ids: Option<Vec<String>>,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> CommandResult<Vec<AccountQuotaRefreshItemResult>> {
    let (account_ids, results) =
        quota::refresh_quota_batch(&state, pool_account_ids.as_deref()).await?;
    let missing = missing_model_targets(&state, account_ids)?;
    crate::local_pool::background::refresh_account_models_in_background(app, missing);
    Ok(results)
}

fn missing_model_targets(state: &DesktopState, mut ids: Vec<String>) -> LocalResult<Vec<String>> {
    let store = state.store()?;
    ids.retain(|id| {
        store.account(id).is_some_and(|account| {
            account.can_monitor_quota()
                && account.discovered_models.is_none()
                && account.account.quota.error.is_none()
                && store.gateway().account_route_is_selected(id)
        })
    });
    Ok(ids)
}

fn load_stored_account<'a>(
    state: &'a DesktopState,
    account_id: &str,
) -> LocalResult<(
    std::sync::MutexGuard<'a, crate::local_pool::store::LocalPoolStore>,
    LocalAccountRecord,
)> {
    let store = state.store()?;
    let account = store
        .account(account_id)
        .cloned()
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "account not found"))?;
    Ok((store, account))
}

#[cfg(test)]
mod tests;
