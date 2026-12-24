use super::NativeSecretBackend;
use super::authority::{ProcessAccountGuard, ProcessAccountLocks, ProcessLockConfig};
use super::credentials::{
    CredentialStore, StoredCodexCredentials, credential_local_error, totp_code,
};
use super::exports::normalize_one_account_id;
use crate::local_pool::error::{CommandError, ErrorCode, LocalPoolError};
use crate::local_pool::models::GatewaySettings;
use crate::local_pool::runtime::current_time_ms;
use crate::local_pool::state::DesktopState;
use serde::{Deserialize, Serialize};
use std::fmt;
use tauri::State;
use zenith_relay_core::accounts::{AccountLoginNotes, normalize_login_totp_secret};

type CommandResult<T> = std::result::Result<T, CommandError>;

pub(crate) mod draft;
mod mailbox;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountLoginUpdate {
    pub account_id: String,
    pub email: String,
    pub email_link: Option<String>,
    pub phone: String,
    pub password: String,
    pub totp_secret: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountLoginDetails {
    pub account_id: String,
    pub email: Option<String>,
    pub email_link: Option<String>,
    pub phone: Option<String>,
    pub password: Option<String>,
    pub totp_secret: Option<String>,
    pub totp_code: Option<String>,
    pub totp_expires_at_ms: Option<u64>,
}

impl fmt::Debug for AccountLoginDetails {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = formatter.debug_struct("AccountLoginDetails");
        debug.field("account_id", &self.account_id);
        AccountLoginNotes {
            email: self.email.as_deref(),
            email_link: self.email_link.as_deref(),
            phone: self.phone.as_deref(),
            password: self.password.as_deref(),
            totp_secret: self.totp_secret.as_deref(),
        }
        .debug_fields(&mut debug);
        debug
            .field("totp_code", &self.totp_code.as_ref().map(|_| "[redacted]"))
            .field("totp_expires_at_ms", &self.totp_expires_at_ms)
            .finish()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountTotpPreview {
    pub code: Option<String>,
    pub expires_at_ms: Option<u64>,
}

#[tauri::command]
pub fn reveal_local_account_login(
    account_id: String,
    state: State<'_, DesktopState>,
) -> CommandResult<AccountLoginDetails> {
    let account_id = normalize_one_account_id(account_id)?;
    let credentials = shared_login_credentials(&account_id, &state)?;
    Ok(login_details(&account_id, &credentials, current_time_ms()))
}

#[tauri::command]
pub async fn update_local_account_login(
    input: AccountLoginUpdate,
    state: State<'_, DesktopState>,
) -> CommandResult<AccountLoginDetails> {
    let account_id = normalize_one_account_id(input.account_id)?;
    let _setup = state.setup_guard().await;
    let (_lock, credentials) = lock_login_credentials(&account_id, &state).await?;
    // Older renderers omit this field. Only an explicit empty string clears it.
    let email_link = input
        .email_link
        .or_else(|| credentials.login_notes().email_link.map(str::to_owned));
    let updated = credentials
        .replace_login_notes(AccountLoginNotes {
            email: Some(input.email.as_str()),
            email_link: email_link.as_deref(),
            phone: Some(input.phone.as_str()),
            password: Some(input.password.as_str()),
            totp_secret: Some(input.totp_secret.as_str()),
        })
        .map_err(|_| {
            LocalPoolError::new(ErrorCode::InvalidState, "account login note is invalid")
        })?;
    CredentialStore::from_backend(NativeSecretBackend)
        .save(&updated)
        .map_err(credential_local_error)?;
    Ok(login_details(&account_id, &updated, current_time_ms()))
}

// The caller holds the setup guard throughout the read/modify/write.
async fn lock_login_credentials(
    account_id: &str,
    state: &DesktopState,
) -> Result<(ProcessAccountGuard, StoredCodexCredentials), LocalPoolError> {
    let notes_id = login_note_account_id(account_id, state)?;
    let locks =
        ProcessAccountLocks::with_config(state.transient_root(), ProcessLockConfig::default())
            .map_err(|_| {
                LocalPoolError::new(
                    ErrorCode::InvalidState,
                    "account credential lock is unavailable",
                )
            })?;
    let lock = locks.acquire(&notes_id).await.map_err(|_| {
        LocalPoolError::new(
            ErrorCode::Conflict,
            "account credentials are being refreshed",
        )
    })?;
    Ok((lock, load_account_credentials(&notes_id, state)?))
}

#[tauri::command]
pub async fn fetch_login_email_code(email: String, link: String) -> CommandResult<Option<String>> {
    mailbox::preview(&email, &link).await.map_err(Into::into)
}

#[tauri::command]
pub fn preview_totp_code(secret: String) -> AccountTotpPreview {
    let Some(secret) = normalize_login_totp_secret(&secret) else {
        return AccountTotpPreview {
            code: None,
            expires_at_ms: None,
        };
    };
    match totp_code(&secret, current_time_ms()) {
        Some(code) => AccountTotpPreview {
            code: Some(code.code),
            expires_at_ms: Some(code.expires_at_ms),
        },
        None => AccountTotpPreview {
            code: None,
            expires_at_ms: None,
        },
    }
}

fn load_account_credentials(
    account_id: &str,
    state: &DesktopState,
) -> Result<StoredCodexCredentials, LocalPoolError> {
    if state.store()?.account(account_id).is_none() {
        return Err(LocalPoolError::new(
            ErrorCode::NotFound,
            "account was not found",
        ));
    }
    CredentialStore::from_backend(NativeSecretBackend)
        .require(account_id)
        .map_err(credential_local_error)
}

fn login_note_account_id(account_id: &str, state: &DesktopState) -> Result<String, LocalPoolError> {
    let store = state.store()?;
    if store.account(account_id).is_none() {
        return Err(LocalPoolError::new(
            ErrorCode::NotFound,
            "account was not found",
        ));
    }
    Ok(login_notes_owner_id(store.gateway(), account_id).to_owned())
}

pub(super) fn login_notes_owner_id<'a>(
    gateway: &'a GatewaySettings,
    account_id: &'a str,
) -> &'a str {
    gateway
        .account_route_group(account_id)
        .and_then(|group| {
            group
                .notes_account_id
                .as_ref()
                .or_else(|| group.account_ids.first())
        })
        .map_or(account_id, String::as_str)
}

pub(in crate::local_pool) fn shared_login_credentials(
    account_id: &str,
    state: &DesktopState,
) -> Result<StoredCodexCredentials, LocalPoolError> {
    let notes_id = login_note_account_id(account_id, state)?;
    load_account_credentials(&notes_id, state)
}

fn login_details(
    account_id: &str,
    credentials: &StoredCodexCredentials,
    now_ms: u64,
) -> AccountLoginDetails {
    let totp = credentials
        .totp_secret()
        .and_then(|secret| totp_code(secret, now_ms));
    AccountLoginDetails {
        account_id: account_id.to_string(),
        email: credentials.email().map(str::to_string),
        email_link: credentials.login_notes().email_link.map(str::to_string),
        phone: credentials.phone().map(str::to_string),
        password: credentials.password().map(str::to_string),
        totp_secret: credentials.totp_secret().map(str::to_string),
        totp_code: totp.as_ref().map(|code| code.code.clone()),
        totp_expires_at_ms: totp.map(|code| code.expires_at_ms),
    }
}
