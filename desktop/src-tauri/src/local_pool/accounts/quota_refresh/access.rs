use super::*;
use crate::local_pool::store::AccountRefreshFence;
use zenith_relay_core::providers::chatgpt::OAuthClientKind;

/// Identity and configuration survive a normal token rotation, but not a
/// new login, account replacement, proxy mutation or recovery transition.
pub(super) struct AccountUse {
    pub(super) fence: AccountRefreshFence,
    issuer: OAuthClientKind,
    action: AccountAction,
}

fn changed() -> LocalPoolError {
    LocalPoolError::new(ErrorCode::Conflict, "account authorization changed")
}

impl AccountUse {
    pub(super) fn open(
        state: &DesktopState,
        id: &str,
        action: AccountAction,
    ) -> LocalResult<(Self, StoredCodexCredentials)> {
        let fence = state.store()?.account_refresh_scope(id)?.1;
        let grant = CredentialStore::from_backend(NativeSecretBackend)
            .require(id)
            .map_err(credential_local_error)?;
        let scope = Self {
            fence,
            issuer: grant.oauth_client_kind(),
            action,
        };
        scope.check(state, &grant)?;
        Ok((scope, grant))
    }

    pub(super) fn id(&self) -> &str {
        &self.fence.account_id
    }

    pub(super) fn native_profile(&self) -> Self {
        Self {
            fence: self.fence.clone(),
            issuer: self.issuer,
            action: AccountAction::NativeProfile,
        }
    }

    pub(super) fn preparing_gateway(&self) -> bool {
        self.action == AccountAction::PrepareGatewayBinding
    }

    pub(super) fn check(
        &self,
        state: &DesktopState,
        grant: &StoredCodexCredentials,
    ) -> LocalResult<AccountAuthState> {
        let store = state.store()?;
        store.ensure_account_refresh_current(&self.fence)?;
        let account = store.account(self.id()).ok_or_else(changed)?;
        account.authorize_grant(grant, self.action)?;
        if self.issuer != grant.oauth_client_kind() {
            return Err(changed());
        }
        Ok(account.account.auth_state)
    }

    pub(super) fn reload(&self, state: &DesktopState) -> LocalResult<StoredCodexCredentials> {
        let grant = CredentialStore::from_backend(NativeSecretBackend)
            .require(self.id())
            .map_err(credential_local_error)?;
        self.check(state, &grant)?;
        Ok(grant)
    }

    pub(super) fn check_tokens(
        &self,
        state: &DesktopState,
        tokens: &TokenSet,
    ) -> LocalResult<StoredCodexCredentials> {
        let current = self.reload(state)?;
        if current.to_token_set().map_err(credential_local_error)? != *tokens {
            return Err(changed());
        }
        Ok(current)
    }
}

/// Only the two native actions can produce a value usable for attachment.
pub(in crate::local_pool) struct NativeProfile {
    scope: AccountUse,
    prepared: PreparedAccountCredentials,
}

impl NativeProfile {
    pub(in crate::local_pool) async fn prepare(
        state: &DesktopState,
        id: &str,
        action: AccountAction,
    ) -> LocalResult<Self> {
        if !matches!(
            action,
            AccountAction::NativeProfile | AccountAction::GatewayBinding
        ) {
            return Err(LocalPoolError::invalid_state("invalid profile action"));
        }
        let preflight = if action == AccountAction::GatewayBinding {
            AccountAction::PrepareGatewayBinding
        } else {
            action
        };
        let (mut scope, grant) = AccountUse::open(state, id, preflight)?;
        let prepared = quota::prepare_for_action(state, &scope, grant).await?;
        scope.action = action;
        scope.check_tokens(state, prepared.tokens())?;
        Ok(Self { scope, prepared })
    }

    pub(in crate::local_pool) fn validate(&self, state: &DesktopState) -> LocalResult<()> {
        let grant = self.scope.check_tokens(state, self.prepared.tokens())?;
        if grant.provider_account_id() != Some(self.prepared.provider_account_id())
            || self.prepared.token_revision.guard().is_none()
        {
            return Err(changed());
        }
        Ok(())
    }

    /// Do not hold a synchronous revision guard while waiting for another
    /// process or while stopping the previous application.
    pub(in crate::local_pool) async fn attach<T>(
        &self,
        state: &DesktopState,
        apply: impl FnOnce(&str, &PreparedAccountCredentials) -> Result<T, CommandError>,
    ) -> Result<T, CommandError> {
        let locks = ProcessAccountLocks::with_config(state.transient_root(), Default::default())
            .map_err(|_| changed())?;
        let _lock = locks
            .acquire(self.scope.id())
            .await
            .map_err(|_| changed())?;
        self.validate(state)?;
        let _revision = self.prepared.token_revision.guard().ok_or_else(changed)?;
        apply(self.scope.id(), &self.prepared)
    }
}
