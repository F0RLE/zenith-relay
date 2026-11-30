use crate::local_pool::{
    accounts::credentials::StoredCodexCredentials,
    error::{ErrorCode, LocalPoolError, Result as LocalResult},
    models::LocalAccountRecord,
    state::DesktopState,
};
use zenith_relay_core::accounts::{AccountAuthState, TokenSet};

pub(in crate::local_pool::commands::oauth) fn current_accounts(
    state: &DesktopState,
) -> LocalResult<Vec<LocalAccountRecord>> {
    Ok(state.store()?.accounts().to_vec())
}

pub(in crate::local_pool::commands::oauth) fn next_completion_generation(
    account: Option<&LocalAccountRecord>,
    credentials: Option<&StoredCodexCredentials>,
) -> u64 {
    account
        .map(|account_record| account_record.account.token_generation)
        .into_iter()
        .chain(credentials.map(StoredCodexCredentials::generation))
        .max()
        .unwrap_or(0)
        .saturating_add(1)
}

pub(in crate::local_pool::commands::oauth) fn reconcile_completion_authority(
    state: &DesktopState,
    account_id: &str,
    attempted_account: &LocalAccountRecord,
    authoritative_tokens: &TokenSet,
    authoritative_auth_state: AccountAuthState,
) -> LocalResult<bool> {
    let mut store = state.store()?;
    let mut account_record = store
        .account(account_id)
        .cloned()
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "account not found"))?;
    if !account_record.matches_rollback_snapshot(attempted_account) {
        return Ok(false);
    }
    account_record.account.token_generation = authoritative_tokens.generation();
    account_record.account.token_updated_at_ms = Some(authoritative_tokens.issued_at_ms());
    account_record.account.auth_state = authoritative_auth_state;
    store.upsert_account(account_record)?;
    Ok(true)
}
