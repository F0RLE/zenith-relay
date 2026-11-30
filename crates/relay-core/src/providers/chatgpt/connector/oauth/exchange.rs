use super::OAuthIdentityClaims;
use super::error::OAuthError;
use super::parse::parse_identity_claims;
use super::session::OAuthPendingSession;
use super::siwc::SiwcRegistration;
use crate::accounts::TokenMaterial;
use std::fmt;
use url::Url;

impl OAuthError {
    pub fn is_authorization_denied(&self) -> bool {
        self.code == super::error::OAuthErrorCode::AuthorizationDenied
    }
}

pub struct OAuthStart {
    pub(super) authorization_url: Url,
    pub(super) pending: OAuthPendingSession,
}

impl OAuthStart {
    pub fn authorization_url(&self) -> &Url {
        &self.authorization_url
    }

    pub fn pending(&self) -> &OAuthPendingSession {
        &self.pending
    }

    pub fn into_pending(self) -> OAuthPendingSession {
        self.pending
    }
}

impl fmt::Debug for OAuthStart {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OAuthStart")
            .field("authorization_endpoint", &self.authorization_url.path())
            .field("pending", &self.pending)
            .finish()
    }
}

pub struct OAuthCallback {
    pub(super) code: String,
    pub(super) client_id: Option<String>,
}

impl OAuthCallback {
    pub(super) fn code(&self) -> &str {
        &self.code
    }
}

impl fmt::Debug for OAuthCallback {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OAuthCallback")
            .field("code", &"[redacted]")
            .finish()
    }
}

pub struct OAuthTokenSet {
    pub(super) tokens: TokenMaterial,
    pub(super) verified_identity: Option<OAuthIdentityClaims>,
    pub(super) siwc: Option<SiwcRegistration>,
}

impl OAuthTokenSet {
    pub fn siwc_registration(&self) -> Option<&SiwcRegistration> {
        self.siwc.as_ref()
    }
    pub fn access_token(&self) -> &str {
        &self.tokens.access_token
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

    pub fn identity_claims(&self) -> Result<Option<OAuthIdentityClaims>, OAuthError> {
        if self.siwc.is_some() {
            return Ok(self.verified_identity.clone());
        }
        self.id_token().map(parse_identity_claims).transpose()
    }

    pub fn into_secret_parts(self) -> (String, Option<String>, Option<String>, Option<u64>) {
        (
            self.tokens.access_token,
            self.tokens.refresh_token,
            self.tokens.id_token,
            self.tokens.expires_at_ms,
        )
    }

    pub(in crate::providers::chatgpt::connector) fn into_refresh_parts(
        self,
    ) -> (TokenMaterial, Option<SiwcRegistration>) {
        (self.tokens, self.siwc)
    }
}

impl fmt::Debug for OAuthTokenSet {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = formatter.debug_struct("OAuthTokenSet");
        self.tokens.debug_fields(&mut debug);
        debug.finish()
    }
}
