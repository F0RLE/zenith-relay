use super::super::*;
use zenith_relay_core::accounts::TokenPersistenceAdapter;

pub(in crate::local_pool) async fn prepare_account_request_authorization(
    state: &DesktopState,
    account_id: &str,
) -> LocalResult<PreparedAccountAuthorization> {
    let (scope, mut stored) = AccountUse::open(state, account_id, AccountAction::Prepare)?;
    if !stored.is_agent_identity() {
        return PreparedAccountAuthorization::from_tokens(
            quota::prepare_for_action(state, &scope, stored).await?,
        );
    }
    stored = match ensure_local_agent_identity_task(state, account_id, stored.clone(), None).await {
        Ok(stored) => stored,
        Err(_) if stored.has_oauth() => {
            scope.check(state, &stored)?;
            return PreparedAccountAuthorization::from_tokens(
                quota::prepare_for_action(state, &scope, stored).await?,
            );
        }
        Err(error) => return Err(error),
    };
    scope.check(state, &stored)?;
    let provider_account_id = stored
        .provider_account_id()
        .map(str::to_string)
        .ok_or_else(|| {
            LocalPoolError::new(
                ErrorCode::InvalidState,
                "account credentials do not contain a provider account id",
            )
        })?;
    let gateway = state.store()?.gateway().clone();
    let proxy = effective_proxy_config(&gateway, &stored)
        .map_err(|error| LocalPoolError::new(ErrorCode::GatewayUnavailable, error.message))?;
    let (subscription_authorization, token_revision) = if stored.has_oauth() {
        let oauth = quota::prepare_for_action(state, &scope, stored.clone()).await?;
        (
            Some(
                bearer_authorization(oauth.tokens().access_token()).map_err(|_| {
                    LocalPoolError::new(ErrorCode::InvalidState, "account token is invalid")
                })?,
            ),
            Some(oauth.token_revision),
        )
    } else {
        (None, None)
    };
    scope.check(state, &stored)?;
    Ok(PreparedAccountAuthorization {
        oauth_client_kind: stored.oauth_client_kind(),
        authorization: stored
            .authorization(current_time_ms())
            .map_err(credential_local_error)?,
        subscription_authorization,
        tokens: None,
        token_revision,
        agent_task_id: stored
            .agent_identity()
            .and_then(AgentIdentityCredential::task_id)
            .map(str::to_string),
        provider_account_id,
        proxy,
    })
}

pub(in crate::local_pool::accounts) async fn ensure_local_agent_identity_task(
    state: &DesktopState,
    account_id: &str,
    stored: StoredCodexCredentials,
    expected_task_id: Option<&str>,
) -> LocalResult<StoredCodexCredentials> {
    let (scope, current) = AccountUse::open(state, account_id, AccountAction::Prepare)?;
    if !current.matches_snapshot(&stored) {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "agent identity changed",
        ));
    }
    let agent = stored.agent_identity().ok_or_else(|| {
        LocalPoolError::new(
            ErrorCode::InvalidState,
            "Agent Identity credential is missing",
        )
    })?;
    if agent.task_id().is_some()
        && expected_task_id.is_none_or(|expected| agent.task_id() != Some(expected))
    {
        return Ok(stored);
    }
    let gateway = state.store()?.gateway().clone();
    let proxy = effective_proxy_config(&gateway, &stored)
        .map_err(|error| LocalPoolError::new(ErrorCode::GatewayUnavailable, error.message))?;
    let builder = reqwest::Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(30))
        .user_agent("Zenith Relay");
    let client = match proxy.as_ref() {
        Some(proxy) => proxy.apply(builder),
        None => builder,
    }
    .build()
    .map_err(|_| LocalPoolError::new(ErrorCode::InvalidState, "task client is unavailable"))?;
    let new_task_id = agent.register_task(&client).await.map_err(|error| {
        LocalPoolError::new(
            ErrorCode::GatewayUnavailable,
            format!("failed to register Agent Identity task: {error}"),
        )
    })?;
    scope.check(state, &stored)?;
    let persistence = credential_persistence(
        CredentialStore::from_backend(NativeSecretBackend),
        state.account_metadata_sink(),
        state.transient_root(),
    );
    persistence
        .persist_agent_task_id_for_identity(account_id, agent, &new_task_id)
        .await
        .map_err(|error| LocalPoolError::new(ErrorCode::Io, error.code))?;
    scope.reload(state)
}

#[cfg(test)]
pub(in crate::local_pool::accounts) fn quota_refresh_was_unauthorized(
    result: &std::result::Result<QuotaRefreshOutcome, tokio::time::error::Elapsed>,
) -> bool {
    matches!(
        result,
        Ok(QuotaRefreshOutcome::Failed { failure, .. })
            if failure.http_status() == Some(401)
    )
}

#[cfg(test)]
pub(in crate::local_pool::accounts) fn model_discovery_was_unauthorized(
    result: &Option<std::result::Result<Vec<String>, ModelDiscoveryFailure>>,
) -> bool {
    matches!(
        result,
        Some(Err(ModelDiscoveryFailure {
            code: ModelDiscoveryFailureCode::Unauthorized,
            ..
        }))
    )
}

pub(in crate::local_pool::accounts) async fn recover_account_authorization(
    state: &DesktopState,
    account_id: &str,
    rejected: &PreparedAccountAuthorization,
    now_ms: u64,
) -> LocalResult<PreparedAccountCredentials> {
    let revision = rejected.token_revision.as_ref().ok_or_else(|| {
        LocalPoolError::invalid_state("rejected token authorization revision is missing")
    })?;
    let (scope, current) = AccountUse::open(state, account_id, AccountAction::Prepare)?;
    if current.oauth_client_kind() != rejected.oauth_client_kind
        || current.provider_account_id() != Some(&rejected.provider_account_id)
    {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "account authorization changed",
        ));
    }
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let persistence = credential_persistence(
        credentials,
        state.account_metadata_sink(),
        state.transient_root(),
    );
    state
        .token_authority()
        .invalidate_access_revision_and_persist(account_id, revision, now_ms, &persistence)
        .await
        .map_err(|error| {
            LocalPoolError::new(
                ErrorCode::InvalidState,
                format!("failed to invalidate rejected account access: {error}"),
            )
        })?;
    let grant = scope.reload(state)?;
    quota::prepare_for_action(state, &scope, grant).await
}

pub(in crate::local_pool::accounts) async fn mark_access_only_reauthentication(
    state: &DesktopState,
    account_id: &str,
    rejected_tokens: &TokenSet,
) -> LocalResult<()> {
    let credentials = CredentialStore::from_backend(NativeSecretBackend);
    let stored_credentials = credentials
        .require(account_id)
        .map_err(credential_local_error)?;
    if stored_credentials
        .to_token_set()
        .map_err(credential_local_error)?
        != *rejected_tokens
    {
        return Ok(());
    }
    persist_authorization_failure(
        state,
        account_id,
        rejected_tokens,
        ReauthReason::AccessTokenExpired,
        "access_token_expired",
    )
    .await
}
