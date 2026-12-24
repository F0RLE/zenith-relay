use crate::local_pool::{
    accounts::credentials::{CredentialError, CredentialStore, StoredCodexCredentials},
    models::LocalAccountRecord,
    state::DesktopState,
};
use zenith_relay_core::accounts::SecretBackend;

pub(in crate::local_pool) struct AccountWriteRollback<'a> {
    pub previous_credentials: Option<&'a StoredCodexCredentials>,
    pub previous_record: Option<&'a LocalAccountRecord>,
    pub attempted_credentials: &'a StoredCodexCredentials,
    pub attempted_record: &'a LocalAccountRecord,
}

pub(in crate::local_pool) enum AccountRecordCommit {
    Committed,
    PossiblyPartial,
}

#[derive(Debug)]
pub(in crate::local_pool) enum AccountRollbackError {
    CredentialRead(CredentialError),
    RecoveryRequired(&'static str),
}

impl AccountWriteRollback<'_> {
    /// The caller serializes credential changes for this account.
    pub(in crate::local_pool) fn restore_if_current(
        &self,
        state: &DesktopState,
        credentials: &CredentialStore<impl SecretBackend>,
        commit: AccountRecordCommit,
    ) -> Result<bool, AccountRollbackError> {
        use AccountRollbackError::RecoveryRequired;
        let account_id = self.attempted_credentials.local_account_id();
        if self.attempted_record.account.id != account_id
            || self
                .previous_record
                .is_some_and(|record| record.account.id != account_id)
        {
            return Err(RecoveryRequired("account rollback identity does not match"));
        }
        let mut store = state
            .store()
            .map_err(|_| RecoveryRequired("failed to read account state during rollback"))?;
        let saved = store.account(account_id);
        let restore_record =
            saved.is_some_and(|record| record.matches_rollback_snapshot(self.attempted_record));
        let record_is_previous = matches!(commit, AccountRecordCommit::PossiblyPartial)
            && match (saved, self.previous_record) {
                (Some(saved), Some(previous)) => saved.matches_rollback_snapshot(previous),
                (None, None) => true,
                _ => false,
            };
        if !restore_record && !record_is_previous {
            return Ok(false);
        }
        if !restore_credentials_if_current(
            credentials,
            account_id,
            Some(self.attempted_credentials),
            self.previous_credentials,
        )? {
            return Ok(false);
        }
        if !restore_record {
            return Ok(true);
        }
        if matches!(
            store.restore_account_if_current(self.previous_record, self.attempted_record),
            Ok(true)
        ) {
            return Ok(true);
        }
        // The failed row write leaves the attempted record in place. Put its
        // credentials back only while the restored snapshot still owns them.
        if !restore_credentials_if_current(
            credentials,
            account_id,
            self.previous_credentials,
            Some(self.attempted_credentials),
        )
        .map_err(|_| RecoveryRequired("failed to compensate account credential rollback"))?
        {
            return Err(RecoveryRequired(
                "failed to restore account record; credentials changed during recovery",
            ));
        }
        Err(RecoveryRequired("failed to restore account record"))
    }
}

/// Compare and restore under the caller's per-account credential guard.
pub(in crate::local_pool) fn restore_credentials_if_current(
    credentials: &CredentialStore<impl SecretBackend>,
    account_id: &str,
    expected: Option<&StoredCodexCredentials>,
    replacement: Option<&StoredCodexCredentials>,
) -> Result<bool, AccountRollbackError> {
    use AccountRollbackError::{CredentialRead, RecoveryRequired};
    let saved = credentials.load(account_id).map_err(CredentialRead)?;
    if !StoredCodexCredentials::snapshots_match(saved.as_ref(), expected) {
        return Ok(false);
    }
    match replacement {
        Some(replacement) if replacement.local_account_id() == account_id => {
            credentials.save(replacement)
        }
        Some(_) => return Err(RecoveryRequired("account rollback identity does not match")),
        None => credentials.delete(account_id),
    }
    .map_err(|_| RecoveryRequired("failed to restore previous account credentials"))?;
    Ok(true)
}

#[cfg(test)]
mod tests;
