use super::login::login_notes_owner_id;
use crate::local_pool::accounts::NativeSecretBackend;
use crate::local_pool::accounts::credentials::{
    CredentialStore, StoredCodexCredentials, credential_local_error,
};
use crate::local_pool::accounts::exports::{
    AccountExportDestination, AccountExportInput, AccountExportResult, finish_account_export,
    normalize_account_ids, normalize_one_account_id,
};
use crate::local_pool::error::{CommandError, ErrorCode, LocalPoolError, Result as LocalResult};
use crate::local_pool::runtime::current_time_ms;
use crate::local_pool::state::DesktopState;
use tauri::{AppHandle, State};
use zenith_relay_core::accounts::{
    AccountExportCredential, AccountExportDocument, AccountExportFormat, AccountProxyHint,
    BundleRouteGroup, build_account_export_with_routes,
};
use zenith_relay_core::protocol::RevealedAccountIdentity;

use super::proxy::ProxyPool;

type CommandResult<T> = std::result::Result<T, CommandError>;

#[tauri::command]
pub fn reveal_local_account_identity(
    account_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<RevealedAccountIdentity> {
    let account_id = normalize_one_account_id(account_id)?;
    {
        let store = state.store()?;
        if store.account(&account_id).is_none() {
            return Err(LocalPoolError::new(ErrorCode::NotFound, "account was not found").into());
        }
    }
    let credentials = CredentialStore::from_backend(NativeSecretBackend)
        .require(&account_id)
        .map_err(credential_local_error)?;
    let identity = credentials
        .reveal_identity()
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "account identity is unavailable"))?
        .to_string();
    Ok(RevealedAccountIdentity {
        account_id,
        identity,
    })
}

pub(super) fn export_account_label(label: &str, credentials: &StoredCodexCredentials) -> String {
    if credentials.snapshot().identity.as_deref() == Some(label) {
        credentials.email().unwrap_or(label).to_string()
    } else {
        label.to_string()
    }
}

#[tauri::command]
pub async fn export_local_accounts(
    input: AccountExportInput,
    app: AppHandle,
    state: State<'_, DesktopState>,
) -> CommandResult<AccountExportResult> {
    let password = input
        .file_password
        .map(super::protected_transfer::export_password)
        .transpose()?;
    if password.is_some()
        && (!matches!(input.destination, AccountExportDestination::Download)
            || input.format != AccountExportFormat::Zenith)
    {
        return Err(LocalPoolError::invalid_state(
            "password protection requires a Zenith file download",
        )
        .into());
    }
    let account_ids = normalize_account_ids(input.account_ids)?;
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if password.is_none() {
            super::protected_transfer::require_plaintext_permission()?;
        }
        let document = build_local_account_export_document(
            &account_ids,
            input.format,
            input.description.as_deref(),
            AccountExportOptions {
                include_proxies: input.include_proxies,
                include_notes: input.include_notes,
            },
            &state,
        )?;
        finish_account_export(document, input.destination, password, &app)
    })
    .await
    .map_err(|_| LocalPoolError::invalid_state("account export was interrupted"))?
}

#[derive(Default)]
pub(super) struct AccountExportOptions {
    pub include_proxies: bool,
    pub include_notes: bool,
}

pub(super) fn build_local_account_export_document(
    account_ids: &[String],
    format: AccountExportFormat,
    description: Option<&str>,
    AccountExportOptions {
        include_proxies,
        include_notes,
    }: AccountExportOptions,
    state: &DesktopState,
) -> LocalResult<AccountExportDocument> {
    if include_proxies && !format.supports_proxy_transfer() {
        return Err(LocalPoolError::new(
            ErrorCode::InvalidState,
            "proxy transfer requires Zenith or CLIProxyAPI",
        ));
    }
    let (account_records, settings) = {
        let store = state.store()?;
        let records = account_ids
            .iter()
            .map(|account_id| {
                store.account(account_id).cloned().ok_or_else(|| {
                    LocalPoolError::new(ErrorCode::NotFound, "account export item was not found")
                })
            })
            .collect::<LocalResult<Vec<_>>>()?;
        (records, store.gateway().clone())
    };
    let credential_store = CredentialStore::from_backend(NativeSecretBackend);
    let include_proxy_hints = include_proxies && format == AccountExportFormat::Zenith;
    let proxy_pool = include_proxy_hints
        .then(ProxyPool::load)
        .and_then(Result::ok);
    let accounts = account_records
        .iter()
        .map(|account_record| {
            let account_id = account_record.account.id.as_str();
            let credentials = credential_store
                .require(account_id)
                .map_err(credential_local_error)?;
            let shared_notes;
            let notes = if include_notes {
                let notes_owner_id = login_notes_owner_id(&settings, account_id);
                if notes_owner_id == account_id {
                    Some(&credentials)
                } else {
                    // An unavailable owner must not revive an older copy of shared notes.
                    shared_notes = credential_store
                        .load(notes_owner_id)
                        .map_err(credential_local_error)?;
                    shared_notes.as_ref()
                }
            } else {
                None
            };
            let transfer_proxy_url = if include_proxies {
                super::proxy::saved_account_proxy_url(&settings, &credentials)?
            } else {
                None
            };
            let transfer_proxy_hint = transfer_proxy_url
                .as_deref()
                .filter(|_| include_proxy_hints)
                .and_then(|url| {
                    account_record
                        .sign_in_network
                        .as_ref()
                        .map(|network| &network.hint)
                        .filter(|hint| matches!(hint, AccountProxyHint::LastSignIn { .. }))
                        .cloned()
                        .or_else(|| {
                            let country_code = proxy_pool.as_ref()?.checked_country_for_url(url)?;
                            Some(AccountProxyHint::CheckedProxy { country_code })
                        })
                });
            Ok(AccountExportCredential {
                transfer_proxy_url,
                transfer_proxy_hint,
                oauth_client_kind: credentials.oauth_client_kind(),
                siwc_registration: credentials.siwc_registration().cloned(),
                basis_points_headers: credentials.basis_points_headers().cloned(),
                label: if include_notes {
                    export_account_label(&account_record.account.label, &credentials)
                } else {
                    account_record.account.label.clone()
                },
                email: include_notes
                    .then(|| notes.unwrap_or(&credentials).email())
                    .flatten()
                    .map(str::to_owned),
                phone: notes
                    .and_then(StoredCodexCredentials::phone)
                    .map(str::to_owned),
                password: notes
                    .and_then(StoredCodexCredentials::password)
                    .map(str::to_owned),
                totp_secret: notes
                    .and_then(StoredCodexCredentials::totp_secret)
                    .map(str::to_owned),
                access_token: credentials.access_token().to_string(),
                refresh_token: credentials.refresh_token().map(str::to_string),
                id_token: credentials.id_token().map(str::to_string),
                account_id: credentials.provider_account_id().map(str::to_string),
                user_id: credentials.provider_user_id().map(str::to_string),
                organization_id: credentials.organization_id().map(str::to_string),
                plan_type: account_record
                    .account
                    .subscription
                    .plan_type
                    .clone()
                    .or_else(|| credentials.plan_type().map(str::to_string)),
                expires_at_ms: credentials.expires_at_ms(),
                issued_at_ms: credentials.issued_at_ms(),
                subscription_active_until_ms: account_record.account.subscription.active_until_ms,
                created_at_ms: account_record.account.created_at_ms,
                priority: account_record.priority,
                enabled: account_record.account.enabled,
                tags: account_record.account.tags.clone(),
            })
        })
        .collect::<LocalResult<Vec<_>>>()?;
    let routes = if format == AccountExportFormat::Zenith {
        settings
            .account_routes
            .iter()
            .filter_map(|group| {
                let members = group
                    .account_ids
                    .iter()
                    .filter_map(|id| account_ids.iter().position(|selected| selected == id))
                    .collect::<Vec<_>>();
                (members.len() > 1).then(|| BundleRouteGroup {
                    selected: account_ids
                        .iter()
                        .position(|id| id == &group.selected_account_id)
                        .unwrap_or(members[0]),
                    members,
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    let document = build_account_export_with_routes(
        format,
        &accounts,
        current_time_ms(),
        description,
        &routes,
    )
    .map_err(LocalPoolError::invalid_state)?;
    Ok(document)
}
