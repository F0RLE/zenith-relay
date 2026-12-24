use super::super::error::{CredentialError, CredentialErrorCode};
use super::super::wire::validate_oauth_tokens;
use super::{CredentialRefresh, StoredCodexCredentials};
use crate::accounts::{TokenMaterial, TokenRefresh, TokenSet, decode_unverified_jwt_payload};

pub(super) fn stored_oauth_material(
    mut tokens: TokenMaterial,
) -> Result<TokenMaterial, CredentialError> {
    validate_oauth_tokens(&tokens)?;
    tokens.expires_at_ms = tokens.expires_at_ms.or_else(|| {
        let claims: serde_json::Value = decode_unverified_jwt_payload(&tokens.access_token)?;
        claims.get("exp")?.as_u64()?.checked_mul(1_000)
    });
    Ok(tokens.without_blank_grants())
}

impl StoredCodexCredentials {
    /// Saturated backoff counter on this exact stored generation.
    pub(in crate::providers::chatgpt::connector) fn prior_refresh_failures(&self) -> u8 {
        self.refresh_retry.map_or(0, |retry| retry.failures)
    }

    pub fn refresh_is_paused(&self, now_ms: u64) -> bool {
        self.refresh_retry.is_some_and(|retry| {
            let delay = 5_000_u64
                .saturating_mul(1_u64 << retry.failures.saturating_sub(1).min(6))
                .min(300_000);
            // A backwards wall-clock correction must not lock an account indefinitely.
            now_ms.saturating_add(300_000) >= retry.failed_at_ms
                && now_ms < retry.failed_at_ms.saturating_add(delay)
        })
    }

    pub fn with_refresh_failure(mut self, now_ms: u64) -> Self {
        let failures = self
            .refresh_retry
            .filter(|retry| now_ms >= retry.failed_at_ms)
            .map_or(1, |retry| retry.failures.saturating_add(1).min(7));
        self.refresh_retry = Some(super::RefreshRetry {
            failures,
            failed_at_ms: now_ms,
        });
        self
    }

    pub fn to_token_set(&self) -> Result<TokenSet, CredentialError> {
        TokenSet::from_material(self.tokens.clone(), self.issued_at_ms, self.generation).map_err(
            |_| {
                CredentialError::new(
                    CredentialErrorCode::InvalidSecret,
                    "stored ChatGPT token set is invalid",
                )
            },
        )
    }

    pub fn to_token_refresh(&self) -> Result<TokenRefresh, CredentialError> {
        TokenRefresh::from_material(self.tokens.clone()).map_err(|_| {
            CredentialError::new(
                CredentialErrorCode::InvalidSecret,
                "stored ChatGPT token refresh is invalid",
            )
        })
    }

    pub fn with_token_set(&self, tokens: &TokenSet) -> Result<Self, CredentialError> {
        self.with_replacement_tokens(
            tokens.material().clone(),
            tokens.issued_at_ms(),
            tokens.generation(),
        )
    }

    pub fn apply_refresh(
        &self,
        refresh: CredentialRefresh,
        issued_at_ms: u64,
    ) -> Result<Self, CredentialError> {
        let CredentialRefresh { siwc, tokens } = refresh;
        if !self.matches_siwc_registration_identity(siwc.as_ref()) {
            return Err(CredentialError::new(
                CredentialErrorCode::InvalidSecret,
                "SIWC refresh changed registration identity",
            ));
        }
        self.with_replacement_tokens(tokens, issued_at_ms, self.generation.saturating_add(1))
            .and_then(|credentials| credentials.with_siwc_registration(siwc))
    }

    fn with_replacement_tokens(
        &self,
        tokens: TokenMaterial,
        issued_at_ms: u64,
        generation: u64,
    ) -> Result<Self, CredentialError> {
        let tokens = stored_oauth_material(tokens.retaining_grants_from(&self.tokens))?;
        Ok(Self {
            profile: self.profile.clone(),
            tokens,
            siwc: self.siwc.clone(),
            issued_at_ms,
            generation,
            refresh_retry: None,
        })
    }
}
