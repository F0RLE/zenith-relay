use super::error::{OAuthError, OAuthErrorCode};
use super::exchange::OAuthCallback;
use super::parse::set_once;
use super::{MAX_CALLBACK_CODE_BYTES, MAX_CALLBACK_URL_BYTES, OAuthClientKind, PENDING_TTL_MS};
use crate::normalize_error_code;
use crate::url_has_userinfo;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use url::Url;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthPendingSession {
    #[serde(default)]
    pub(super) client_kind: OAuthClientKind,
    pub(super) redirect_uri: String,
    pub(super) state: String,
    pub(super) code_verifier: String,
    pub(super) created_at_ms: u64,
    #[serde(default)]
    pub(super) siwc: Option<super::siwc::SiwcPending>,
}

impl OAuthPendingSession {
    pub fn is_device(&self) -> bool {
        self.client_kind == OAuthClientKind::Codex && self.redirect_uri == super::device::REDIRECT
    }

    pub(in crate::providers::chatgpt::connector) fn device(created_at_ms: u64) -> Self {
        Self {
            client_kind: OAuthClientKind::Codex,
            created_at_ms,
            redirect_uri: super::device::REDIRECT.into(),
            state: String::new(),
            code_verifier: String::new(),
            siwc: None,
        }
    }

    pub fn client_kind(&self) -> OAuthClientKind {
        self.client_kind
    }

    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    pub fn created_at_ms(&self) -> u64 {
        self.created_at_ms
    }

    pub fn expires_at_ms(&self) -> u64 {
        self.created_at_ms.saturating_add(PENDING_TTL_MS)
    }

    pub fn validate_authorization_url(&self, authorization_url: &str) -> Result<(), OAuthError> {
        if self.is_device() {
            return (authorization_url == super::device::VERIFY
                && self.state.is_empty()
                && self.code_verifier.is_empty()
                && self.siwc.is_none())
            .then_some(())
            .ok_or_else(|| OAuthError::new(OAuthErrorCode::InvalidConfiguration, false));
        }
        let authorization = super::validate_authorization_url(
            self.client_kind,
            authorization_url,
            &self.redirect_uri,
        )?;
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(self.code_verifier.as_bytes()));
        if let Some(siwc) = self.siwc.as_ref() {
            let login_hint = authorization
                .query_pairs()
                .find(|(key, _)| key == "login_hint")
                .map(|(_, value)| value.into_owned());
            if login_hint != siwc.login_hint {
                return Err(OAuthError::new(OAuthErrorCode::InvalidConfiguration, false));
            }
            if authorization
                .query_pairs()
                .any(|(key, value)| key == "prompt" && value == "consent")
                != siwc.consent
            {
                return Err(OAuthError::new(OAuthErrorCode::InvalidConfiguration, false));
            }
            for (key, value) in [
                ("client_id", &siwc.client_id),
                ("ext_agent_host_id", &siwc.host_id),
                ("nonce", &siwc.nonce),
            ] {
                if !authorization
                    .query_pairs()
                    .any(|(k, v)| k == key && v == value.as_str())
                {
                    return Err(OAuthError::new(OAuthErrorCode::InvalidConfiguration, false));
                }
            }
        } else if self.client_kind == OAuthClientKind::Siwc {
            return Err(OAuthError::new(OAuthErrorCode::InvalidConfiguration, false));
        }
        if !(43..=128).contains(&self.code_verifier.len())
            || !self.code_verifier.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~')
            })
            || !authorization
                .query_pairs()
                .any(|(key, value)| key == "state" && value == self.state)
            || !authorization
                .query_pairs()
                .any(|(key, value)| key == "code_challenge" && value == challenge)
        {
            return Err(OAuthError::new(OAuthErrorCode::InvalidConfiguration, false));
        }
        Ok(())
    }

    pub fn parse_callback(
        &self,
        callback_url: &str,
        now_ms: u64,
    ) -> Result<OAuthCallback, OAuthError> {
        if self.is_device() || callback_url.len() > MAX_CALLBACK_URL_BYTES {
            return Err(OAuthError::new(OAuthErrorCode::InvalidCallback, false));
        }
        if now_ms.saturating_sub(self.created_at_ms) > PENDING_TTL_MS {
            return Err(OAuthError::new(OAuthErrorCode::ExpiredCallback, false));
        }
        let callback_url = Url::parse(callback_url)
            .map_err(|_| OAuthError::new(OAuthErrorCode::InvalidCallback, false))?;
        let expected = Url::parse(&self.redirect_uri)
            .map_err(|_| OAuthError::new(OAuthErrorCode::InvalidConfiguration, false))?;
        if callback_url.scheme() != expected.scheme()
            || callback_url.host_str() != expected.host_str()
            || callback_url.port_or_known_default() != expected.port_or_known_default()
            || callback_url.path() != expected.path()
            || url_has_userinfo(&callback_url)
            || callback_url.fragment().is_some()
        {
            return Err(OAuthError::new(OAuthErrorCode::InvalidCallback, false));
        }

        let mut code = None;
        let mut callback_state = None;
        let mut provider_error = None;
        let mut client_id = None;
        let mut scope = None;
        for (key, query_value) in callback_url.query_pairs() {
            match key.as_ref() {
                "code" => set_once(&mut code, query_value.into_owned())?,
                "state" => set_once(&mut callback_state, query_value.into_owned())?,
                "error" => set_once(&mut provider_error, query_value.into_owned())?,
                "client_id" => set_once(&mut client_id, query_value.into_owned())?,
                "scope" => set_once(&mut scope, query_value.into_owned())?,
                _ => {}
            }
        }
        if callback_state.as_deref() != Some(self.state.as_str()) {
            return Err(OAuthError::new(OAuthErrorCode::StateMismatch, false));
        }
        if let Some(provider_error) = provider_error {
            return Err(OAuthError {
                code: OAuthErrorCode::AuthorizationDenied,
                provider_code: normalize_error_code(&provider_error),
                http_status: None,
                retryable: false,
            });
        }
        let code = code
            .filter(|code| !code.trim().is_empty() && code.len() <= MAX_CALLBACK_CODE_BYTES)
            .ok_or_else(|| OAuthError::new(OAuthErrorCode::MissingAuthorizationCode, false))?;
        if self.client_kind == OAuthClientKind::Siwc {
            let pending = self
                .siwc
                .as_ref()
                .ok_or_else(|| OAuthError::new(OAuthErrorCode::InvalidConfiguration, false))?;
            let bootstrap =
                pending.client_id == crate::providers::chatgpt::SIWC_BOOTSTRAP_CLIENT_ID;
            if bootstrap && client_id.is_none()
                || client_id.as_deref().is_some_and(|id| {
                    !super::siwc::valid_client_id(id) || (!bootstrap && id != pending.client_id)
                })
            {
                return Err(OAuthError::new(OAuthErrorCode::InvalidCallback, false));
            }
            if client_id.is_none() {
                client_id = Some(pending.client_id.clone());
            }
        } else if client_id
            .as_deref()
            .is_some_and(|id| id != self.client_kind.client_id())
        {
            return Err(OAuthError::new(OAuthErrorCode::InvalidCallback, false));
        }
        Ok(OAuthCallback { code, client_id })
    }
}

impl fmt::Debug for OAuthPendingSession {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OAuthPendingSession")
            .field("redirect_uri", &self.redirect_uri)
            .field("state", &"[redacted]")
            .field("code_verifier", &"[redacted]")
            .field("created_at_ms", &self.created_at_ms)
            .finish()
    }
}
