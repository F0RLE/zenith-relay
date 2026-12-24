use super::*;
use zenith_relay_core::providers::chatgpt::connector::import::imported_identity;

/// Hints can reject a conflicting renewal, never select a different login.
pub(super) fn check_gateway_login(grant: &StoredCodexCredentials) -> LocalResult<()> {
    let identity = imported_identity(grant.id_token(), Some(grant.access_token()));
    if grant.id_token().is_none()
        || identity
            .account_id_hints
            .iter()
            .any(|hint| Some(hint.as_str()) != grant.provider_account_id())
        || identity
            .provider_user_id
            .as_deref()
            .zip(grant.provider_user_id())
            .is_some_and(|(actual, expected)| actual != expected)
    {
        return Err(
            LocalPoolError::invalid_state("Missing or inconsistent Codex login").with_diagnostic(
                crate::local_pool::error::ErrorDiagnostics {
                    reason: Some("codex_login_missing".into()),
                    ..Default::default()
                },
            ),
        );
    }
    Ok(())
}

#[test]
fn gateway_login_rejects_missing_identity_or_another_account_after_renewal() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let check = |identity: Option<(&str, &str)>| {
        let id = identity.map(|(account, user)| {
            let claims = serde_json::json!({"https://api.openai.com/auth": {
                "chatgpt_account_id": account, "chatgpt_user_id": user
            }});
            format!("a.{}.b", URL_SAFE_NO_PAD.encode(claims.to_string()))
        });
        let grant = StoredCodexCredentials::new(
            "fixture",
            "access".into(),
            Some("renewed".into()),
            id,
            None,
            10,
            2,
            None,
            Some("workspace".into()),
            Some("user".into()),
            None,
            None,
            false,
        )
        .unwrap();
        check_gateway_login(&grant)
    };
    assert!(check(Some(("workspace", "user"))).is_ok());
    for identity in [None, Some(("other", "user")), Some(("workspace", "other"))] {
        let failure = check(identity).unwrap_err();
        assert_eq!(
            failure.diagnostic.unwrap().reason.as_deref(),
            Some("codex_login_missing")
        );
    }
}

pub(crate) async fn sync_managed_account_profile(
    state: &DesktopState,
    account_id: &str,
) -> LocalResult<bool> {
    // An old binding can be present during a restore even when the method
    // was disabled at startup. Never import it as a new authorization.
    if state
        .store()?
        .account(account_id)
        .is_none_or(|account| account.recovery.is_some() || !account.sign_in_enabled())
    {
        return Ok(false);
    }
    let scope = match AccountUse::open(state, account_id, AccountAction::NativeProfile) {
        Ok((scope, _)) => scope,
        Err(error) if matches!(error.code, ErrorCode::Conflict | ErrorCode::InvalidState) => {
            return Ok(false);
        }
        Err(error) => return Err(error),
    };
    sync_for_scope(state, &scope).await
}

pub(super) async fn sync_for_scope(state: &DesktopState, scope: &AccountUse) -> LocalResult<bool> {
    let account_id = scope.id();
    // Desktop login, explicit refresh, and automatic refresh all rotate the
    // same credential set. Serialize the credential snapshot and persistence
    // with the automatic refresh adapter's cross-process lock.
    let locks =
        ProcessAccountLocks::with_config(state.transient_root(), MANAGED_PROFILE_OBSERVATION_LOCK)
            .map_err(|_| {
                LocalPoolError::new(
                    ErrorCode::InvalidState,
                    "managed ChatGPT profile lock is unavailable",
                )
            })?;
    let profile_sync_guard = match locks.acquire(account_id).await {
        Ok(guard) => guard,
        // Automatic refresh already owns the credential snapshot. Use its
        // authority state instead of failing a caller just because the
        // optional desktop-profile observation must wait.
        Err(ProcessLockError::Timeout) => return Ok(false),
        Err(_) => {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "managed ChatGPT profile lock is unavailable",
            ));
        }
    };
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let stored = scope.reload(state)?;
    let provider_account_id = stored
        .provider_account_id()
        .map(str::to_string)
        .ok_or_else(|| {
            LocalPoolError::new(
                ErrorCode::InvalidState,
                "account credentials do not contain a provider account id",
            )
        })?;
    let stored_tokens = stored.to_token_set().map_err(credential_local_error)?;
    let now_ms = current_time_ms();
    let Some(update) = codex::managed_account_token_update(
        &crate::platform::default_codex_home(),
        &state.profile_backup_root(),
        account_id,
        &stored_tokens,
        &provider_account_id,
    )?
    else {
        return Ok(false);
    };
    // The desktop auth file may omit id_token in a partial rotation. Keep the
    // previously verified ID token rather than clearing the local binding.
    let id_token = update
        .id_token
        .or_else(|| stored.id_token().map(str::to_string));
    let identity = imported_identity(id_token.as_deref(), Some(&update.access_token));
    if identity
        .provider_account_id()
        .is_some_and(|refreshed_account_id| refreshed_account_id != provider_account_id)
    {
        return Err(LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            "managed ChatGPT profile token belongs to another account",
        ));
    }
    let tokens = TokenSet::new(
        update.access_token,
        Some(update.refresh_token),
        id_token,
        identity.access_expires_at_ms,
        now_ms,
        stored.generation().saturating_add(1),
    )
    .map_err(|_| {
        LocalPoolError::new(
            ErrorCode::InvalidState,
            "managed ChatGPT profile tokens are invalid",
        )
    })?;
    let updated = stored
        .with_token_set(&tokens)
        .map_err(credential_local_error)?;
    let account_write = {
        scope.check(state, &stored)?;
        let (mut store, mut account) = super::load_stored_account(state, account_id)?;
        store.ensure_account_refresh_current(&scope.fence)?;
        account.authorize_grant(&stored, AccountAction::NativeProfile)?;
        if account.account.token_version() > tokens.version() {
            return Ok(false);
        }
        credentials.save(&updated).map_err(credential_local_error)?;
        account.account.set_token_version(tokens.version());
        account.account.auth_state = AccountAuthState::Active;
        store.upsert_account(account)
    };
    if account_write.is_err() {
        drop(profile_sync_guard);
        return Err(crate::local_pool::runtime::fail_closed(
            state,
            "managed ChatGPT token synchronization could not persist account state".to_string(),
        )
        .await);
    }
    // TokenAuthority holds its own account mutex while its refresh adapter
    // waits on this process lock. Release the process lock before touching the
    // authority to keep the global lock order acyclic. A conditional register
    // prevents a just-finished automatic refresh from being rolled back.
    drop(profile_sync_guard);
    scope.check(state, &updated)?;
    let authorization = super::register_and_read_authorization(
        state,
        account_id,
        tokens.clone(),
        AccountAuthState::Active,
        "failed to register managed ChatGPT tokens",
        "managed ChatGPT authorization disappeared",
    )
    .await?;
    scope.check(state, &updated)?;
    project_registered_account(
        state,
        account_id,
        &tokens,
        &authorization,
        AccountProjectionErrors {
            persist: "newer managed ChatGPT state could not be persisted",
            missing: "managed ChatGPT account state disappeared",
            policy: "managed ChatGPT state could not update the running account policy",
        },
    )
    .await?;
    // Profile writes do not call TokenAuthority, so they can take the
    // cross-process lock after registration without forming a lock cycle.
    let _profile_sync_guard = match locks.acquire(account_id).await {
        Ok(guard) => guard,
        // The new durable tokens and authority state are already committed.
        // A concurrent automatic refresh will project its own generation when
        // it finishes, so defer this optional profile write rather than
        // turning a successful login observation into an operation failure.
        Err(ProcessLockError::Timeout) => return Ok(true),
        Err(_) => {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "managed ChatGPT profile lock is unavailable",
            ));
        }
    };
    scope.check_tokens(state, &authorization.tokens)?;
    super::credentials::sync_codex_profile_bindings(
        state,
        account_id,
        &authorization.tokens,
        &provider_account_id,
    )?;
    Ok(true)
}
