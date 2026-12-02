use crate::local_pool::{
    accounts::{credentials::StoredCodexCredentials, records},
    error::{ErrorCode, LocalPoolError, Result as LocalResult},
    models::LocalAccountRecord,
};

use super::checkpoint::OAuthCompletionCheckpoint;

use zenith_relay_core::{
    accounts::management::preserve_connection_settings,
    providers::chatgpt::{ModelDiscoveryFailure, OAuthClientKind, connector::observations},
    quota::SubscriptionStatus,
};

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
    record: &mut LocalAccountRecord,
    previous: &LocalAccountRecord,
) {
    preserve_connection_settings(record, previous);
    record.preserve_local_pool_settings(previous);
    record.account.id.clone_from(&previous.account.id);
    if previous.account.quota.updated_at_ms > record.account.quota.updated_at_ms {
        record.account.quota.clone_from(&previous.account.quota);
    }
    let subscription = &mut record.account.subscription;
    let saved_subscription = &previous.account.subscription;
    if subscription.plan_type.is_none() {
        subscription
            .plan_type
            .clone_from(&saved_subscription.plan_type);
    }
    if subscription.active_until_ms.is_none()
        && saved_subscription.status != SubscriptionStatus::Expired
    {
        subscription.active_until_ms = saved_subscription.active_until_ms;
    }
}

pub(super) fn apply_sign_in_catalog(
    record: &mut LocalAccountRecord,
    previous: Option<&LocalAccountRecord>,
    client_kind: OAuthClientKind,
    read: Result<Vec<String>, ModelDiscoveryFailure>,
) {
    if let Some(previous) = previous {
        record.models.clone_from(&previous.models);
        record
            .discovered_models
            .clone_from(&previous.discovered_models);
    }
    observations::apply_model_catalog_read(
        &mut record.account,
        &mut record.discovered_models,
        previous.is_none().then_some(&mut record.models),
        client_kind,
        read,
    );
}
