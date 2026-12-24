use super::{
    AccountMatches, ImportItemError, ItemResult, MatchPositions, account_store_unavailable,
    credential_item_error, saved_hash, stored_identity_hash,
};
use crate::local_pool::{
    accounts::{NativeSecretBackend, credentials::CredentialStore},
    models::LocalAccountRecord,
    state::DesktopState,
};
use std::{collections::HashMap, sync::Mutex};
use zenith_relay_core::error_codes;

/// Lives under the setup guard. Background refresh can replace tokens, but
/// preserves the identity fields; route selection and writes read fresh state.
pub(in crate::local_pool::accounts::import_orchestrator) struct AccountImportBatch<'a> {
    pub(in crate::local_pool::accounts::import_orchestrator) state: &'a DesktopState,
    pub(in crate::local_pool::accounts::import_orchestrator) credentials:
        &'a CredentialStore<NativeSecretBackend>,
    targets: Mutex<Option<ConfirmAccountTargets>>,
}

impl<'a> AccountImportBatch<'a> {
    pub(in crate::local_pool::accounts::import_orchestrator) fn new(
        state: &'a DesktopState,
        credentials: &'a CredentialStore<NativeSecretBackend>,
    ) -> Self {
        Self {
            state,
            credentials,
            targets: Mutex::new(None),
        }
    }

    pub(in crate::local_pool::accounts::import_orchestrator) fn find_account(
        &self,
        hash: &str,
    ) -> ItemResult<Option<LocalAccountRecord>> {
        let mut cache = self
            .targets
            .lock()
            .map_err(|_| account_store_unavailable())?;
        let targets = match &mut *cache {
            Some(targets) => targets,
            empty @ None => {
                let store = self
                    .state
                    .store()
                    .map_err(|_| account_store_unavailable())?;
                empty.insert(ConfirmAccountTargets::read(store.accounts()))
            }
        };
        let Some(target) = targets.find(hash, |id| self.credential_hash(id))? else {
            return Ok(None);
        };
        let current = self
            .state
            .store()
            .map_err(|_| account_store_unavailable())?
            .account(&target.id)
            .filter(|account| saved_hash(account) == Some(target.saved_hash.as_str()))
            .cloned();
        if current.is_none() {
            *cache = None;
            return Err(ImportItemError::new(
                error_codes::ACCOUNT_CHANGED,
                "saved account changed during import; retry the import",
            ));
        }
        Ok(current)
    }

    pub(in crate::local_pool::accounts::import_orchestrator) fn update_after_write(
        &self,
        id: &str,
        succeeded: bool,
    ) {
        let Ok(mut cache) = self.targets.lock() else {
            return;
        };
        let Some(targets) = cache.as_mut() else {
            return;
        };
        // After rollback, re-index from durable state on the next lookup.
        if !succeeded {
            *cache = None;
            return;
        }
        // TokenAuthority may have kept a newer write, so do not index the
        // attempted account or credentials returned by the import pipeline.
        let hash = self
            .state
            .store()
            .ok()
            .and_then(|store| store.account(id).and_then(saved_hash).map(str::to_owned));
        let Some(hash) = hash else {
            *cache = None;
            return;
        };
        let credential_hash = if targets.matches.credentials.is_some() {
            match self.credential_hash(id) {
                Ok(hash) => hash,
                Err(_) => {
                    *cache = None;
                    return;
                }
            }
        } else {
            None
        };
        targets.upsert(id, hash, credential_hash);
    }

    fn credential_hash(&self, id: &str) -> ItemResult<Option<String>> {
        Ok(self
            .credentials
            .load(id)
            .map_err(credential_item_error)?
            .as_ref()
            .and_then(stored_identity_hash))
    }
}

#[derive(Default)]
struct ConfirmAccountTargets {
    accounts: Vec<IndexedAccount>,
    positions: HashMap<String, usize>,
    matches: AccountMatches,
}

struct IndexedAccount {
    id: String,
    saved_hash: String,
    credential_hash: Option<String>,
}

impl ConfirmAccountTargets {
    fn read(accounts: &[LocalAccountRecord]) -> Self {
        let mut targets = Self::default();
        for account in accounts {
            if let Some(hash) = saved_hash(account) {
                targets.upsert(&account.account.id, hash.to_owned(), None);
            }
        }
        targets
    }

    fn find(
        &mut self,
        hash: &str,
        mut load_hash: impl FnMut(&str) -> ItemResult<Option<String>>,
    ) -> ItemResult<Option<&IndexedAccount>> {
        let mut matched = self.matches.find(hash)?;
        if matched.is_none() && self.matches.credentials.is_none() {
            let mut matches = MatchPositions::default();
            for (position, account) in self.accounts.iter_mut().enumerate() {
                account.credential_hash = load_hash(&account.id)?;
                if let Some(hash) = &account.credential_hash {
                    matches.insert(hash, position);
                }
            }
            self.matches.credentials = Some(matches);
            matched = self.matches.find(hash)?;
        }
        Ok(matched.map(|position| &self.accounts[position]))
    }

    fn upsert(&mut self, id: &str, saved_hash: String, credential_hash: Option<String>) {
        let position = *self
            .positions
            .entry(id.to_owned())
            .or_insert(self.accounts.len());
        let account = IndexedAccount {
            id: id.to_owned(),
            saved_hash,
            credential_hash,
        };
        if let Some(previous) = self.accounts.get(position) {
            self.matches.saved.remove(&previous.saved_hash, position);
            if let Some(matches) = &mut self.matches.credentials
                && let Some(hash) = &previous.credential_hash
            {
                matches.remove(hash, position);
            }
        }
        self.matches.saved.insert(&account.saved_hash, position);
        if let Some(matches) = &mut self.matches.credentials
            && let Some(hash) = &account.credential_hash
        {
            matches.insert(hash, position);
        }
        if position == self.accounts.len() {
            self.accounts.push(account);
        } else {
            self.accounts[position] = account;
        }
    }
}

#[cfg(test)]
mod tests;
