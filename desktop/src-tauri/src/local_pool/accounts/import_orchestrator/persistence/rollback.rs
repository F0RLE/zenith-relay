use super::super::{ImportItemError, ItemResult, credential_item_error};
use super::ImportedAccountCommit;
use crate::local_pool::accounts::{
    NativeSecretBackend,
    authority::ProcessAccountLocks,
    credentials::{CredentialStore, StoredCodexCredentials},
    mutations::rollback::{AccountRecordCommit, AccountRollbackError, AccountWriteRollback},
};
use crate::local_pool::models::LocalAccountRecord;
use crate::local_pool::runtime::restart_or_rollback;
use crate::local_pool::state::DesktopState;
use zenith_relay_core::accounts::{AccountAuthState, TokenSet};

pub(super) async fn rollback_after_authority_failure(
    state: &DesktopState,
    credential_store: &CredentialStore<NativeSecretBackend>,
    locks: &ProcessAccountLocks,
    commit: &ImportedAccountCommit,
) -> ItemResult<()> {
    let guard = locks.acquire(&commit.account_id).await.map_err(|_| {
        ImportItemError::recovery(
            "account credentials changed before the failed import could be restored",
        )
    })?;
    let restored = restore_import_durable_state_if_current(credential_store, state, commit)?;
    drop(guard);
    if restored {
        restore_import_authority_if_current(state, commit).await?;
    }
    // The successful first restart may already be serving the attempted
    // account. Rebuild the current durable state, but never use a bulk
    // snapshot rollback here: another account can legitimately change while
    // this import waits for TokenAuthority.
    if commit.runtime_sync_required {
        restart_or_rollback(state, || Ok(())).await.map_err(|_| {
            ImportItemError::recovery("failed to restore gateway after account registration error")
        })?;
    }
    Ok(())
}

pub(super) fn restore_import_durable_state_if_current(
    credential_store: &CredentialStore<NativeSecretBackend>,
    state: &DesktopState,
    commit: &ImportedAccountCommit,
) -> ItemResult<bool> {
    AccountWriteRollback {
        previous_credentials: commit.previous_credentials.as_ref(),
        previous_record: commit.previous_account.as_ref(),
        attempted_credentials: &commit.attempted_credentials,
        attempted_record: &commit.attempted_account,
    }
    .restore_if_current(state, credential_store, AccountRecordCommit::Committed)
    .map_err(account_rollback_item_error)
}

pub(super) fn account_rollback_item_error(error: AccountRollbackError) -> ImportItemError {
    match error {
        AccountRollbackError::CredentialRead(error) => credential_item_error(error),
        AccountRollbackError::RecoveryRequired(message) => ImportItemError::recovery(message),
    }
}

async fn restore_import_authority_if_current(
    state: &DesktopState,
    commit: &ImportedAccountCommit,
) -> ItemResult<()> {
    if !commit.attempted_credentials.has_oauth() {
        return Ok(());
    }
    let attempted_tokens = commit
        .attempted_credentials
        .to_token_set()
        .map_err(credential_item_error)?;
    let authority = state.token_authority();
    match commit
        .previous_credentials
        .as_ref()
        .filter(|credentials| credentials.has_oauth())
    {
        Some(previous_credentials) => {
            let previous_tokens = previous_credentials
                .to_token_set()
                .map_err(credential_item_error)?;
            authority
                .replace_if_current(
                    &commit.account_id,
                    &attempted_tokens,
                    commit.attempted_account.account.auth_state,
                    previous_tokens,
                    commit
                        .previous_account
                        .as_ref()
                        .map_or(AccountAuthState::Unknown, |account| {
                            account.account.auth_state
                        }),
                )
                .await
                .map_err(|_| {
                    ImportItemError::recovery(
                        "failed to restore previous account token authority state",
                    )
                })?;
        }
        None => {
            authority
                .remove_if_current(
                    &commit.account_id,
                    &attempted_tokens,
                    commit.attempted_account.account.auth_state,
                )
                .await
                .map_err(|_| {
                    ImportItemError::recovery(
                        "failed to remove failed account token authority state",
                    )
                })?;
        }
    }
    Ok(())
}

pub(super) async fn reconcile_import_authority(
    state: &DesktopState,
    credential_store: &CredentialStore<NativeSecretBackend>,
    locks: &ProcessAccountLocks,
    commit: &ImportedAccountCommit,
    attempted_tokens: &TokenSet,
) -> ItemResult<()> {
    let authority = state.token_authority();
    let authoritative_tokens = authority.tokens(&commit.account_id).await.ok_or_else(|| {
        ImportItemError::recovery("newer account token state disappeared during import")
    })?;
    let authoritative_auth_state =
        authority
            .auth_state(&commit.account_id)
            .await
            .ok_or_else(|| {
                ImportItemError::recovery(
                    "newer account authentication state disappeared during import",
                )
            })?;
    if authoritative_tokens == *attempted_tokens
        && authoritative_auth_state == commit.attempted_account.account.auth_state
    {
        return Ok(());
    }
    // The import may have just put its older secret back after an in-memory
    // refresh already won the authority slot. Serialize the comparison and
    // replacement with refresh/OAuth persistence, but never await the
    // authority while holding this process lock: its persistence adapter takes
    // the same lock after its account mutex.
    let _guard = locks.acquire(&commit.account_id).await.map_err(|_| {
        ImportItemError::recovery(
            "newer account credentials could not acquire the persistence lock",
        )
    })?;
    let current_credentials = credential_store
        .load(&commit.account_id)
        .map_err(credential_item_error)?;
    let credential_matches_attempt = StoredCodexCredentials::snapshots_match(
        current_credentials.as_ref(),
        Some(&commit.attempted_credentials),
    );
    let credential_matches_authority = current_credentials
        .as_ref()
        .and_then(|credentials| credentials.to_token_set().ok())
        .is_some_and(|tokens| tokens == authoritative_tokens);
    if credential_matches_attempt {
        let stored_credentials = current_credentials.as_ref().ok_or_else(|| {
            ImportItemError::recovery(
                "attempted account credential disappeared during reconciliation",
            )
        })?;
        let updated = stored_credentials
            .with_token_set(&authoritative_tokens)
            .map_err(credential_item_error)?;
        credential_store
            .save(&updated)
            .map_err(credential_item_error)?;
    } else if !credential_matches_authority {
        // A separate credential transaction completed while the authority was
        // observed. Its durable secret is now the source of truth; do not
        // splice this import's metadata onto a different login.
        return Ok(());
    }
    let mut store = state
        .store()
        .map_err(|_| ImportItemError::recovery("failed to reconcile newer account state"))?;
    let mut account = store.account(&commit.account_id).cloned().ok_or_else(|| {
        ImportItemError::recovery("imported account disappeared during reconciliation")
    })?;
    if !import_token_state_matches(&account, &commit.attempted_account) {
        return Ok(());
    }
    account.account.token_generation = authoritative_tokens.generation();
    account.account.token_updated_at_ms = Some(authoritative_tokens.issued_at_ms());
    account.account.auth_state = authoritative_auth_state;
    store
        .upsert_account(account)
        .map_err(|_| ImportItemError::recovery("failed to persist newer account token state"))
}

fn import_token_state_matches(
    stored_account: &LocalAccountRecord,
    attempted: &LocalAccountRecord,
) -> bool {
    stored_account.account.source_id == attempted.account.source_id
        && stored_account.account.token_generation == attempted.account.token_generation
        && stored_account.account.token_updated_at_ms == attempted.account.token_updated_at_ms
        && stored_account.account.auth_state == attempted.account.auth_state
}
