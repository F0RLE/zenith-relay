use super::{
    LocalPoolStore, STATE_ACCOUNT_TRASH, STATE_ACCOUNTS, STATE_AUTOMATIONS,
    STATE_REFRESH_REVISIONS, serialize_state, telemetry_db::TelemetryDb,
};
use crate::local_pool::{
    error::{ErrorCode, LocalPoolError, Result},
    models::{AutomationRecords, LocalAccountRecord, MAX_LOCAL_ACCOUNTS, TrashedLocalAccount},
};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

pub(super) fn initialize_trash_ids(
    database: &TelemetryDb,
    trash: &mut [TrashedLocalAccount],
) -> Result<()> {
    let mut changed = false;
    let mut seen = BTreeSet::new();
    for entry in trash.iter_mut() {
        if entry.trash_id.is_empty() {
            entry.trash_id = Uuid::new_v4().to_string();
            changed = true;
        }
        if !seen.insert(entry.trash_id.as_str()) {
            return Err(LocalPoolError::new(
                ErrorCode::RecoveryRequired,
                "local database contains duplicate trash entry ids",
            ));
        }
    }
    if changed {
        database.replace_state_json(&[(STATE_ACCOUNT_TRASH, serialize_state(&trash)?)])?;
    }
    Ok(())
}

pub(super) fn validate_inventory(
    accounts: &[LocalAccountRecord],
    trash: &[TrashedLocalAccount],
) -> Result<()> {
    let mut account_ids = BTreeSet::new();
    if accounts
        .iter()
        .map(|account| &account.account.id)
        .chain(trash.iter().map(|entry| &entry.record.account.id))
        .any(|account_id| !account_ids.insert(account_id))
        || accounts.iter().any(|account| {
            trash.iter().any(|entry| {
                entry.record.account.identity.identity_hash
                    == account.account.identity.identity_hash
            })
        })
    {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "account already exists in the inventory or trash; restore it before importing",
        ));
    }
    Ok(())
}

impl LocalPoolStore {
    pub fn account_trash(&self) -> &[TrashedLocalAccount] {
        &self.account_trash
    }

    pub fn resolve_trashed_accounts(
        &self,
        trash_ids: &[String],
    ) -> Result<Vec<&TrashedLocalAccount>> {
        if trash_ids.is_empty() {
            return Err(LocalPoolError::invalid_state("trash selection is empty"));
        }
        let mut entries = self
            .account_trash
            .iter()
            .map(|entry| (entry.trash_id.as_str(), entry))
            .collect::<HashMap<_, _>>();
        trash_ids
            .iter()
            .map(|id| {
                entries.remove(id.as_str()).ok_or_else(|| {
                    LocalPoolError::new(ErrorCode::Conflict, "account trash selection changed")
                })
            })
            .collect()
    }

    pub fn trash_accounts(
        &mut self,
        account_ids: &[String],
        automations: AutomationRecords,
        trashed_at_ms: u64,
    ) -> Result<()> {
        let mut trash = self.account_trash.clone();
        for account_id in account_ids {
            let record = self
                .account(account_id)
                .cloned()
                .ok_or_else(account_not_found)?;
            trash.push(TrashedLocalAccount {
                trash_id: Uuid::new_v4().to_string(),
                record,
                trashed_at_ms,
            });
        }
        let accounts = self
            .accounts
            .iter()
            .filter(|account| !account_ids.contains(&account.account.id))
            .cloned()
            .collect();
        self.replace_account_inventory(accounts, trash, automations, &[])
    }

    pub fn restore_trashed_accounts(&mut self, trash_ids: &[String]) -> Result<()> {
        let entries = self.resolve_trashed_accounts(trash_ids)?;
        let mut accounts = self.accounts.clone();
        for entry in entries {
            let mut record = entry.record.clone();
            // Restoring inventory must not start requests, monitoring or wake tasks.
            record.account.enabled = false;
            record.account.in_pool = false;
            record.image_pool_enabled = false;
            record.account.draining = false;
            accounts.push(record);
        }
        let trash = self
            .account_trash
            .iter()
            .filter(|entry| !trash_ids.contains(&entry.trash_id))
            .cloned()
            .collect();
        self.replace_account_inventory(accounts, trash, self.automations.clone(), &[])
    }

    pub fn purge_trashed_accounts(&mut self, trash_ids: &[String]) -> Result<()> {
        let account_ids = self
            .resolve_trashed_accounts(trash_ids)?
            .into_iter()
            .map(|entry| entry.record.account.id.clone())
            .collect::<Vec<_>>();
        let trash = self
            .account_trash
            .iter()
            .filter(|entry| !trash_ids.contains(&entry.trash_id))
            .cloned()
            .collect();
        self.replace_account_inventory(
            self.accounts.clone(),
            trash,
            self.automations.clone(),
            &account_ids,
        )
    }

    fn replace_account_inventory(
        &mut self,
        accounts: Vec<LocalAccountRecord>,
        trash: Vec<TrashedLocalAccount>,
        automations: AutomationRecords,
        permanently_deleted_ids: &[String],
    ) -> Result<()> {
        validate_inventory(&accounts, &trash)?;
        if let Some(job) = &self.account_move {
            job.validate_inventory(&accounts)?;
        }
        if accounts.len() > MAX_LOCAL_ACCOUNTS {
            return Err(LocalPoolError::new(
                ErrorCode::InvalidState,
                "local account limit exceeded",
            ));
        }
        let revisions = self
            .refresh_revisions
            .with_accounts(&self.accounts, &accounts)?;
        let mut gateway = self.gateway.clone();
        if accounts.len() < self.accounts.len() {
            gateway.retain_account_routes(&accounts);
        }
        gateway.sync_account_cards(&accounts, &trash, &self.gateway.account_routes);
        let entries = [
            (super::STATE_GATEWAY, serialize_state(&gateway)?),
            (STATE_ACCOUNTS, serialize_state(&accounts)?),
            (STATE_ACCOUNT_TRASH, serialize_state(&trash)?),
            (STATE_AUTOMATIONS, serialize_state(&automations)?),
            (STATE_REFRESH_REVISIONS, serialize_state(&revisions)?),
        ];
        if permanently_deleted_ids.is_empty() {
            self.database.replace_state_json(&entries)?;
        } else {
            self.database
                .replace_state_json_and_delete_accounts_data(&entries, permanently_deleted_ids)?;
        }
        self.accounts = accounts;
        self.gateway = gateway;
        self.account_trash = trash;
        self.automations = automations;
        self.refresh_revisions = revisions;
        self.notify_refresh_changed();
        Ok(())
    }
}

fn account_not_found() -> LocalPoolError {
    LocalPoolError::new(ErrorCode::NotFound, "account not found")
}
