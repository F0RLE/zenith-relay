use super::bundle_notes::same_grant;
use super::{ImportItemError, ItemResult, credential_item_error, provider_identity_key};
use crate::local_pool::accounts::{
    NativeSecretBackend,
    credentials::{CredentialStore, StoredCodexCredentials, credential_local_error},
    import_session::ImportSession,
    login::login_notes_owner_id,
    records,
};
use crate::local_pool::error::Result as LocalResult;
use crate::local_pool::models::{GatewaySettings, LocalAccountRecord};
use crate::local_pool::state::DesktopState;
use std::collections::HashMap;
use zenith_relay_core::{
    accounts::ParsedImportItem, error_codes, providers::chatgpt::OAuthClientKind,
};

mod batch;
pub(super) use batch::AccountImportBatch;

enum BundleGrantMatch {
    Unique(usize),
    Ambiguous,
}

/// Derived lookup data for one import step; never keeps the loaded secrets.
pub(super) struct ImportAccountInventory {
    accounts: Vec<LocalAccountRecord>,
    pub(super) gateway: GatewaySettings,
    import_keys: Vec<String>,
    matches: AccountMatches,
    bundle_grants: HashMap<String, BundleGrantMatch>,
}

impl ImportAccountInventory {
    pub(super) fn load<'a>(
        state: &DesktopState,
        credentials: &CredentialStore<NativeSecretBackend>,
        include_identities: bool,
        bundle_items: impl Iterator<Item = &'a ParsedImportItem>,
    ) -> LocalResult<Self> {
        let mut bundle_items = bundle_items.peekable();
        let (accounts, gateway) = {
            let store = state.store()?;
            let accounts = if include_identities || bundle_items.peek().is_some() {
                store.accounts().to_vec()
            } else {
                Vec::new()
            };
            (accounts, store.gateway().clone())
        };
        Self::read(accounts, gateway, include_identities, bundle_items, |id| {
            credentials.load(id).map_err(credential_local_error)
        })
    }

    fn read<'a>(
        accounts: Vec<LocalAccountRecord>,
        gateway: GatewaySettings,
        include_identities: bool,
        bundle_items: impl Iterator<Item = &'a ParsedImportItem>,
        mut load_credentials: impl FnMut(&str) -> LocalResult<Option<StoredCodexCredentials>>,
    ) -> LocalResult<Self> {
        let mut candidates =
            HashMap::<OAuthClientKind, HashMap<&str, Vec<&ParsedImportItem>>>::new();
        for item in bundle_items {
            if let Some(workspace) = item.account_id.as_deref() {
                candidates
                    .entry(item.secrets().oauth_client_kind().unwrap_or_default())
                    .or_default()
                    .entry(workspace)
                    .or_default()
                    .push(item);
            }
        }
        let mut inventory = Self {
            accounts,
            gateway,
            import_keys: Vec::new(),
            matches: AccountMatches {
                credentials: include_identities.then(MatchPositions::default),
                ..Default::default()
            },
            bundle_grants: HashMap::new(),
        };
        for (index, account) in inventory.accounts.iter().enumerate() {
            let saved_hash = saved_hash(account);
            if let Some(hash) = saved_hash {
                inventory.matches.saved.insert(hash, index);
            }
            if !include_identities && (candidates.is_empty() || account.recovery.is_some()) {
                continue;
            }
            let Some(stored) = load_credentials(&account.account.id)? else {
                continue;
            };
            let Some(workspace) = stored.provider_account_id() else {
                continue;
            };
            let kind = stored.oauth_client_kind();
            let user = stored.provider_user_id();
            let email = stored.email();
            if include_identities {
                inventory
                    .import_keys
                    .push(provider_identity_key(workspace, user, email, kind));
                if saved_hash.is_some()
                    && let Some(indexed) = &mut inventory.matches.credentials
                    && let Some(hash) = stored_identity_hash(&stored)
                {
                    indexed.insert(&hash, index);
                }
            }
            if account.recovery.is_none()
                && let Some(items) = candidates.get(&kind).and_then(|items| items.get(workspace))
            {
                for item in items.iter().filter(|item| same_grant(&stored, item)) {
                    inventory
                        .bundle_grants
                        .entry(item.item_id.clone())
                        .and_modify(|matched| *matched = BundleGrantMatch::Ambiguous)
                        .or_insert(BundleGrantMatch::Unique(index));
                }
            }
        }
        Ok(inventory)
    }

    pub(super) fn mark_existing(&self, session: &mut ImportSession) {
        session
            .preview
            .mark_existing_identities(&session.items, &self.import_keys);
    }

    pub(super) fn find_account(&self, target: &str) -> ItemResult<Option<&LocalAccountRecord>> {
        Ok(self
            .matches
            .find(target)?
            .map(|index| &self.accounts[index]))
    }

    pub(super) fn bundle_note_target(
        &self,
        item_id: &str,
    ) -> ItemResult<Option<(&LocalAccountRecord, &str)>> {
        Ok(self.bundle_grant_target(item_id)?.map(|account| {
            (
                account,
                login_notes_owner_id(&self.gateway, &account.account.id),
            )
        }))
    }

    pub(super) fn bundle_grant_target(
        &self,
        item_id: &str,
    ) -> ItemResult<Option<&LocalAccountRecord>> {
        match self.bundle_grants.get(item_id) {
            Some(BundleGrantMatch::Unique(index)) => Ok(Some(&self.accounts[*index])),
            Some(BundleGrantMatch::Ambiguous) => Err(ImportItemError::recovery(
                "multiple saved connections match this import",
            )),
            None => Ok(None),
        }
    }
}

pub(super) fn account_store_unavailable() -> ImportItemError {
    ImportItemError::new(
        error_codes::ACCOUNT_STORE_FAILED,
        "account store is unavailable",
    )
}

fn saved_hash(account: &LocalAccountRecord) -> Option<&str> {
    (account.account.source_id == records::CODEX_SOURCE_ID)
        .then_some(account.account.identity.identity_hash.as_str())
}

fn stored_identity_hash(stored: &StoredCodexCredentials) -> Option<String> {
    Some(records::credential_identity_hash(
        stored.oauth_client_kind(),
        stored.provider_account_id()?,
        stored.provider_user_id(),
        stored.email(),
    ))
}

#[derive(Default)]
struct AccountMatches {
    saved: MatchPositions,
    credentials: Option<MatchPositions>,
}

impl AccountMatches {
    fn find(&self, hash: &str) -> ItemResult<Option<usize>> {
        if let Some(position) = self.saved.find(hash)? {
            return Ok(Some(position));
        }
        self.credentials
            .as_ref()
            .map_or(Ok(None), |matches| matches.find(hash))
    }
}

#[derive(Default)]
struct MatchPositions(HashMap<String, Vec<usize>>);

impl MatchPositions {
    fn find(&self, hash: &str) -> ItemResult<Option<usize>> {
        match self.0.get(hash).map(Vec::as_slice) {
            None => Ok(None),
            Some([position]) => Ok(Some(*position)),
            _ => Err(ImportItemError::recovery(
                "multiple local accounts have the same ChatGPT identity",
            )),
        }
    }

    fn insert(&mut self, hash: &str, position: usize) {
        self.0.entry(hash.to_owned()).or_default().push(position);
    }

    fn remove(&mut self, hash: &str, position: usize) {
        if let Some(positions) = self.0.get_mut(hash) {
            positions.retain(|candidate| *candidate != position);
            if positions.is_empty() {
                self.0.remove(hash);
            }
        }
    }
}

#[cfg(test)]
mod tests;
