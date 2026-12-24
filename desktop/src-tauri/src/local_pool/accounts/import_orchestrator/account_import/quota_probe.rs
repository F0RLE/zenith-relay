use super::super::{ItemResult, credential_item_error, proxy_item_error};
use crate::local_pool::accounts::credentials::{CredentialStore, StoredCodexCredentials};
use crate::local_pool::accounts::proxy::{
    common_proxy_config, effective_proxy_config, proxy_timezone,
};
use crate::local_pool::accounts::quota_refresh::{
    AccountQuotaOutcome, QUOTA_COMMAND_TIMEOUT_OVERHEAD,
};
use crate::local_pool::accounts::{NativeSecretBackend, records};
use crate::local_pool::models::{GatewaySettings, LocalAccountRecord};
use crate::local_pool::runtime::current_time_ms;
use std::{borrow::Borrow, time::Duration};
use zenith_relay_core::ProxyConfig;
use zenith_relay_core::accounts::ParsedImportItem;
use zenith_relay_core::error_codes;
use zenith_relay_core::providers::chatgpt::{CodexQuotaClient, connector::observations};
use zenith_relay_core::quota::QuotaRefreshFailure;

pub(in crate::local_pool::accounts::import_orchestrator) fn import_proxy<
    T: Borrow<LocalAccountRecord>,
>(
    credential_store: &CredentialStore<NativeSecretBackend>,
    settings: &GatewaySettings,
    import_item: &ParsedImportItem,
    find_existing: impl FnOnce(&str) -> ItemResult<Option<T>>,
) -> ItemResult<Option<ProxyConfig>> {
    let existing = if let Some(provider_account_id) = import_item.account_id.as_deref() {
        let identity = records::credential_identity_hash(
            import_item
                .secrets()
                .oauth_client_kind()
                .unwrap_or_default(),
            provider_account_id,
            import_item.chatgpt_user_id.as_deref(),
            import_item.email(),
        );
        find_existing(&identity)?
    } else {
        None
    };
    if existing.is_none()
        && let Some(url) = import_item.bundle_proxy_url()
    {
        return ProxyConfig::parse(url).map(Some).map_err(|_| {
            super::ImportItemError::new(error_codes::PROXY_UNAVAILABLE, "import proxy is invalid")
        });
    }
    account_import_proxy(
        credential_store,
        settings,
        existing.as_ref().map(Borrow::borrow),
    )
}

pub(in crate::local_pool::accounts::import_orchestrator) fn account_import_proxy(
    credential_store: &CredentialStore<NativeSecretBackend>,
    settings: &GatewaySettings,
    existing: Option<&LocalAccountRecord>,
) -> ItemResult<Option<ProxyConfig>> {
    if let Some(existing) = existing {
        let credentials = credential_store
            .require(&existing.account.id)
            .map_err(credential_item_error)?;
        // None is the saved direct route, so it must not fall back to the common proxy.
        return effective_proxy_config(settings, &credentials).map_err(proxy_item_error);
    }
    common_proxy_config(settings).map_err(proxy_item_error)
}

pub(super) async fn probe_import_quota(
    settings: &GatewaySettings,
    account: &mut LocalAccountRecord,
    credentials: &StoredCodexCredentials,
    proxy: Option<&ProxyConfig>,
    request_timeout_seconds: u64,
) -> AccountQuotaOutcome {
    let now_ms = current_time_ms();
    let request_timeout = Duration::from_secs(request_timeout_seconds);
    let outcome = async {
        let provider_account_id = credentials.provider_account_id().ok_or_else(|| {
            QuotaRefreshFailure::new(error_codes::INVALID_CHATGPT_ACCOUNT_ID, false)
        })?;
        let client = CodexQuotaClient::new_with_proxy_and_timeout(proxy, request_timeout)?
            .with_account_device_identity(settings.account_device_identity(&account.account.id))
            .with_proxy_timezone(proxy_timezone(proxy));
        let authorization = credentials
            .authorization(now_ms)
            .map_err(|_| QuotaRefreshFailure::new(error_codes::INVALID_ACCESS_TOKEN, false))?;
        tokio::time::timeout(
            request_timeout.saturating_add(QUOTA_COMMAND_TIMEOUT_OVERHEAD),
            client.refresh_quota_authorized(
                authorization,
                provider_account_id,
                now_ms,
                &account.account.subscription,
                true,
            ),
        )
        .await
        .map_err(|_| QuotaRefreshFailure::new(error_codes::QUOTA_TIMEOUT, true))
    }
    .await;
    match outcome {
        Ok(outcome) => observations::apply_quota_outcome(&mut account.account, outcome, now_ms),
        Err(failure) => {
            observations::apply_quota_result(&mut account.account, Err(failure), now_ms)
        }
    }
}
