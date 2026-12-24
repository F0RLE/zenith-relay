use super::*;
use crate::local_pool::{
    accounts::credentials::StoredCodexCredentials,
    error::{ErrorCode, Result as LocalResult},
    models::GatewaySettings,
};
use sha2::{Digest, Sha256};

/// Older automatic-login requests carry the source in the notes object. Manual
/// sign-in can use that same route without requesting access to saved notes.
pub(super) fn sign_in_source(
    automatic: Option<AutomaticLoginRequest>,
    source: Option<String>,
) -> LocalResult<(bool, Option<String>)> {
    let (automatic, source) = match automatic {
        Some(AutomaticLoginRequest::Route { notes_account_id }) if source.is_none() => {
            (true, Some(notes_account_id))
        }
        Some(AutomaticLoginRequest::Route { .. }) => {
            return Err(LocalPoolError::invalid_state("Ambiguous sign-in source"));
        }
        Some(AutomaticLoginRequest::Enabled(enabled)) => (enabled, source),
        None => (false, source),
    };
    if source.as_deref().is_some_and(|id| id.trim().is_empty()) {
        return Err(LocalPoolError::invalid_state("Missing sign-in source"));
    }
    Ok((automatic, source))
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Common,
    Direct,
    Account,
    Explicit,
}

pub(super) struct SignInRoute {
    pub(super) proxy: Option<ProxyConfig>,
    mode: Mode,
}

pub(super) fn device_profile_id(
    state: &DesktopState,
    target: Option<&str>,
    notes: Option<&str>,
) -> LocalResult<Option<String>> {
    let Some(account) = target.or(notes) else {
        return Ok(None);
    };
    let store = state.store()?;
    let profile = store.gateway().account_device_profile_id(account);
    Ok(Some(profile.to_owned()))
}

impl SignInRoute {
    pub(super) fn resolve(
        state: &DesktopState,
        account_id: Option<&str>,
        proxy_id: Option<&str>,
    ) -> LocalResult<Self> {
        let settings = state.store()?.gateway().clone();
        if let Some(id) = account_id {
            validate_oauth_target(state, Some(id))?;
        }
        if let Some(id) = proxy_id {
            return Self::new(&settings, Some(sign_in_proxy_url(id)?), Mode::Explicit);
        }
        if let Some(id) = account_id {
            let credentials = CredentialStore::from_backend(NativeSecretBackend)
                .require(id)
                .map_err(credential_local_error)?;
            return Self::saved(&settings, &credentials);
        }
        Self::new(&settings, common_proxy_url(&settings)?, Mode::Common)
    }

    fn saved(settings: &GatewaySettings, grant: &StoredCodexCredentials) -> LocalResult<Self> {
        let mode = if grant.proxy_url().is_some() {
            Mode::Account
        } else if grant.bypass_common_proxy() {
            Mode::Direct
        } else {
            Mode::Common
        };
        Self::new(settings, effective_proxy_url(settings, grant)?, mode)
    }

    fn new(settings: &GatewaySettings, url: Option<String>, mode: Mode) -> LocalResult<Self> {
        let proxy = parsed_proxy(url.as_deref())?;
        ensure_account_proxy(settings, proxy.as_ref())?;
        Ok(Self { proxy, mode })
    }

    pub(super) fn url(&self) -> Option<&str> {
        self.proxy.as_ref().map(ProxyConfig::transport_url)
    }

    pub(super) fn digest(&self) -> [u8; 32] {
        let mode = match self.mode {
            Mode::Common => "common",
            Mode::Direct => "direct",
            Mode::Account => "account",
            Mode::Explicit => "explicit",
        };
        Sha256::new()
            .chain_update(mode)
            .chain_update(self.url().unwrap_or_default())
            .finalize()
            .into()
    }

    /// Hash both card incarnations into the protected route checkpoint. A
    /// background renewal or a changed group invalidates the outstanding form.
    pub(super) fn binding(
        &self,
        state: &DesktopState,
        method: OAuthClientKind,
        target: Option<&str>,
        notes: Option<&str>,
        quota: Option<&str>,
        start: Option<&OAuthFlowStart>,
    ) -> LocalResult<[u8; 32]> {
        let changed = || {
            LocalPoolError::new(
                ErrorCode::Conflict,
                "The sign-in card changed. Restart sign-in.",
            )
        };
        let store = state.store()?;
        let gateway = store.gateway();
        let source = quota.or(notes);
        let purpose = if let Some(owner) = quota {
            if !store
                .account(owner)
                .and_then(|row| row.oauth_client_kind)
                .is_some_and(zenith_relay_core::accounts::linked_quota::uses_linked_quota)
                || target.is_some_and(|id| {
                    !gateway
                        .account_route_group(owner)
                        .is_some_and(|group| group.contains(id))
                })
                || target.is_none() && notes != Some(owner)
            {
                return Err(changed());
            }
            AuthPurpose::ReadQuota
        } else if target.is_some() {
            AuthPurpose::Reauthenticate
        } else if notes.is_some() {
            AuthPurpose::Attach
        } else {
            AuthPurpose::Connect
        };
        if source.is_some_and(|id| !gateway.account_route_is_selected(id)) {
            return Err(changed());
        }
        let pin = |id| {
            store
                .account(id)
                .filter(|row| row.recovery.is_none())
                .map(|row| (id, row.account.token_version()))
                .ok_or_else(changed)
        };
        let attempt = AuthAttempt {
            id: start.map_or("new", |v| &v.login_id),
            connector: method.connector_id(),
            category: AuthTarget::Account,
            purpose,
            source: source.map(pin).transpose()?,
            target: target.map(pin).transpose()?,
            expires_at_ms: start.map_or(u64::MAX, |v| v.expires_at_ms),
            state: start.map_or(OAuthFlowStatus::Pending, |v| v.status),
        };
        if attempt.check(zenith_relay_core::unix_time_ms(), |id, version| {
            store
                .account(id)
                .is_some_and(|row| row.account.token_version() == *version)
        }) != AuthDecision::Allowed
        {
            return Err(changed());
        }
        if source.is_none() && target.is_none() {
            return Ok(self.digest());
        }
        let mut hash = Sha256::new()
            .chain_update(self.digest())
            .chain_update([purpose as u8]);
        // A third method also relies on the native grant already linked to SIWC.
        // A different revision at callback must not establish that link.
        let peer = source
            .filter(|_| target.is_none() && method != OAuthClientKind::Siwc)
            .filter(|id| {
                store.account(id).and_then(|row| row.oauth_client_kind)
                    == Some(OAuthClientKind::Siwc)
            })
            .and_then(|id| super::super::account_routes::card_peer(gateway, id))
            .filter(|id| store.account(id).and_then(|row| row.oauth_client_kind) != Some(method))
            .map(pin)
            .transpose()?;
        for (id, version) in attempt.source.iter().chain(&attempt.target).chain(&peer) {
            hash.update(id.as_bytes());
            hash.update(version.generation.to_be_bytes());
            hash.update(version.issued_at_ms.unwrap_or_default().to_be_bytes());
            if let Some(group) = gateway.account_route_group(id) {
                hash.update(serde_json::to_vec(group).map_err(|_| changed())?);
            }
        }
        Ok(hash.finalize().into())
    }

    pub(super) fn for_attempt(state: &DesktopState, start: &OAuthFlowStart) -> LocalResult<Self> {
        let (proxy_id, digest) = state
            .oauth_flow()
            .sign_in_route(&start.login_id)
            .map_err(flow_error)?;
        if let Some(source) = start.notes_account_id.as_deref()
            && !state.store()?.gateway().account_route_is_selected(source)
        {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "Account route changed during sign-in",
            ));
        }
        let account = start
            .target_account_id
            .as_deref()
            .or(start.notes_account_id.as_deref());
        let route = Self::resolve(state, account, proxy_id.as_deref())?;
        // Device attempts have their own binding in the protected checkpoint.
        if let Some(expected) = digest
            && expected
                != route.binding(
                    state,
                    start.client_kind,
                    start.target_account_id.as_deref(),
                    start.notes_account_id.as_deref(),
                    state
                        .oauth_flow()
                        .quota_owner(&start.login_id)
                        .map_err(flow_error)?
                        .as_deref(),
                    Some(start),
                )?
        {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "The proxy route changed. Restart sign-in on the original account card.",
            ));
        }
        Ok(route)
    }

    pub(super) fn explicit_url(&self, existing_method_on_card: bool) -> Option<&str> {
        self.url()
            .filter(|_| self.mode == Mode::Explicit && !existing_method_on_card)
    }

    /// A common route stays dynamic. Never transfer login notes, tokens, agent
    /// credentials or client headers between grants.
    pub(super) fn inherit(
        &self,
        credentials: StoredCodexCredentials,
        verify_owner: impl FnOnce(&StoredCodexCredentials) -> LocalResult<()>,
    ) -> LocalResult<StoredCodexCredentials> {
        if !matches!(self.mode, Mode::Account | Mode::Direct) {
            return Ok(credentials);
        }
        verify_owner(&credentials)?;
        credentials
            .with_proxy_route(self.url().map(str::to_owned), self.mode == Mode::Direct)
            .map_err(credential_local_error)
    }
}

#[cfg(test)]
mod tests;
