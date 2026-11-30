use super::{ImportItemError, ItemResult, credential_item_error};
use crate::local_pool::{
    accounts::{
        NativeSecretBackend,
        authority::{ProcessAccountLocks, ProcessLockConfig},
        credentials::{CredentialStore, StoredCodexCredentials},
        login::login_notes_owner_id,
    },
    models::{GatewaySettings, LocalAccountRecord},
    state::DesktopState,
};
use std::collections::HashMap;
use zenith_relay_core::{
    accounts::{AccountQuotaOutcome, ParsedImportItem, normalize_login_email},
    error_codes,
    providers::chatgpt::{OAuthClientKind, connector::import::ImportedAccount},
};

type SavedConnections =
    HashMap<OAuthClientKind, HashMap<String, Vec<(LocalAccountRecord, StoredCodexCredentials)>>>;

pub(super) struct BundleNoteTargets {
    groups: SavedConnections,
    gateway: GatewaySettings,
}

impl BundleNoteTargets {
    pub(super) fn load(
        state: &DesktopState,
        credentials: &CredentialStore<NativeSecretBackend>,
    ) -> ItemResult<Self> {
        let (accounts, gateway) = {
            let store = state.store().map_err(|_| unavailable())?;
            (store.accounts().to_vec(), store.gateway().clone())
        };
        let mut groups = SavedConnections::new();
        for account in accounts
            .into_iter()
            .filter(|record| record.recovery.is_none())
        {
            let Some(stored) = credentials
                .load(&account.account.id)
                .map_err(credential_item_error)?
            else {
                continue;
            };
            if let Some(workspace) = stored.provider_account_id() {
                groups
                    .entry(stored.oauth_client_kind())
                    .or_default()
                    .entry(workspace.to_owned())
                    .or_default()
                    .push((account, stored));
            }
        }
        Ok(Self { groups, gateway })
    }

    pub(super) fn find(
        &self,
        item: &ParsedImportItem,
    ) -> ItemResult<Option<(&LocalAccountRecord, &str)>> {
        let Some(workspace) = item.account_id.as_deref() else {
            return Ok(None);
        };
        let kind = item.secrets().oauth_client_kind().unwrap_or_default();
        let mut matches = self
            .groups
            .get(&kind)
            .and_then(|workspaces| workspaces.get(workspace))
            .into_iter()
            .flatten()
            .filter(|(_, stored)| same_grant(stored, item));
        let Some((account, _)) = matches.next() else {
            return Ok(None);
        };
        if matches.next().is_some() {
            return Err(ImportItemError::recovery(
                "multiple saved connections match this import",
            ));
        }
        Ok(Some((
            account,
            login_notes_owner_id(&self.gateway, &account.account.id),
        )))
    }
}

fn same_grant(stored: &StoredCodexCredentials, item: &ParsedImportItem) -> bool {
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
        .is_some_and(|stored| missing_notes(stored, item)))
}

pub(super) async fn restore_bundle_notes(
    state: &DesktopState,
    credentials: &CredentialStore<NativeSecretBackend>,
    item: &ParsedImportItem,
    targets: &BundleNoteTargets,
) -> ItemResult<ImportedAccount<LocalAccountRecord>> {
    let (account, notes_id) = targets.find(item)?.ok_or_else(|| {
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
    if missing_notes(&stored, item) {
        let email = stored
            .email()
            .map(str::to_owned)
            .or_else(|| item.email().and_then(normalize_login_email));
        let phone = stored
            .phone()
            .or(item.phone())
            .unwrap_or_default()
            .to_owned();
        let password = stored
            .password()
            .or(item.password())
            .unwrap_or_default()
            .to_owned();
        let totp_secret = stored
            .totp_secret()
            .or(item.totp_secret())
            .unwrap_or_default()
            .to_owned();
        let updated = stored
            .replace_login_notes(email.unwrap_or_default(), phone, password, totp_secret)
            .map_err(credential_item_error)?;
        credentials.save(&updated).map_err(credential_item_error)?;
    }
    Ok(ImportedAccount {
        account: account.clone(),
        quota: AccountQuotaOutcome::Skipped,
        created: false,
    })
}

fn missing_notes(stored: &StoredCodexCredentials, item: &ParsedImportItem) -> bool {
    (stored.email().is_none() && item.email().and_then(normalize_login_email).is_some())
        || (stored.phone().is_none() && item.phone().is_some())
        || (stored.password().is_none() && item.password().is_some())
        || (stored.totp_secret().is_none() && item.totp_secret().is_some())
}

fn unavailable() -> ImportItemError {
    ImportItemError::recovery("account notes are unavailable")
}
