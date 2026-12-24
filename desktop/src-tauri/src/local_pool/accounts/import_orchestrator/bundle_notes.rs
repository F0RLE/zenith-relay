use super::{ImportItemError, ItemResult, credential_item_error};
use crate::local_pool::{
    accounts::{
        NativeSecretBackend,
        authority::{ProcessAccountLocks, ProcessLockConfig},
        credentials::{CredentialStore, StoredCodexCredentials},
    },
    models::LocalAccountRecord,
    state::DesktopState,
};
use zenith_relay_core::{
    accounts::{AccountQuotaOutcome, ImportAuthMode, ImportPreviewRow, ParsedImportItem},
    error_codes,
    providers::chatgpt::connector::import::ImportedAccount,
};

pub(super) fn is_zenith_account(row: &ImportPreviewRow) -> bool {
    row.source_name == "zenith" && row.auth_mode != ImportAuthMode::ApiKey
}

pub(super) fn same_grant(stored: &StoredCodexCredentials, item: &ParsedImportItem) -> bool {
    // A user ID, workspace, or email copied into a file isn't proof that the
    // file is allowed to supply notes for an existing local connection.
    if stored
        .provider_user_id()
        .zip(item.chatgpt_user_id.as_deref())
        .is_some_and(|(saved, imported)| saved != imported)
    {
        return false;
    }
    let secrets = item.secrets();
    (stored.has_oauth() && secrets.access_token() == Some(stored.access_token()))
        || stored
            .refresh_token()
            .is_some_and(|token| secrets.refresh_token() == Some(token))
        || (stored.is_siwc_identity_only()
            && stored
                .id_token()
                .is_some_and(|token| secrets.id_token() == Some(token)))
}

pub(super) fn missing_bundle_notes(
    credentials: &CredentialStore<NativeSecretBackend>,
    notes_id: &str,
    item: &ParsedImportItem,
) -> ItemResult<bool> {
    let stored = credentials.load(notes_id).map_err(credential_item_error)?;
    Ok(stored
        .as_ref()
        .is_some_and(|stored| item.restorable_login_notes(stored.login_notes()).is_some()))
}

pub(super) async fn restore_bundle_notes(
    state: &DesktopState,
    credentials: &CredentialStore<NativeSecretBackend>,
    item: &ParsedImportItem,
    target: Option<(&LocalAccountRecord, &str)>,
) -> ItemResult<ImportedAccount<LocalAccountRecord>> {
    let (account, notes_id) = target.ok_or_else(|| {
        ImportItemError::new(
            error_codes::ACCOUNT_CHANGED,
            "saved connection changed; preview the file again",
        )
    })?;
    let locks =
        ProcessAccountLocks::with_config(state.transient_root(), ProcessLockConfig::default())
            .map_err(|_| unavailable())?;
    let _lock = locks.acquire(notes_id).await.map_err(|_| unavailable())?;
    let stored = credentials
        .require(notes_id)
        .map_err(credential_item_error)?;
    if let Some(updated) = stored
        .restore_imported_login_notes(item)
        .map_err(credential_item_error)?
    {
        credentials.save(&updated).map_err(credential_item_error)?;
    }
    Ok(ImportedAccount {
        account: account.clone(),
        quota: AccountQuotaOutcome::Skipped,
        created: false,
    })
}

fn unavailable() -> ImportItemError {
    ImportItemError::recovery("account notes are unavailable")
}
