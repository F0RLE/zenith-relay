use super::super::super::oauth::OAuthTokenSet;
use super::super::super::oauth::siwc::SiwcRegistration;
use super::super::error::CredentialError;
use super::super::wire::validate_oauth_tokens;
use crate::accounts::TokenMaterial;
use std::fmt;

pub struct CredentialRefresh {
    pub(super) siwc: Option<SiwcRegistration>,
    pub(super) tokens: TokenMaterial,
}

impl CredentialRefresh {
    pub fn new(
        access_token: String,
        refresh_token: Option<String>,
        id_token: Option<String>,
        expires_at_ms: Option<u64>,
    ) -> Result<Self, CredentialError> {
        Self::from_material(
            TokenMaterial {
                access_token,
                refresh_token,
                id_token,
                expires_at_ms,
            },
            None,
        )
    }

    fn from_material(
        tokens: TokenMaterial,
        siwc: Option<SiwcRegistration>,
    ) -> Result<Self, CredentialError> {
        validate_oauth_tokens(&tokens)?;
        Ok(Self {
            siwc,
            tokens: tokens.without_blank_grants(),
        })
    }

    pub fn from_oauth(tokens: OAuthTokenSet) -> Result<Self, CredentialError> {
        let (tokens, siwc) = tokens.into_refresh_parts();
        Self::from_material(tokens, siwc)
    }
}

impl fmt::Debug for CredentialRefresh {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = formatter.debug_struct("CredentialRefresh");
        self.tokens.debug_fields(&mut debug);
        debug.finish()
    }
}
