use super::super::claims::{oauth_expiration_ms, oauth_identity};
use super::super::{MAX_OAUTH_TOKEN_BYTES, valid_secret_text};
use super::OAuthIdentityClaims;
use super::error::{OAuthError, OAuthErrorCode};
use super::exchange::OAuthTokenSet;
use crate::accounts::TokenMaterial;
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
pub(super) struct AuthorizationCodeRequest<'a> {
    pub(super) grant_type: &'static str,
    pub(super) code: &'a str,
    pub(super) redirect_uri: &'a str,
    pub(super) client_id: &'a str,
    pub(super) code_verifier: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) resource: Option<&'a str>,
}

#[derive(Serialize)]
pub(super) struct RefreshTokenRequest<'a> {
    pub(super) client_id: &'a str,
    pub(super) grant_type: &'static str,
    pub(super) refresh_token: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) scope: Option<&'static str>,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    id_token: Option<String>,
    expires_in: Option<u64>,
}

pub(super) fn parse_token_response(
    token_response_body: &[u8],
    now_ms: u64,
) -> Result<OAuthTokenSet, OAuthError> {
    let token_response: TokenResponse = serde_json::from_slice(token_response_body)
        .map_err(|_| OAuthError::new(OAuthErrorCode::InvalidResponse, false))?;
    let access_token = token_response
        .access_token
        .ok_or_else(|| OAuthError::new(OAuthErrorCode::InvalidResponse, false))?;
    validate_token(&access_token)?;
    validate_optional_token(token_response.refresh_token.as_deref())?;
    validate_optional_token(token_response.id_token.as_deref())?;
    let expires_at_ms = token_response
        .expires_in
        .map(|seconds| now_ms.saturating_add(seconds.saturating_mul(1_000)))
        .or_else(|| oauth_expiration_ms(&access_token));
    Ok(OAuthTokenSet {
        verified_identity: None,
        siwc: None,
        tokens: TokenMaterial {
            access_token,
            refresh_token: token_response.refresh_token,
            id_token: token_response.id_token,
            expires_at_ms,
        }
        .without_blank_grants(),
    })
}

pub(super) fn parse_identity_claims(jwt: &str) -> Result<OAuthIdentityClaims, OAuthError> {
    oauth_identity(jwt).ok_or_else(|| OAuthError::new(OAuthErrorCode::InvalidJwt, false))
}

pub(super) fn validate_token(token: &str) -> Result<(), OAuthError> {
    if !valid_secret_text(token, MAX_OAUTH_TOKEN_BYTES) {
        Err(OAuthError::new(OAuthErrorCode::InvalidResponse, false))
    } else {
        Ok(())
    }
}

fn validate_optional_token(token: Option<&str>) -> Result<(), OAuthError> {
    match token {
        Some(token) => validate_token(token),
        None => Ok(()),
    }
}

pub(super) fn set_once(
    slot: &mut Option<String>,
    candidate_value: String,
) -> Result<(), OAuthError> {
    if slot.replace(candidate_value).is_some() {
        Err(OAuthError::new(OAuthErrorCode::InvalidCallback, false))
    } else {
        Ok(())
    }
}
