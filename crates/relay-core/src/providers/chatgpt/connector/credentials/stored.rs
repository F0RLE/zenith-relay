use super::error::{CredentialError, CredentialErrorCode, bearer_authorization};
use super::wire::{
    CREDENTIAL_VERSION, MAX_EMAIL_BYTES, MAX_ID_BYTES, MAX_PLAN_BYTES, validate_local_account_id,
    validate_optional, validate_token,
};
use crate::accounts::{
    AccountLoginNotes, AccountRouteIdentity, AccountRouteMethod, RouteHints, TokenMaterial,
    TokenVersion, mask_account_email,
};
use crate::omit_blank;
use crate::providers::chatgpt::connector::oauth::{OAuthClientKind, siwc::SiwcRegistration};
use crate::providers::chatgpt::{AgentIdentityCredential, BasisPointsCapturedHeaders};
use reqwest::header::HeaderValue;
use serde::{Deserialize, Serialize};
use std::fmt;

mod login;
mod refresh;
mod secret;
mod siwc_identity;
mod tokens;

pub use refresh::CredentialRefresh;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::providers::chatgpt::connector::credentials) struct RefreshRetry {
    failures: u8,
    failed_at_ms: u64,
}

#[derive(Clone, Eq, PartialEq)]
pub struct StoredCodexCredentials {
    profile: CredentialProfile,
    tokens: TokenMaterial,
    siwc: Option<SiwcRegistration>,
    issued_at_ms: u64,
    generation: u64,
    refresh_retry: Option<RefreshRetry>,
}

#[derive(Clone, Eq, PartialEq)]
struct CredentialProfile {
    version: u32,
    oauth_client_kind: OAuthClientKind,
    local_account_id: String,
    login_notes: AccountLoginNotes<String>,
    provider_account_id: Option<String>,
    provider_user_id: Option<String>,
    organization_id: Option<String>,
    plan_type: Option<String>,
    account_is_fedramp: bool,
    proxy_url: Option<String>,
    bypass_common_proxy: bool,
    agent_identity: Option<AgentIdentityCredential>,
    basis_points_headers: Option<BasisPointsCapturedHeaders>,
}

impl StoredCodexCredentials {
    fn route_hints(&self) -> Option<RouteHints> {
        let mut hints = super::super::claims::route_claims(self.id_token()?)?;
        if !self.oauth_client_kind().pairwise() {
            hints.conflict |= hints
                .workspace
                .as_deref()
                .zip(self.provider_account_id())
                .is_some_and(|(a, b)| a != b)
                || hints
                    .subject
                    .as_deref()
                    .zip(self.provider_user_id())
                    .is_some_and(|(a, b)| a != b);
        }
        Some(hints)
    }

    pub fn route_identity(
        &self,
        original_login_email: Option<String>,
    ) -> AccountRouteIdentity<OAuthClientKind> {
        let client_kind = self.oauth_client_kind();
        AccountRouteIdentity {
            client_kind,
            provider_account_id: if client_kind.pairwise() {
                self.siwc_registration().map(SiwcRegistration::identity_key)
            } else {
                self.provider_account_id().map(str::to_owned)
            },
            provider_user_id: self.provider_user_id().map(str::to_owned),
            original_login_email,
            hints: self
                .route_hints()
                .map(|mut hints| {
                    if client_kind.pairwise() && !hints.has_issuer {
                        hints.workspace = None;
                        hints.subject = None;
                    }
                    hints
                })
                .unwrap_or_else(|| RouteHints {
                    conflict: self.id_token().is_some(),
                    ..Default::default()
                }),
        }
    }

    /// Only for the host's own completed OAuth exchange. Do not use token
    /// hints from a file import to establish an automatic account link.
    pub fn signed_in_principal(&self) -> Option<crate::providers::connectors::AccountPrincipal> {
        let hints = self.route_hints()?;
        let kind = self.oauth_client_kind();
        if !hints.has_issuer
            || hints.conflict
            || (!kind.pairwise()
                && (self.provider_account_id().is_none() || self.provider_user_id().is_none()))
            || (kind.pairwise() && self.siwc_registration()?.requires_reauthentication)
        {
            return None;
        }
        crate::providers::connectors::AccountPrincipal::new(
            kind.issuer(),
            hints.workspace?,
            hints.subject?,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        local_account_id: &str,
        access_token: String,
        refresh_token: Option<String>,
        id_token: Option<String>,
        expires_at_ms: Option<u64>,
        issued_at_ms: u64,
        generation: u64,
        email: Option<String>,
        provider_account_id: Option<String>,
        provider_user_id: Option<String>,
        organization_id: Option<String>,
        plan_type: Option<String>,
        account_is_fedramp: bool,
    ) -> Result<Self, CredentialError> {
        let mut credentials = Self::identity_record(
            local_account_id,
            issued_at_ms,
            generation,
            email,
            provider_account_id,
            provider_user_id,
            organization_id,
            plan_type,
            account_is_fedramp,
        )?;
        credentials.tokens = tokens::stored_oauth_material(TokenMaterial {
            access_token,
            refresh_token,
            id_token,
            expires_at_ms,
        })?;
        Ok(credentials)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_agent_identity(
        local_account_id: &str,
        agent_identity: AgentIdentityCredential,
        issued_at_ms: u64,
        generation: u64,
        email: Option<String>,
        provider_account_id: Option<String>,
        provider_user_id: Option<String>,
        organization_id: Option<String>,
        plan_type: Option<String>,
        account_is_fedramp: bool,
    ) -> Result<Self, CredentialError> {
        Self::identity_record(
            local_account_id,
            issued_at_ms,
            generation,
            email,
            provider_account_id,
            provider_user_id,
            organization_id,
            plan_type,
            account_is_fedramp,
        )
        .map(|credentials| credentials.with_agent_identity(agent_identity))
    }

    #[allow(clippy::too_many_arguments)]
    fn identity_record(
        local_account_id: &str,
        issued_at_ms: u64,
        generation: u64,
        email: Option<String>,
        provider_account_id: Option<String>,
        provider_user_id: Option<String>,
        organization_id: Option<String>,
        plan_type: Option<String>,
        account_is_fedramp: bool,
    ) -> Result<Self, CredentialError> {
        validate_local_account_id(local_account_id)?;
        validate_optional(email.as_deref(), MAX_EMAIL_BYTES)?;
        validate_optional(provider_account_id.as_deref(), MAX_ID_BYTES)?;
        validate_optional(provider_user_id.as_deref(), MAX_ID_BYTES)?;
        validate_optional(organization_id.as_deref(), MAX_ID_BYTES)?;
        validate_optional(plan_type.as_deref(), MAX_PLAN_BYTES)?;
        Ok(Self {
            profile: CredentialProfile {
                version: CREDENTIAL_VERSION,
                oauth_client_kind: OAuthClientKind::Codex,
                local_account_id: local_account_id.to_string(),
                login_notes: AccountLoginNotes {
                    email: omit_blank(email),
                    ..Default::default()
                },
                provider_account_id: omit_blank(provider_account_id),
                provider_user_id: omit_blank(provider_user_id),
                organization_id: omit_blank(organization_id),
                plan_type: omit_blank(plan_type),
                account_is_fedramp,
                proxy_url: None,
                bypass_common_proxy: false,
                agent_identity: None,
                basis_points_headers: None,
            },
            tokens: TokenMaterial::default(),
            siwc: None,
            issued_at_ms,
            generation,
            refresh_retry: None,
        })
    }

    pub fn local_account_id(&self) -> &str {
        &self.profile.local_account_id
    }

    /// Change the receiving storage slot without modifying the saved grant.
    pub fn for_handoff(mut self, account_id: &str) -> Result<Self, CredentialError> {
        validate_local_account_id(account_id)?;
        self.profile.local_account_id = account_id.to_owned();
        Ok(self)
    }

    pub fn oauth_client_kind(&self) -> OAuthClientKind {
        self.profile.oauth_client_kind
    }

    pub fn siwc_registration(&self) -> Option<&SiwcRegistration> {
        self.siwc.as_ref()
    }

    pub fn with_siwc_registration(
        mut self,
        registration: Option<SiwcRegistration>,
    ) -> Result<Self, CredentialError> {
        self.validate_siwc_registration(registration.as_ref())?;
        self.siwc = registration;
        Ok(self)
    }

    fn validate_siwc_registration(
        &self,
        registration: Option<&SiwcRegistration>,
    ) -> Result<(), CredentialError> {
        if (self.oauth_client_kind() == OAuthClientKind::Siwc) != registration.is_some()
            || registration.is_some_and(|r| {
                r.validate().is_err()
                    || self.is_agent_identity()
                    || self.basis_points_headers().is_some()
                    || self.provider_account_id() != Some(r.identity_key().as_str())
                    || self.provider_user_id() != Some(r.subject.as_str())
                    || !self.has_oauth() && !self.valid_siwc_identity_only(r)
            })
        {
            return Err(CredentialError::new(
                CredentialErrorCode::InvalidSecret,
                "SIWC registration does not match the stored connection",
            ));
        }
        Ok(())
    }

    pub fn with_oauth_client_kind(mut self, kind: OAuthClientKind) -> Self {
        self.profile.oauth_client_kind = kind;
        self
    }

    pub fn access_token(&self) -> &str {
        &self.tokens.access_token
    }

    pub fn agent_identity(&self) -> Option<&AgentIdentityCredential> {
        self.profile.agent_identity.as_ref()
    }

    pub fn with_agent_identity(mut self, agent_identity: AgentIdentityCredential) -> Self {
        self.profile.agent_identity = Some(agent_identity);
        self
    }

    pub fn with_agent_task_id(&self, task_id: String) -> Result<Self, CredentialError> {
        let agent = self.agent_identity().ok_or_else(|| {
            CredentialError::new(
                CredentialErrorCode::InvalidSecret,
                "stored credential is not an Agent Identity",
            )
        })?;
        let mut updated = self.clone();
        updated.profile.agent_identity = Some(agent.with_task_id(task_id).map_err(|_| {
            CredentialError::new(
                CredentialErrorCode::InvalidSecret,
                "Agent Identity task id is invalid",
            )
        })?);
        Ok(updated)
    }

    pub fn is_agent_identity(&self) -> bool {
        self.agent_identity().is_some()
    }

    pub fn basis_points_headers(&self) -> Option<&BasisPointsCapturedHeaders> {
        self.profile.basis_points_headers.as_ref()
    }

    pub fn with_basis_points_headers(
        mut self,
        headers: Option<BasisPointsCapturedHeaders>,
    ) -> Result<Self, CredentialError> {
        if let Some(headers) = headers.as_ref() {
            headers.validate().map_err(|_| {
                CredentialError::new(
                    CredentialErrorCode::InvalidSecret,
                    "stored Basis Points headers are invalid",
                )
            })?;
        }
        self.profile.basis_points_headers = headers;
        Ok(self)
    }

    pub fn has_oauth(&self) -> bool {
        !self.access_token().is_empty()
    }

    pub fn authorization(&self, now_ms: u64) -> Result<HeaderValue, CredentialError> {
        if self
            .siwc
            .as_ref()
            .is_some_and(|r| r.requires_reauthentication)
        {
            return Err(CredentialError::new(
                CredentialErrorCode::InvalidSecret,
                "Imported SIWC registrations require sign-in before use",
            ));
        }
        if let Some(agent) = self.agent_identity() {
            return agent.authorization(now_ms).map_err(|_| {
                CredentialError::new(
                    CredentialErrorCode::InvalidSecret,
                    "stored Agent Identity credential is invalid",
                )
            });
        }
        validate_token(self.access_token())?;
        bearer_authorization(self.access_token())
    }

    pub fn refresh_token(&self) -> Option<&str> {
        self.tokens.refresh_token.as_deref()
    }

    pub fn id_token(&self) -> Option<&str> {
        self.tokens.id_token.as_deref()
    }

    pub fn expires_at_ms(&self) -> Option<u64> {
        self.tokens.expires_at_ms
    }

    pub fn issued_at_ms(&self) -> u64 {
        self.issued_at_ms
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn token_version(&self) -> TokenVersion {
        TokenVersion::known(self.generation, self.issued_at_ms)
    }

    pub fn provider_account_id(&self) -> Option<&str> {
        self.profile.provider_account_id.as_deref()
    }

    pub fn provider_user_id(&self) -> Option<&str> {
        self.profile.provider_user_id.as_deref()
    }

    pub fn organization_id(&self) -> Option<&str> {
        self.profile.organization_id.as_deref()
    }

    pub fn email(&self) -> Option<&str> {
        self.profile.login_notes.email.as_deref()
    }

    /// Unmasked identity for an explicit owner reveal, not for snapshots.
    pub fn reveal_identity(&self) -> Option<&str> {
        self.email()
            .or_else(|| self.provider_account_id())
            .or_else(|| self.provider_user_id())
    }

    pub fn phone(&self) -> Option<&str> {
        self.profile.login_notes.phone.as_deref()
    }

    pub fn password(&self) -> Option<&str> {
        self.profile.login_notes.password.as_deref()
    }

    pub fn totp_secret(&self) -> Option<&str> {
        self.profile.login_notes.totp_secret.as_deref()
    }

    pub fn plan_type(&self) -> Option<&str> {
        self.profile.plan_type.as_deref()
    }

    pub fn expire_access_at(&mut self, now_ms: u64) {
        self.tokens.expires_at_ms = Some(now_ms);
    }

    pub fn is_access_usable(&self, now_ms: u64, refresh_skew_ms: u64) -> bool {
        self.tokens.is_access_usable(now_ms, refresh_skew_ms)
    }
}

impl fmt::Debug for StoredCodexCredentials {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let profile = &self.profile;
        let mut debug = formatter.debug_struct("StoredCodexCredentials");
        debug
            .field("version", &profile.version)
            .field("oauth_client_kind", &profile.oauth_client_kind)
            .field("local_account_id", &profile.local_account_id);
        self.tokens.debug_fields(&mut debug);
        debug
            .field("issued_at_ms", &self.issued_at_ms)
            .field("generation", &self.generation);
        profile.login_notes.debug_fields(&mut debug);
        debug
            .field(
                "provider_account_id",
                &self.provider_account_id().map(|_| "[redacted]"),
            )
            .field(
                "provider_user_id",
                &self.provider_user_id().map(|_| "[redacted]"),
            )
            .field(
                "organization_id",
                &self.organization_id().map(|_| "[redacted]"),
            )
            .field("plan_type", &profile.plan_type)
            .field("account_is_fedramp", &profile.account_is_fedramp)
            .field("proxy_url", &self.proxy_url().map(|_| "[redacted]"))
            .field("bypass_common_proxy", &profile.bypass_common_proxy)
            .field("agent_identity", &profile.agent_identity)
            .field(
                "basis_points_headers",
                &self.basis_points_headers().map(|_| "[redacted]"),
            )
            .finish()
    }
}

impl StoredCodexCredentials {
    pub fn proxy_url(&self) -> Option<&str> {
        self.profile.proxy_url.as_deref()
    }

    pub fn bypass_common_proxy(&self) -> bool {
        self.profile.bypass_common_proxy
    }

    pub fn with_proxy_route(
        mut self,
        proxy_url: Option<String>,
        bypass_common_proxy: bool,
    ) -> Result<Self, CredentialError> {
        if proxy_url.is_some() && bypass_common_proxy {
            return Err(CredentialError::new(
                CredentialErrorCode::InvalidSecret,
                "account proxy route is ambiguous",
            ));
        }
        self.profile.proxy_url = proxy_url
            .map(|proxy_url| crate::normalize_proxy_url(&proxy_url))
            .transpose()
            .map_err(|_| {
                CredentialError::new(
                    CredentialErrorCode::InvalidSecret,
                    "account proxy URL is invalid",
                )
            })?;
        self.profile.bypass_common_proxy = bypass_common_proxy;
        Ok(self)
    }

    pub fn with_proxy_url(self, proxy_url: Option<String>) -> Result<Self, CredentialError> {
        self.with_proxy_route(proxy_url, false)
    }
}

impl StoredCodexCredentials {
    /// Compares a complete persisted credential snapshot without formatting or
    /// exposing any sensitive token material. Rollback paths use this as a
    /// compare-and-restore guard so they cannot overwrite a later credential
    /// rotation for the same local account.
    pub fn matches_snapshot(&self, other: &Self) -> bool {
        self == other
    }

    pub fn matches_siwc_grant(&self, other: &Self) -> bool {
        self.siwc.is_some() && self.matches_refresh_grant(other)
    }

    pub fn matches_refresh_grant(&self, other: &Self) -> bool {
        self.matches_account_binding(other)
            && self.siwc == other.siwc
            && self.token_version() == other.token_version()
            && self.access_token() == other.access_token()
            && self.refresh_token() == other.refresh_token()
            && self.id_token() == other.id_token()
    }

    pub(in crate::providers::chatgpt::connector) fn matches_account_binding(
        &self,
        other: &Self,
    ) -> bool {
        self.local_account_id() == other.local_account_id()
            && self.oauth_client_kind() == other.oauth_client_kind()
            && self.provider_account_id() == other.provider_account_id()
            && self.provider_user_id() == other.provider_user_id()
    }

    pub(in crate::providers::chatgpt::connector::credentials) fn matches_siwc_registration_identity(
        &self,
        registration: Option<&SiwcRegistration>,
    ) -> bool {
        self.siwc_registration()
            .map(SiwcRegistration::registration_identity)
            == registration.map(SiwcRegistration::registration_identity)
    }

    pub fn snapshots_match(stored: Option<&Self>, expected: Option<&Self>) -> bool {
        match (stored, expected) {
            (Some(stored), Some(expected)) => stored.matches_snapshot(expected),
            (None, None) => true,
            _ => false,
        }
    }

    pub fn snapshot(&self) -> StoredCredentialSnapshot {
        StoredCredentialSnapshot {
            version: self.profile.version,
            oauth_client_kind: self.oauth_client_kind(),
            local_account_id: self.profile.local_account_id.clone(),
            identity: self.email().map(mask_account_email),
            has_refresh_token: self.refresh_token().is_some(),
            has_id_token: self.id_token().is_some(),
            has_provider_account_id: self.provider_account_id().is_some(),
            expires_at_ms: self.expires_at_ms(),
            issued_at_ms: self.issued_at_ms,
            generation: self.generation,
            plan_type: self.profile.plan_type.clone(),
            account_is_fedramp: self.profile.account_is_fedramp,
            proxy_configured: self.proxy_url().is_some(),
            agent_identity: self.is_agent_identity(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredCredentialSnapshot {
    pub version: u32,
    pub oauth_client_kind: OAuthClientKind,
    pub local_account_id: String,
    pub identity: Option<String>,
    pub has_refresh_token: bool,
    pub has_id_token: bool,
    pub has_provider_account_id: bool,
    pub expires_at_ms: Option<u64>,
    pub issued_at_ms: u64,
    pub generation: u64,
    pub plan_type: Option<String>,
    pub account_is_fedramp: bool,
    pub proxy_configured: bool,
    pub agent_identity: bool,
}
