use super::super::*;

pub(in crate::local_pool::accounts) fn is_credential_refresh_error_code(code: &str) -> bool {
    matches!(
        code,
        error_codes::INVALID_GRANT
            | error_codes::REFRESH_TOKEN_MISSING
            | error_codes::REFRESH_TOKEN_EXPIRED
            | error_codes::REFRESH_TOKEN_INVALIDATED
            | error_codes::TOKEN_INVALIDATED
    ) || code.starts_with("auth_")
}

pub(in crate::local_pool::accounts) async fn persist_authorization_failure(
    state: &DesktopState,
    account_id: &str,
    tokens: &TokenSet,
    reason: ReauthReason,
    code: &str,
) -> LocalResult<()> {
    let auth_state = AccountAuthState::RequiresReauth(reason);
    // Persist only the rejected generation; a later login or terminal failure wins.
    let Some(account) =
        persist_authorization_failure_record(state, account_id, tokens, auth_state, code)?
    else {
        return Ok(());
    };
    crate::local_pool::accounts::authority::diagnostics::record_auth_change(
        account_id,
        account.oauth_client_kind,
        account.account.token_generation,
        auth_state,
    );
    if !sync_account_state_if_running(state, &account.account.id).await {
        return Err(crate::local_pool::runtime::fail_closed(
            state,
            "authorization failure could not update the running account policy".to_string(),
        )
        .await);
    }

    // This conditional registration comes after the durable state update so
    // a later store/runtime error cannot leave an in-memory reauth state that
    // was never recorded. It also refuses to replace a newer automatic or
    // desktop credential generation.
    let authority = state.token_authority();
    let applied = match authority
        .register_if_not_stale(account_id, tokens.clone(), auth_state)
        .await
    {
        Ok(applied) => applied,
        Err(error) => {
            return Err(crate::local_pool::runtime::fail_closed(
                state,
                format!("failed to update credential state: {error}"),
            )
            .await);
        }
    };
    if applied {
        return Ok(());
    }

    let Some(authorization) = authority.authorization_snapshot(account_id).await else {
        return Err(crate::local_pool::runtime::fail_closed(
            state,
            "newer account authorization disappeared".to_string(),
        )
        .await);
    };
    let reconciled = match reconcile_authorization_failure_record(
        state,
        account_id,
        tokens,
        &authorization,
        auth_state,
        code,
    ) {
        Ok(reconciled) => reconciled,
        Err(_) => {
            return Err(crate::local_pool::runtime::fail_closed(
                state,
                "newer credential state could not be persisted".to_string(),
            )
            .await);
        }
    };
    if let Some(account) = reconciled
        && !sync_account_state_if_running(state, &account.account.id).await
    {
        return Err(crate::local_pool::runtime::fail_closed(
            state,
            "newer credential state could not update the running account policy".to_string(),
        )
        .await);
    }
    Ok(())
}

fn persist_authorization_failure_record(
    state: &DesktopState,
    account_id: &str,
    expected_tokens: &TokenSet,
    auth_state: AccountAuthState,
    code: &str,
) -> LocalResult<Option<LocalAccountRecord>> {
    let (mut store, mut account) = super::super::load_stored_account(state, account_id)?;
    if account.account.token_version() > expected_tokens.version()
        || account.account.auth_state.requires_fresh_login()
    {
        return Ok(None);
    }
    account.account.auth_state = auth_state;
    account.account.last_error_code = Some(code.to_string());
    store.upsert_account(account.clone())?;
    Ok(Some(account))
}

fn reconcile_authorization_failure_record(
    state: &DesktopState,
    account_id: &str,
    failed_tokens: &TokenSet,
    authorization: &AccountAuthorizationSnapshot,
    failed_auth_state: AccountAuthState,
    failure_code: &str,
) -> LocalResult<Option<LocalAccountRecord>> {
    let (mut store, mut account) = super::super::load_stored_account(state, account_id)?;
    // Do not overwrite a later persisted observer/refresh result. The check
    // covers both components of the token version because an external client
    // can rotate a generation without changing its access-token expiry.
    if account.account.token_version() > failed_tokens.version()
        || account.account.auth_state != failed_auth_state
        || account.account.last_error_code.as_deref() != Some(failure_code)
    {
        return Ok(None);
    }
    account.account.apply_authorization_snapshot(authorization);
    if authorization.auth_state == AccountAuthState::Active {
        account.account.last_error_code = None;
    }
    store.upsert_account(account.clone())?;
    Ok(Some(account))
}
