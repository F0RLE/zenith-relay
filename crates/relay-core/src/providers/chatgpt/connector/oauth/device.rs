//! Codex device sign-in is a two-step PKCE exchange, not an RFC 8628 bearer
//! token response. Only the short user-facing challenge leaves the backend.
use super::{
    CodexOAuthClient, OAuthCallback, OAuthClientKind, OAuthError, OAuthErrorCode,
    OAuthPendingSession, OAuthTokenSet, PENDING_TTL_MS,
};
use crate::scheduler::refresh::http::{HttpClass, management_http_gate};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::time::{Instant, sleep, timeout_at};
use zeroize::{Zeroize, Zeroizing};

pub(super) const REDIRECT: &str = "https://auth.openai.com/deviceauth/callback";
pub(super) const VERIFY: &str = "https://auth.openai.com/codex/device";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceChallenge {
    pub verification_uri: &'static str,
    pub user_code: String,
    pub expires_at_ms: u64,
    pub poll_after_seconds: u64,
}

#[derive(Deserialize)]
struct Issued {
    device_auth_id: String,
    #[serde(alias = "usercode")]
    user_code: String,
    interval: Option<Interval>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Interval {
    String(String),
    Seconds(u64),
}

#[derive(Deserialize)]
struct Exchange {
    authorization_code: String,
    code_verifier: String,
    code_challenge: String,
}

pub struct CodexDeviceLogin {
    client: CodexOAuthClient,
    device_id: Zeroizing<String>,
    code: Zeroizing<String>,
    deadline: Instant,
    interval: Duration,
    start_ms: u64,
}

fn invalid() -> OAuthError {
    OAuthError::new(OAuthErrorCode::InvalidResponse, false)
}

fn expired() -> OAuthError {
    OAuthError::new(OAuthErrorCode::ExpiredCallback, false)
}

fn now_ms() -> Result<u64, OAuthError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| expired())?
        .as_millis()
        .try_into()
        .map_err(|_| expired())
}

fn valid(s: &str, limit: usize) -> bool {
    !s.is_empty() && s.len() <= limit && s.bytes().all(|b| b.is_ascii_graphic())
}

impl CodexOAuthClient {
    async fn device_post(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> Result<(u16, Zeroizing<Vec<u8>>), OAuthError> {
        let url = self.token_endpoint().join(path).map_err(|_| invalid())?;
        let (response, _permit) = management_http_gate()
            .send(&self.http, self.http.post(url).json(body), HttpClass::Auth)
            .await
            .map_err(|_| OAuthError::new(OAuthErrorCode::Transport, true))?;
        let status = response.status().as_u16();
        let body = crate::collect_limited(response, 16_384)
            .await
            .map_err(|_| invalid())?;
        Ok((status, Zeroizing::new(body)))
    }

    pub async fn begin_device_login(
        &self,
    ) -> Result<(CodexDeviceLogin, DeviceChallenge), OAuthError> {
        if self.kind() != OAuthClientKind::Codex {
            return Err(OAuthError::new(OAuthErrorCode::InvalidConfiguration, false));
        }
        let start_ms = now_ms()?;
        let deadline = Instant::now() + Duration::from_millis(PENDING_TTL_MS);
        let (status, body) = self
            .device_post(
                "/api/accounts/deviceauth/usercode",
                &serde_json::json!({"client_id": self.kind().client_id()}),
            )
            .await?;
        if status != 200 {
            return Err(rejection(status));
        }
        let issued: Issued = serde_json::from_slice(&body).map_err(|_| invalid())?;
        let device_id = Zeroizing::new(issued.device_auth_id);
        let interval = match issued.interval {
            None => 5,
            Some(Interval::String(value)) => value.trim().parse().map_err(|_| invalid())?,
            Some(Interval::Seconds(value)) => value,
        };
        if !valid(&device_id, 4096)
            || !valid(&issued.user_code, 64)
            || !(1..PENDING_TTL_MS / 1000).contains(&interval)
        {
            return Err(invalid());
        }
        Ok((
            CodexDeviceLogin {
                client: self.clone(),
                device_id,
                code: Zeroizing::new(issued.user_code.clone()),
                deadline,
                interval: Duration::from_secs(interval),
                start_ms,
            },
            DeviceChallenge {
                user_code: issued.user_code,
                verification_uri: VERIFY,
                expires_at_ms: start_ms + PENDING_TTL_MS,
                poll_after_seconds: interval,
            },
        ))
    }
}

fn rejection(status: u16) -> OAuthError {
    OAuthError {
        code: OAuthErrorCode::TokenEndpointRejected,
        provider_code: None,
        http_status: Some(status),
        retryable: status == 429 || status >= 500,
    }
}

impl CodexDeviceLogin {
    pub fn started_at_ms(&self) -> u64 {
        self.start_ms
    }

    /// Consuming the challenge gives the poller exclusive ownership. Dropping
    /// this future on cancellation stops all further exchanges.
    pub async fn wait(self) -> Result<OAuthTokenSet, OAuthError> {
        timeout_at(self.deadline, self.poll())
            .await
            .map_err(|_| expired())?
    }

    async fn poll(&self) -> Result<OAuthTokenSet, OAuthError> {
        #[derive(Serialize)]
        struct Poll<'a> {
            device_auth_id: &'a str,
            user_code: &'a str,
        }
        let request = Poll {
            device_auth_id: &self.device_id,
            user_code: &self.code,
        };
        loop {
            sleep(self.interval).await;
            if Instant::now() >= self.deadline {
                return Err(expired());
            }
            let (status, body) = self
                .client
                .device_post("/api/accounts/deviceauth/token", &request)
                .await?;
            match status {
                403 | 404 => continue,
                200 => (),
                _ => return Err(rejection(status)),
            }
            let mut reply: Exchange = serde_json::from_slice(&body).map_err(|_| invalid())?;
            let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(reply.code_verifier.as_bytes()));
            if !valid(&reply.authorization_code, 8192)
                || !(43..=128).contains(&reply.code_verifier.len())
                || !reply
                    .code_verifier
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
                || reply.code_challenge != challenge
            {
                reply.code_verifier.zeroize();
                reply.authorization_code.zeroize();
                return Err(invalid());
            }
            let mut session = OAuthPendingSession::device(self.start_ms);
            session.code_verifier = reply.code_verifier;
            let callback = OAuthCallback {
                code: reply.authorization_code,
                client_id: None,
            };
            let tokens = self
                .client
                .exchange_validated_code(&session, callback, now_ms()?)
                .await;
            session.code_verifier.zeroize();
            return tokens;
        }
    }
}

#[cfg(test)]
mod tests;
