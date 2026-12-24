//! A SIWC registration is not a Codex account/workspace claim.
use super::error::{OAuthError, OAuthErrorCode};
pub use crate::providers::chatgpt::SiwcRegistration;
pub(super) use crate::providers::chatgpt::valid_siwc_client_id as valid_client_id;
use crate::{
    accounts::{
        TokenRefreshFailure as Failure, TokenRefreshFailureKind as Kind, TokenRefreshStage as Stage,
    },
    scheduler::refresh::http::{HttpClass, ManagementHttpGate, management_http_gate},
};
use serde::{Deserialize, Serialize};

pub const RESOURCE: &str = "https://api.openai.com/v1";
pub const ISSUER: &str = "https://auth.openai.com";

mod jwks;
mod rotation;
pub use rotation::{PendingSiwcRefresh, SiwcRefreshGrant};
mod timing;
mod tokens;

pub(super) fn valid_login_hint(email: &str) -> bool {
    !email.is_empty() && email.len() <= 320 && !email.chars().any(char::is_control)
}

/// This local installation label follows the saved card host. It is not a
/// provider-issued client ID, impersonated native application or account email.
pub(super) fn agent_name_hint(host_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(host_id.as_bytes());
    format!("Codex card-{}", hex::encode(&digest[..6]))
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SiwcPending {
    pub client_id: String,
    pub host_id: String,
    pub subject: Option<String>,
    pub nonce: String,
    #[serde(default)]
    pub consent: bool,
    #[serde(default)]
    pub login_hint: Option<String>,
}

impl super::client::CodexOAuthClient {
    pub async fn revoke_siwc(
        &self,
        registration: &SiwcRegistration,
        refresh_token: &str,
    ) -> Result<(), OAuthError> {
        registration
            .validate()
            .map_err(|_| OAuthError::new(OAuthErrorCode::InvalidResponse, false))?;
        super::parse::validate_token(refresh_token)?;
        let invalid = || OAuthError::new(OAuthErrorCode::TokenEndpointRejected, true);
        let gate = management_http_gate();
        let class = HttpClass::Auth;
        let (response, permit) = gate
            .send(
                &self.http,
                self.http
                    .get(format!("{ISSUER}/.well-known/openid-configuration")),
                class,
            )
            .await
            .map_err(|_| invalid())?;
        if !response.status().is_success() {
            return Err(invalid());
        }
        let bytes = crate::collect_limited(response, super::MAX_TOKEN_RESPONSE_BYTES)
            .await
            .map_err(|_| invalid())?;
        drop(permit);
        #[derive(Deserialize)]
        struct Discovery {
            issuer: String,
            revocation_endpoint: String,
        }
        let discovery: Discovery = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if discovery.issuer != ISSUER
            || discovery.revocation_endpoint != format!("{ISSUER}/api/accounts/oauth/revoke")
        {
            return Err(invalid());
        }
        let request = self.http.post(discovery.revocation_endpoint).form(&[
            ("client_id", registration.client_id.as_str()),
            ("token", refresh_token),
            ("token_type_hint", "refresh_token"),
        ]);
        let (response, permit) = gate
            .send(&self.http, request, class)
            .await
            .map_err(|_| invalid())?;
        let status = response.status();
        let _ = crate::collect_limited(response, super::MAX_TOKEN_RESPONSE_BYTES)
            .await
            .map_err(|_| invalid())?;
        drop(permit);
        if status.is_success() {
            Ok(())
        } else {
            Err(invalid())
        }
    }

    /// Configure the next explicit authorization on this host. The saved
    /// registration and its current tokens are not changed by this step.
    pub fn with_siwc_registration(
        mut self,
        host_id: String,
        registration: Option<&SiwcRegistration>,
    ) -> Result<Self, OAuthError> {
        if let Some(registration) = registration {
            registration
                .validate()
                .map_err(|_| OAuthError::new(OAuthErrorCode::InvalidResponse, false))?;
        }
        self.siwc = Some(SiwcPending {
            client_id: registration.map_or_else(
                || crate::providers::chatgpt::SIWC_BOOTSTRAP_CLIENT_ID.to_string(),
                |r| r.client_id.clone(),
            ),
            host_id,
            subject: registration.map(|r| r.subject.clone()),
            nonce: String::new(),
            consent: registration.is_some_and(|r| !r.plan_use_enabled()),
            login_hint: None,
        });
        Ok(self)
    }

    pub fn with_siwc_login_hint(mut self, email: Option<&str>) -> Result<Self, OAuthError> {
        let pending = self
            .siwc
            .as_mut()
            .ok_or_else(|| OAuthError::new(OAuthErrorCode::InvalidConfiguration, false))?;
        if pending.subject.is_some() {
            pending.login_hint = email
                .filter(|email| valid_login_hint(email))
                .map(str::to_owned);
        }
        Ok(self)
    }

    pub(super) async fn validate_siwc_tokens(
        &self,
        body: &[u8],
        mut registration: SiwcRegistration,
        nonce: Option<&str>,
        now_ms: u64,
    ) -> Result<super::OAuthTokenSet, OAuthError> {
        let tokens = tokens::parse(body, &mut registration, nonce.is_none(), now_ms)?;
        self.verify_siwc_tokens(tokens, registration, nonce, now_ms)
            .await
    }

    async fn verify_siwc_tokens(
        &self,
        mut tokens: super::OAuthTokenSet,
        mut registration: SiwcRegistration,
        nonce: Option<&str>,
        now_ms: u64,
    ) -> Result<super::OAuthTokenSet, OAuthError> {
        let invalid = || OAuthError::new(OAuthErrorCode::InvalidResponse, false);
        if let Some(id_token) = tokens.id_token() {
            let jwks = jwks::for_token(&self.http, id_token).await?;
            let claims = verify_id_token(id_token, &jwks, &registration.client_id, nonce, now_ms)?;
            if !registration.subject.is_empty() && registration.subject != claims.sub {
                return Err(invalid());
            }
            registration.subject = claims.sub.clone();
            tokens.verified_identity = Some(super::OAuthIdentityClaims {
                email: claims.email,
                plan_type: claims.plan_type,
                subscription_active_until_ms: claims.subscription_active_until_ms,
                user_id: Some(claims.sub),
                account_id: Some(registration.identity_key()),
                account_is_fedramp: false,
                expires_at_ms: tokens.expires_at_ms(),
            });
        } else if nonce.is_some() || registration.subject.is_empty() {
            return Err(invalid());
        }
        registration.requires_reauthentication = false;
        registration.validate().map_err(|_| invalid())?;
        tokens.siwc = Some(registration);
        Ok(tokens)
    }

    pub async fn exchange_siwc_refresh(
        &self,
        registration: &SiwcRegistration,
        grant: SiwcRefreshGrant<'_>,
        now_ms: u64,
    ) -> Result<PendingSiwcRefresh, crate::accounts::TokenRefreshFailure> {
        self.exchange_siwc_refresh_with_gate(
            registration,
            grant,
            now_ms,
            &management_http_gate(),
            || self.current_siwc_refresh_delay(),
        )
        .await
    }

    pub(crate) fn current_siwc_refresh_delay(&self) -> Option<std::time::Duration> {
        self.siwc_refresh_delay.and_then(|delay| delay())
    }

    async fn exchange_siwc_refresh_with_gate(
        &self,
        registration: &SiwcRegistration,
        grant: SiwcRefreshGrant<'_>,
        now_ms: u64,
        gate: &std::sync::Arc<ManagementHttpGate>,
        refresh_delay: impl Fn() -> Option<std::time::Duration>,
    ) -> Result<PendingSiwcRefresh, Failure> {
        use crate::providers::chatgpt::{
            token_refresh_failure_kind, token_refresh_provider_error_code,
        };
        let invalid_grant_material = || Failure::before_send("invalid_siwc_refresh_material");
        registration
            .validate()
            .map_err(|_| invalid_grant_material())?;
        if registration.requires_reauthentication {
            return Err(Failure::before_send("siwc_reauthentication_required"));
        }
        super::parse::validate_token(grant.token).map_err(|_| invalid_grant_material())?;
        if let Some(retry_at_ms) = registration
            .earliest_refresh_at_ms
            .filter(|at| now_ms < *at)
        {
            return Err(Failure::deferred("siwc_refresh_too_early", retry_at_ms));
        }
        let request = self
            .http
            .post(self.for_kind(super::OAuthClientKind::Siwc).token_endpoint())
            .form(&[
                ("grant_type", "refresh_token"),
                ("client_id", registration.client_id.as_str()),
                ("refresh_token", grant.token),
                ("resource", RESOURCE),
            ]);
        let (response, permit) = gate
            .send_checked(
                &self.http,
                request,
                HttpClass::Auth,
                || require_refresh_host_ready(refresh_delay()),
                || grant.claim().map(|_| ()),
                |error, issue| {
                    self.refresh_send_failure(super::OAuthClientKind::Siwc, error, issue)
                },
            )
            .await?;
        let status = response.status();
        let failure = self.refresh_response_failure(&response);
        let invalid = |stage| failure(Kind::Transient, "invalid_siwc_refresh_response", stage);
        let bytes = crate::collect_limited(response, super::MAX_TOKEN_RESPONSE_BYTES)
            .await
            .map_err(|_| invalid(Stage::ResponseRead))?;
        drop(permit);
        if !status.is_success() {
            let code = token_refresh_provider_error_code(&bytes)
                .unwrap_or_else(|| "token_refresh_failed".into());
            let kind = match code.as_str() {
                "invalid_grant" => Kind::InvalidGrant,
                "invalid_refresh_token" | "token_expired" | "refresh_token_expired" => {
                    Kind::ExpiredRefreshToken
                }
                "refresh_token_invalidated" | "refresh_token_reused" => {
                    Kind::InvalidatedRefreshToken
                }
                _ => token_refresh_failure_kind(&code),
            };
            return Err(failure(kind, &code, Stage::ResponseStatus));
        }
        let mut registration = registration.clone();
        let tokens = tokens::parse(&bytes, &mut registration, true, now_ms)
            .map_err(|_| invalid(Stage::ResponseDecode))?;
        PendingSiwcRefresh::new(tokens, registration, now_ms)
            .map_err(|_| invalid(Stage::ResponseDecode))
    }

    pub async fn verify_pending_siwc_refresh(
        &self,
        pending: PendingSiwcRefresh,
        now_ms: u64,
    ) -> Result<super::OAuthTokenSet, crate::accounts::TokenRefreshFailure> {
        let invalid = || {
            Failure::new(
                Kind::RotationRecoveryRequired,
                "siwc_rotation_identity_invalid",
            )
        };
        let (tokens, registration) = pending
            .into_tokens()
            .map_err(|_| invalid().with_stage(Stage::IdentityVerification))?;
        self.verify_siwc_tokens(tokens, registration, None, now_ms)
            .await
            .map_err(|error| {
                if error.code == OAuthErrorCode::Transport {
                    Failure::new(Kind::Transient, "siwc_identity_verification_unavailable")
                        .with_stage(Stage::IdentityVerification)
                } else {
                    invalid().with_stage(Stage::IdentityVerification)
                }
            })
    }
}

pub(crate) fn require_refresh_host_ready(
    delay: Option<std::time::Duration>,
) -> Result<(), Failure> {
    if let Some(delay) = delay {
        let delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX).max(1);
        return Err(Failure::deferred(
            "siwc_refresh_host_not_ready",
            crate::unix_time_ms().saturating_add(delay_ms),
        ));
    }
    Ok(())
}

#[derive(Clone, Deserialize)]
pub(super) struct VerifiedClaims {
    sub: String,
    aud: serde_json::Value,
    azp: Option<String>,
    email: Option<String>,
    nonce: Option<String>,
    exp: u64,
    #[serde(default)]
    nbf: Option<u64>,
    #[serde(skip)]
    plan_type: Option<String>,
    #[serde(skip)]
    subscription_active_until_ms: Option<u64>,
}

fn verify_id_token(
    token: &str,
    jwks: &jsonwebtoken::jwk::JwkSet,
    client_id: &str,
    nonce: Option<&str>,
    now_ms: u64,
) -> Result<VerifiedClaims, OAuthError> {
    use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
    let invalid = || OAuthError::new(OAuthErrorCode::InvalidJwt, false);
    let header = decode_header(token).map_err(|_| invalid())?;
    if header.alg != Algorithm::RS256 {
        return Err(invalid());
    }
    let kid = header.kid.ok_or_else(invalid)?;
    let key = jwks.find(&kid).ok_or_else(invalid)?;
    let key = DecodingKey::from_jwk(key).map_err(|_| invalid())?;
    let mut validation = Validation::new(Algorithm::RS256);
    validation.set_issuer(&[ISSUER]);
    validation.set_audience(&[client_id]);
    validation.set_required_spec_claims(&["iss", "aud", "exp", "sub"]);
    validation.validate_nbf = true;
    validation.leeway = 0;
    let mut claims = decode::<VerifiedClaims>(token, &key, &validation)
        .map_err(|_| invalid())?
        .claims;
    if claims.azp.as_deref().is_some_and(|azp| azp != client_id)
        || (claims.aud.as_array().is_some_and(|aud| aud.len() > 1)
            && claims.azp.as_deref() != Some(client_id))
        || claims.sub.is_empty()
        || claims.sub.len() > 256
        || claims.sub.chars().any(char::is_control)
        || now_ms / 1000 >= claims.exp
        || claims.nbf.is_some_and(|nbf| now_ms / 1000 < nbf)
        || nonce.is_some_and(|nonce| claims.nonce.as_deref() != Some(nonce))
    {
        return Err(invalid());
    }
    if let Ok(metadata) = super::parse::parse_identity_claims(token) {
        claims.plan_type = metadata.plan_type;
        claims.subscription_active_until_ms = metadata.subscription_active_until_ms;
    }
    Ok(claims)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod login_tests;
