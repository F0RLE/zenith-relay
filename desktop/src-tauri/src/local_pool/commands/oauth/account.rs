use crate::local_pool::{
    accounts::{credentials::StoredCodexCredentials, records},
    error::{ErrorCode, LocalPoolError, Result as LocalResult},
    models::LocalAccountRecord,
};

use super::checkpoint::OAuthCompletionCheckpoint;

use zenith_relay_core::{
    accounts::apply_model_discovery_failure,
    providers::chatgpt::{ModelDiscoveryFailure, OAuthClientKind},
    quota::SubscriptionStatus,
};

#[derive(Clone, Copy)]
pub(super) struct InitialModelIssue {
    code: &'static str,
    retryable: bool,
}

pub(super) fn find_existing_account<'a>(
    accounts: &'a [LocalAccountRecord],
    checkpoint: &OAuthCompletionCheckpoint,
    mut load: impl FnMut(&str) -> LocalResult<Option<StoredCodexCredentials>>,
) -> LocalResult<Option<&'a LocalAccountRecord>> {
    let mut existing = None;
    for account in accounts.iter().filter(|account| {
        account.account.source_id == records::CODEX_SOURCE_ID
            && account
                .oauth_client_kind
                .is_none_or(|kind| kind == checkpoint.client_kind)
    }) {
        let credentials = load(&account.account.id)?;
        if checkpoint.matches_saved_account(account, credentials.as_ref())
            && existing.replace(account).is_some()
        {
            return Err(LocalPoolError::new(
                ErrorCode::RecoveryRequired,
                "Multiple local connections match this sign-in. Sign in again from the original account card.",
            ));
        }
    }
    Ok(existing)
}

pub(super) fn preserve_existing_settings(
    account_to_update: &mut LocalAccountRecord,
    existing_account: &LocalAccountRecord,
    client_kind: OAuthClientKind,
) {
    account_to_update.account.id = existing_account.account.id.clone();
    account_to_update.account.label = existing_account.account.label.clone();
    account_to_update.account.tags = existing_account.account.tags.clone();
    account_to_update.account.enabled = existing_account.account.enabled;
    account_to_update.account.in_pool = existing_account.account.in_pool;
    account_to_update.image_pool_enabled =
        existing_account.image_pool_enabled && existing_account.account.in_pool;
    account_to_update.account.draining = existing_account.account.draining;
    account_to_update.account.created_at_ms = existing_account.account.created_at_ms;
    account_to_update.account.last_used_at_ms = existing_account.account.last_used_at_ms;
    if existing_account.account.quota.updated_at_ms > account_to_update.account.quota.updated_at_ms
    {
        account_to_update.account.quota = existing_account.account.quota.clone();
    }
    account_to_update.purchase_cost_micro_usd = existing_account.purchase_cost_micro_usd;
    account_to_update.recovery = existing_account.recovery.clone();
    let fresh_models = std::mem::take(&mut account_to_update.models);
    // An empty SIWC result is authoritative for the newly selected grant.
    // Native clients retain their last-good-catalog behavior.
    let fresh_discovered_models = account_to_update
        .discovered_models
        .take()
        .filter(|models| client_kind == OAuthClientKind::Siwc || !models.is_empty());
    account_to_update.models = existing_account.models.clone();
    account_to_update.discovered_models = fresh_discovered_models.or_else(|| {
        if fresh_models.is_empty() {
            existing_account.discovered_models.clone()
        } else {
            Some(fresh_models)
        }
    });
    if account_to_update.account.subscription.plan_type.is_none() {
        account_to_update.account.subscription.plan_type =
            existing_account.account.subscription.plan_type.clone();
    }
    if account_to_update
        .account
        .subscription
        .active_until_ms
        .is_none()
        && existing_account.account.subscription.status != SubscriptionStatus::Expired
    {
        account_to_update.account.subscription.active_until_ms =
            existing_account.account.subscription.active_until_ms;
    }
    account_to_update.allowed_models = existing_account.allowed_models.clone();
    account_to_update.excluded_models = existing_account.excluded_models.clone();
    account_to_update.priority = existing_account.priority;
    account_to_update.weight = existing_account.weight;
}

pub(super) fn initial_model_issue(error: &ModelDiscoveryFailure) -> InitialModelIssue {
    InitialModelIssue {
        code: error.code.management_code(),
        retryable: error.retryable,
    }
}

pub(super) fn apply_initial_model_issue(
    account_record: &mut LocalAccountRecord,
    issue: InitialModelIssue,
) {
    let account = &mut account_record.account;
    apply_model_discovery_failure(
        &mut account.auth_state,
        &mut account.health,
        &mut account.last_error_code,
        issue.code,
        issue.retryable,
    );
}
