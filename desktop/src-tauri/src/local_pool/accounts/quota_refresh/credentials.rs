use super::*;

mod failure;

pub(in crate::local_pool::accounts) use failure::{
    is_credential_refresh_error_code, persist_authorization_failure,
};

pub(crate) fn sync_account_profile_bindings(
    state: &DesktopState,
    account_id: &str,
    tokens: &TokenSet,
    provider_account_id: &str,
) -> LocalResult<()> {
    let stored = CredentialStore::from_backend(NativeSecretBackend)
        .require(account_id)
        .map_err(credential_local_error)?;
    if !state.store()?.account(account_id).is_some_and(|account| {
        account
            .authorize_grant(&stored, AccountAction::NativeProfile)
            .is_ok()
    }) {
        return Ok(());
    }
    sync_codex_profile_bindings(state, account_id, tokens, provider_account_id)
}

pub(super) fn sync_codex_profile_bindings(
    state: &DesktopState,
    account_id: &str,
    tokens: &TokenSet,
    provider_account_id: &str,
) -> LocalResult<()> {
    let backup_root = state.profile_backup_root();
    codex::sync_account_bindings(&backup_root, account_id, tokens, provider_account_id)?;
    codex::sync_local_gateway_binding(
        &crate::platform::default_codex_home(),
        &backup_root,
        account_id,
        tokens,
        provider_account_id,
    )?;
    Ok(())
}

pub(in crate::local_pool::accounts) fn reconcile_registered_account_record(
    state: &DesktopState,
    account_id: &str,
    expected_tokens: &TokenSet,
    authorization: &AccountAuthorizationSnapshot,
) -> LocalResult<()> {
    let (mut store, mut account) = super::load_stored_account(state, account_id)?;
    if account.account.token_version() > expected_tokens.version()
        || account.account.auth_state != AccountAuthState::Active
    {
        return Ok(());
    }
    account.account.apply_authorization_snapshot(authorization);
    if authorization.auth_state == AccountAuthState::Active
        && account
            .account
            .last_error_code
            .as_deref()
            .is_some_and(is_credential_refresh_error_code)
    {
        account.account.last_error_code = None;
    }
    store.upsert_account(account)
}
