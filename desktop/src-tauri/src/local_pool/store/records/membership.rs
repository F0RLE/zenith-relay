use super::{LocalPoolStore, RecordUpdate};
use crate::local_pool::{
    accounts::records::AccountPoolMembership,
    error::Result,
    models::{AutomationRecords, LocalAccountRecord, LocalGatewayKeyRecord},
};
use std::collections::BTreeMap;

#[derive(Default)]
pub(in crate::local_pool) struct PoolMembershipPatch {
    pub accounts: BTreeMap<String, AccountPoolMembership>,
    pub sources: BTreeMap<String, bool>,
}

impl LocalPoolStore {
    /// Setup edits are serialized; usage can still update records during runtime publication.
    pub(in crate::local_pool) fn write_pool_membership(
        &mut self,
        patch: &PoolMembershipPatch,
    ) -> Result<()> {
        let accounts = (!patch.accounts.is_empty()).then(|| {
            let mut accounts = self.accounts.clone();
            for account in &mut accounts {
                if let Some(membership) = patch.accounts.get(&account.account.id) {
                    membership.apply_to(account);
                }
            }
            accounts
        });
        let sources = (!patch.sources.is_empty()).then(|| {
            let mut sources = self.sources.clone();
            for source in &mut sources {
                if let Some(in_pool) = patch.sources.get(&source.id) {
                    source.in_pool = *in_pool;
                }
            }
            sources
        });
        self.replace_inventory(RecordUpdate {
            sources,
            accounts,
            ..Default::default()
        })
    }

    pub fn upsert_key(&mut self, key: LocalGatewayKeyRecord) -> Result<()> {
        self.replace_inventory(RecordUpdate {
            keys: upserted_records(&self.keys, key, |key| &key.id),
            ..Default::default()
        })
    }

    pub fn upsert_account(&mut self, account: LocalAccountRecord) -> Result<()> {
        self.replace_inventory(RecordUpdate {
            accounts: upserted_records(&self.accounts, account, |account| &account.account.id),
            ..Default::default()
        })
    }

    /// Restores one account only when its current record still belongs to the
    /// transaction that is being rolled back. This avoids a failed runtime
    /// rebuild replacing the entire account snapshot and erasing a concurrent
    /// login, quota observation, or edit of another account.
    ///
    /// A client-login watchdog observation is presentation-only, so preserve a
    /// newer observation while restoring the transaction's previous record.
    pub fn restore_account_if_current(
        &mut self,
        previous_account: Option<&LocalAccountRecord>,
        attempted_account: &LocalAccountRecord,
    ) -> Result<bool> {
        let Some(stored_account) = self
            .account(&attempted_account.account.id)
            .filter(|account| account.matches_rollback_snapshot(attempted_account))
        else {
            return Ok(false);
        };
        if let Some(previous_account) = previous_account {
            let mut restored_account = previous_account.clone();
            restored_account
                .client_auth_status
                .clone_from(&stored_account.client_auth_status);
            restored_account.last_client_login_redirect_at_ms =
                stored_account.last_client_login_redirect_at_ms;
            self.upsert_account(restored_account)?;
        } else {
            self.delete_accounts_state(std::slice::from_ref(&attempted_account.account.id), None)?;
        }
        Ok(true)
    }

    /// Persists a Team breaker fan-out without synthesizing a usage event.
    /// This updates only the listed local accounts and keeps telemetry intact.
    pub fn block_accounts_for_team(&mut self, account_ids: &[String]) -> Result<bool> {
        let mut updated_accounts = None;
        for (index, account) in self.accounts.iter().enumerate() {
            if account_ids
                .iter()
                .any(|account_id| account_id == &account.account.id)
                && (account.account.health
                    != zenith_relay_core::accounts::AccountHealthState::Blocked
                    || account.account.last_error_code.as_deref() != Some("deactivated_workspace"))
            {
                let account =
                    &mut updated_accounts.get_or_insert_with(|| self.accounts.clone())[index];
                account.account.health = zenith_relay_core::accounts::AccountHealthState::Blocked;
                account.account.last_error_code = Some("deactivated_workspace".to_string());
            }
        }
        let Some(accounts) = updated_accounts else {
            return Ok(false);
        };
        self.replace_accounts(accounts)?;
        Ok(true)
    }

    pub fn delete_accounts_state(
        &mut self,
        account_ids: &[String],
        automations: Option<AutomationRecords>,
    ) -> Result<()> {
        let accounts = self
            .accounts()
            .iter()
            .filter(|account| !account_ids.contains(&account.account.id))
            .cloned()
            .collect();
        self.replace_inventory(RecordUpdate {
            accounts: Some(accounts),
            automations,
            deleted_account_ids: account_ids,
            ..Default::default()
        })
    }
}

fn upserted_records<T: Clone + PartialEq>(
    records: &[T],
    record: T,
    id_of: impl Fn(&T) -> &str,
) -> Option<Vec<T>> {
    let id = id_of(&record);
    let position = records.iter().position(|current| id_of(current) == id);
    if position.is_some_and(|index| records[index] == record) {
        return None;
    }
    let mut updated = records.to_vec();
    if let Some(index) = position {
        updated[index] = record;
    } else {
        updated.push(record);
    }
    Some(updated)
}
