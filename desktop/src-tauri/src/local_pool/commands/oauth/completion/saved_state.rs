use crate::local_pool::{
    error::{ErrorCode, LocalPoolError, Result as LocalResult},
    models::LocalAccountRecord,
    state::DesktopState,
};
use zenith_relay_core::accounts::AccountAuthorizationSnapshot;

pub(in crate::local_pool::commands::oauth) fn current_accounts(
    state: &DesktopState,
) -> LocalResult<Vec<LocalAccountRecord>> {
    Ok(state.store()?.accounts().to_vec())
}

pub(in crate::local_pool::commands::oauth) fn reconcile_completion_authority(
    state: &DesktopState,
    account_id: &str,
    attempted_account: &LocalAccountRecord,
    authorization: &AccountAuthorizationSnapshot,
) -> LocalResult<bool> {
    let mut store = state.store()?;
    let mut account_record = store
        .account(account_id)
        .cloned()
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "account not found"))?;
    if !account_record.matches_rollback_snapshot(attempted_account) {
        return Ok(false);
    }
    account_record
        .account
        .apply_authorization_snapshot(authorization);
    store.upsert_account(account_record)?;
    Ok(true)
}
