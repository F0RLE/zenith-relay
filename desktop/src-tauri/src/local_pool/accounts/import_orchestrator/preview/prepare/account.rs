use super::super::super::ImportedCredentialMaterial;
use super::super::*;
use super::{PreviewItemFailure, mark_preview_quota_failed, reject_preview_item};
use crate::local_pool::accounts::proxy::proxy_timezone;
use crate::local_pool::accounts::records;
use zenith_relay_core::accounts::{ImportPreviewRow, ParsedImportItem};
use zenith_relay_core::providers::chatgpt::parse_subscription_timestamp_text;

pub(super) struct AccountPreviewInput<'a> {
    pub(super) state: &'a DesktopState,
    pub(super) credentials: &'a CredentialStore<NativeSecretBackend>,
    pub(super) inventory: &'a ImportAccountInventory,
    pub(super) probe_quota: bool,
    pub(super) now_ms: u64,
    pub(super) session_hash: &'a str,
    pub(super) item_hash: &'a str,
    pub(super) index: usize,
    pub(super) row: &'a mut ImportPreviewRow,
    pub(super) import_item: &'a ParsedImportItem,
    pub(super) prepared_identity_keys: &'a mut HashSet<String>,
}

pub(super) async fn prepare_account_preview_item(
    input: AccountPreviewInput<'_>,
) -> CommandResult<Option<ImportedCredentialMaterial>> {
    let AccountPreviewInput {
        state,
        credentials,
        inventory,
        probe_quota,
        now_ms,
        session_hash,
        item_hash,
        index,
        row,
        import_item,
        prepared_identity_keys,
    } = input;
    let plan_hint = row.plan.clone();
    let settings = &inventory.gateway;
    let proxy = import_proxy(credentials, settings, import_item, |identity| {
        inventory.find_account(identity)
    })
    .map_err(import_item_command_error)?;
    let import_proxy = proxy.as_ref();
    if let Err(error) = ensure_account_proxy(settings, import_proxy) {
        reject_preview_item(
            row,
            PreviewItemFailure {
                code: ImportIssueCode::RefreshExchangeFailed,
                diagnostic_code: error_codes::PROXY_UNAVAILABLE,
                message: &error.message,
                session_hash,
                item_hash,
                index,
            },
        );
        return Ok(None);
    }
    crate::diagnostics::breadcrumb(
        "account-import",
        "identity_lookup_started",
        &[
            ("session", session_hash.to_string()),
            ("item", item_hash.to_string()),
            ("index", index.to_string()),
        ],
    );
    let mut material = match build_import_credential_material(
        import_item,
        now_ms,
        plan_hint.as_deref(),
        row.subscription_expires_at
            .as_deref()
            .and_then(parse_subscription_timestamp_text),
        import_proxy,
        settings.quota_request_timeout_seconds,
        state.account_check_url(),
    )
    .await
    {
        Ok(material) => material,
        Err(error) => {
            reject_preview_item(
                row,
                PreviewItemFailure {
                    code: ImportIssueCode::RefreshExchangeFailed,
                    diagnostic_code: &error.code,
                    message: &error.message,
                    session_hash,
                    item_hash,
                    index,
                },
            );
            return Ok(None);
        }
    };
    crate::diagnostics::breadcrumb(
        "account-import",
        "identity_lookup_completed",
        &[
            ("session", session_hash.to_string()),
            ("item", item_hash.to_string()),
            ("index", index.to_string()),
        ],
    );
    let Some(provider_account_id) = material.provider_account_id.as_deref() else {
        reject_preview_item(
            row,
            PreviewItemFailure {
                code: ImportIssueCode::InvalidCredentials,
                diagnostic_code: error_codes::PROVIDER_ACCOUNT_ID_MISSING,
                message: "ChatGPT account identity is missing",
                session_hash,
                item_hash,
                index,
            },
        );
        return Ok(None);
    };
    // Some account exports contain the same credentials more than once,
    // while their cached account_id/email fields differ. The initial
    // parser quite reasonably treats those rows as distinct, but the
    // authenticated lookup gives them the same canonical identity. If we
    // serialize both rows, the session re-parser collapses the duplicate
    // and rejects the prepared snapshot with a misleading count mismatch.
    // Keep the first canonical identity and mark later rows explicitly so
    // the preview and prepared credential set stay in lockstep.
    let provider_identity = provider_identity_key(
        provider_account_id,
        material.provider_user_id.as_deref(),
        material.email.as_deref(),
        material.oauth_client_kind,
    );
    if !prepared_identity_keys.insert(provider_identity) {
        reject_preview_item(
            row,
            PreviewItemFailure {
                code: ImportIssueCode::DuplicateItem,
                diagnostic_code: error_codes::DUPLICATE_ITEM,
                message: "duplicate authenticated account identity",
                session_hash,
                item_hash,
                index,
            },
        );
        return Ok(None);
    }
    row.identity = masked_account_identity(provider_account_id);
    row.oauth_client_kind = Some(material.oauth_client_kind);
    row.plan = material.plan_type.clone().or_else(|| row.plan.clone());
    row.expires_at = material.expires_at_ms.and_then(timestamp_from_ms);
    row.subscription_expires_at = material
        .subscription_active_until_ms
        .and_then(timestamp_from_ms)
        .or_else(|| row.subscription_expires_at.clone());
    let identity = records::credential_identity_hash(
        material.oauth_client_kind,
        provider_account_id,
        material.provider_user_id.as_deref(),
        material.email.as_deref(),
    );
    let existing_account = inventory
        .find_account(&identity)
        .map_err(import_item_command_error)?;
    if existing_account.is_some() {
        row.mark_existing();
    }
    if probe_quota && material.siwc_registration.is_none() {
        probe_account_preview_quota(
            AccountPreviewQuota {
                credentials,
                settings,
                existing_account,
                initial_proxy: proxy,
                material: &material,
                provider_account_id,
                now_ms,
            },
            row,
        )
        .await?;
    }
    material.plan_type = row.plan.clone();
    crate::diagnostics::breadcrumb(
        "account-import",
        "prepare_item_completed",
        &[
            ("session", session_hash.to_string()),
            ("item", item_hash.to_string()),
            ("index", index.to_string()),
        ],
    );
    Ok(Some(material))
}

struct AccountPreviewQuota<'a> {
    credentials: &'a CredentialStore<NativeSecretBackend>,
    settings: &'a crate::local_pool::models::GatewaySettings,
    existing_account: Option<&'a crate::local_pool::models::LocalAccountRecord>,
    initial_proxy: Option<zenith_relay_core::ProxyConfig>,
    material: &'a ImportedCredentialMaterial,
    provider_account_id: &'a str,
    now_ms: u64,
}

async fn probe_account_preview_quota(
    probe: AccountPreviewQuota<'_>,
    row: &mut ImportPreviewRow,
) -> CommandResult<()> {
    let AccountPreviewQuota {
        credentials,
        settings,
        existing_account,
        initial_proxy,
        material,
        provider_account_id,
        now_ms,
    } = probe;
    // Authenticated identity lookup can reveal an existing account. Otherwise
    // keep the approved import route, including its explicit direct choice.
    let proxy = if existing_account.is_some() {
        account_import_proxy(credentials, settings, existing_account)
            .map_err(import_item_command_error)?
    } else {
        initial_proxy
    };
    ensure_account_proxy(settings, proxy.as_ref())?;
    let request_timeout = Duration::from_secs(settings.quota_request_timeout_seconds);
    let device_profile_id = existing_account.map_or_else(
        || format!("import-preview:{provider_account_id}"),
        |account| {
            settings
                .account_device_profile_id(&account.account.id)
                .to_owned()
        },
    );
    let quota = CodexQuotaClient::new_with_proxy_and_timeout(proxy.as_ref(), request_timeout)
        .map_err(|_| LocalPoolError::new(ErrorCode::InvalidState, "quota client is unavailable"))?
        .with_account_device_identity(
            zenith_relay_core::providers::chatgpt::AccountDeviceIdentity::new(&device_profile_id),
        )
        .with_proxy_timezone(proxy_timezone(proxy.as_ref()));
    match tokio::time::timeout(
        request_timeout.saturating_add(QUOTA_COMMAND_TIMEOUT_OVERHEAD),
        quota.refresh_data_with_subscription_authorization(
            material
                .authorization(now_ms)
                .map_err(import_item_command_error)?,
            material
                .subscription_authorization()
                .map_err(import_item_command_error)?,
            provider_account_id,
            now_ms,
            &zenith_relay_core::quota::Subscription::normalize(
                zenith_relay_core::quota::SubscriptionInput {
                    plan_type: material.plan_type.clone(),
                    active_until_ms: material.subscription_active_until_ms,
                    forbidden: false,
                    observed_at_ms: now_ms,
                },
            ),
            true,
        ),
    )
    .await
    {
        Ok(Ok(quota_data)) => match quota_data.quota.normalize(&Default::default()) {
            Ok((_, subscription)) => {
                row.quota_status = ImportQuotaStatus::Success;
                row.error = None;
                if let Some(subscription) = subscription {
                    row.plan = subscription.plan_type.or_else(|| row.plan.clone());
                    row.subscription_expires_at = subscription
                        .active_until_ms
                        .and_then(timestamp_from_ms)
                        .or_else(|| row.subscription_expires_at.clone());
                }
            }
            Err(_) => mark_preview_quota_failed(row, "quota response is invalid"),
        },
        Ok(Err(_)) => mark_preview_quota_failed(row, "quota probe failed"),
        Err(_) => mark_preview_quota_failed(row, "quota probe timed out"),
    }
    Ok(())
}
