use super::super::{MAX_OAUTH_TOKEN_BYTES, valid_secret_text};
use super::error::{CredentialError, CredentialErrorCode};
use crate::accounts::TokenMaterial;
use crate::providers::chatgpt::BasisPointsCapturedHeaders;
use crate::providers::chatgpt::connector::oauth::{OAuthClientKind, siwc::SiwcRegistration};
use serde::{Deserialize, Serialize};

pub(super) const CREDENTIAL_VERSION: u32 = 1;
pub(super) const MAX_SECRET_JSON_BYTES: usize = 256 * 1024;
pub(super) const MAX_ID_BYTES: usize = 256;
pub(super) const MAX_EMAIL_BYTES: usize = 320;
pub(super) const MAX_PLAN_BYTES: usize = 64;

pub(super) type CredentialWireRef<'a> =
    CredentialWire<&'a str, &'a SiwcRegistration, &'a BasisPointsCapturedHeaders>;

/// One storage schema for an owned read and a borrowed write.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct CredentialWire<
    Text = String,
    Registration = SiwcRegistration,
    Headers = BasisPointsCapturedHeaders,
> {
    pub(super) version: u32,
    #[serde(default)]
    pub(super) oauth_client_kind: OAuthClientKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) siwc: Option<Registration>,
    pub(super) local_account_id: Text,
    pub(super) access_token: Text,
    pub(super) refresh_token: Option<Text>,
    pub(super) id_token: Option<Text>,
    pub(super) expires_at_ms: Option<u64>,
    pub(super) issued_at_ms: u64,
    pub(super) generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) refresh_retry: Option<super::stored::RefreshRetry>,
    pub(super) email: Option<Text>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) phone: Option<Text>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) password: Option<Text>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) totp_secret: Option<Text>,
    pub(super) provider_account_id: Option<Text>,
    pub(super) provider_user_id: Option<Text>,
    pub(super) organization_id: Option<Text>,
    pub(super) plan_type: Option<Text>,
    pub(super) account_is_fedramp: bool,
    pub(super) proxy_url: Option<Text>,
    #[serde(default)]
    pub(super) bypass_common_proxy: bool,
    pub(super) agent_identity: Option<AgentIdentityWire<Text>>,
    pub(super) basis_points_headers: Option<Headers>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct AgentIdentityWire<Text> {
    pub(super) private_key: Text,
    pub(super) runtime_id: Text,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) task_id: Option<Text>,
}

pub(super) fn validate_local_account_id(account_id: &str) -> Result<(), CredentialError> {
    if crate::is_ascii_token(account_id, 128) {
        Ok(())
    } else {
        Err(CredentialError::new(
            CredentialErrorCode::InvalidIdentity,
            "local Relay account id is invalid",
        ))
    }
}

pub(super) fn validate_token(token_value: &str) -> Result<(), CredentialError> {
    if !valid_secret_text(token_value, MAX_OAUTH_TOKEN_BYTES) {
        Err(CredentialError::new(
            CredentialErrorCode::InvalidSecret,
            "stored ChatGPT token is invalid",
        ))
    } else {
        Ok(())
    }
}

pub(super) fn validate_oauth_tokens(tokens: &TokenMaterial) -> Result<(), CredentialError> {
    validate_token(&tokens.access_token)?;
    validate_optional(tokens.refresh_token.as_deref(), MAX_OAUTH_TOKEN_BYTES)?;
    validate_optional(tokens.id_token.as_deref(), MAX_OAUTH_TOKEN_BYTES)
}

pub(super) fn validate_optional(
    credential_value: Option<&str>,
    max_bytes: usize,
) -> Result<(), CredentialError> {
    if credential_value.is_some_and(|text| !valid_secret_text(text, max_bytes)) {
        Err(CredentialError::new(
            CredentialErrorCode::InvalidSecret,
            "stored ChatGPT credential metadata is invalid",
        ))
    } else {
        Ok(())
    }
}

pub(super) fn mask_email(email_value: &str) -> String {
    let Some((local, domain)) = email_value.trim().split_once('@') else {
        return "****".to_string();
    };
    let local = local.chars().next().unwrap_or('*');
    let (domain, suffix) = domain.rsplit_once('.').unwrap_or((domain, ""));
    let domain = domain.chars().next().unwrap_or('*');
    if suffix.is_empty() {
        format!("{local}***@{domain}***")
    } else {
        format!("{local}***@{domain}***.{suffix}")
    }
}
