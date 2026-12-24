use super::error::{OAuthError, OAuthErrorCode};
use super::exchange::{OAuthCallback, OAuthStart, OAuthTokenSet};
use super::parse::{
    AuthorizationCodeRequest, RefreshTokenRequest, parse_token_response, validate_token,
};
use super::session::OAuthPendingSession;
use super::{
    BASIS_POINTS_OAUTH_REDIRECT_URI, CALLBACK_PATH, CODEX_OAUTH_CALLBACK_PORTS, CODEX_OAUTH_ISSUER,
    MAX_TOKEN_RESPONSE_BYTES, OAuthClientKind,
};
use crate::accounts::{
    TokenRefresh, TokenRefreshAdapter, TokenRefreshFailure, TokenRefreshFailureKind,
    TokenRefreshStage,
};
use crate::error_codes;
use crate::providers::chatgpt::connector::random_urlsafe;
use crate::providers::chatgpt::{
    AccountDeviceIdentity, codex_user_agent_default, codex_user_agent_for_device,
    configured_codex_client_version, token_refresh_failure_kind, token_refresh_provider_error_code,
};
use crate::scheduler::refresh::http::{
    HttpClass, HttpConnectIssue, HttpSendError, HttpTransportPhase, management_http_gate,
};
use crate::{Error, ProxyConfig, collect_limited};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::header::USER_AGENT;
use reqwest::redirect::Policy;
use sha2::{Digest, Sha256};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;
use url::Url;

#[derive(Clone)]
pub struct CodexOAuthClient {
    pub(super) http: reqwest::Client,
    pub(super) configured_proxy: bool,
    pub(super) siwc: Option<super::siwc::SiwcPending>,
    pub(super) siwc_refresh_delay: Option<fn() -> Option<Duration>>,
    kind: OAuthClientKind,
    authorize_endpoint: Url,
    token_endpoint: Url,
}

impl CodexOAuthClient {
    pub fn new() -> Result<Self, OAuthError> {
        Self::new_with_proxy(None)
    }

    pub fn new_with_proxy(proxy: Option<&ProxyConfig>) -> Result<Self, OAuthError> {
        Self::new_with_proxy_for_kind(OAuthClientKind::Codex, proxy)
    }

    pub fn new_with_proxy_for_kind(
        kind: OAuthClientKind,
        proxy: Option<&ProxyConfig>,
    ) -> Result<Self, OAuthError> {
        let issuer = Url::parse(CODEX_OAUTH_ISSUER)
            .map_err(|_| OAuthError::new(OAuthErrorCode::InvalidConfiguration, false))?;
        let authorize_endpoint = issuer
            .join(kind.authorize_path())
            .map_err(|_| OAuthError::new(OAuthErrorCode::InvalidConfiguration, false))?;
        let token_endpoint = issuer
            .join(if kind == OAuthClientKind::Siwc {
                "api/accounts/oauth/token"
            } else {
                "oauth/token"
            })
            .map_err(|_| OAuthError::new(OAuthErrorCode::InvalidConfiguration, false))?;
        Self::with_endpoints_and_proxy_for_kind(kind, authorize_endpoint, token_endpoint, proxy)
    }

    #[cfg(test)]
    pub(super) fn with_endpoints(
        authorize_endpoint: Url,
        token_endpoint: Url,
    ) -> Result<Self, OAuthError> {
        Self::with_endpoints_and_proxy_for_kind(
            OAuthClientKind::Codex,
            authorize_endpoint,
            token_endpoint,
            None,
        )
    }

    fn with_endpoints_and_proxy_for_kind(
        kind: OAuthClientKind,
        authorize_endpoint: Url,
        token_endpoint: Url,
        proxy: Option<&ProxyConfig>,
    ) -> Result<Self, OAuthError> {
        let builder = oauth_http_builder();
        let http = match proxy {
            Some(proxy) => proxy.apply(builder),
            None => builder,
        }
        .build()
        .map_err(|_| OAuthError::new(OAuthErrorCode::InvalidConfiguration, false))?;
        Ok(Self {
            siwc: None,
            siwc_refresh_delay: None,
            configured_proxy: proxy.is_some(),
            http,
            kind,
            authorize_endpoint,
            token_endpoint,
        })
    }

    pub fn kind(&self) -> OAuthClientKind {
        self.kind
    }

    /// Defer a new rotating SIWC exchange while the host is not ready.
    pub fn with_siwc_refresh_delay(mut self, delay: fn() -> Option<Duration>) -> Self {
        self.siwc_refresh_delay = Some(delay);
        self
    }

    pub fn for_kind(&self, kind: OAuthClientKind) -> Self {
        let mut client = self.clone();
        client.kind = kind;
        client.authorize_endpoint.set_path(kind.authorize_path());
        client
            .token_endpoint
            .set_path(if kind == OAuthClientKind::Siwc {
                "/api/accounts/oauth/token"
            } else {
                "/oauth/token"
            });
        client
    }

    pub fn begin(&self, callback_port: u16, now_ms: u64) -> Result<OAuthStart, OAuthError> {
        if (self.kind == OAuthClientKind::Codex
            && !CODEX_OAUTH_CALLBACK_PORTS.contains(&callback_port))
            || (self.kind == OAuthClientKind::Siwc && callback_port == 0)
        {
            return Err(OAuthError::new(OAuthErrorCode::InvalidCallbackPort, false));
        }

        let redirect_uri = match self.kind {
            OAuthClientKind::Codex => format!("http://localhost:{callback_port}{CALLBACK_PATH}"),
            OAuthClientKind::Siwc => format!("http://127.0.0.1:{callback_port}{CALLBACK_PATH}"),
            OAuthClientKind::ExcelBps => BASIS_POINTS_OAUTH_REDIRECT_URI.to_string(),
        };
        let code_verifier = random_urlsafe(64);
        let code_challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(code_verifier.as_bytes()));
        let oauth_state = match self.kind {
            OAuthClientKind::Codex | OAuthClientKind::Siwc => random_urlsafe(32),
            OAuthClientKind::ExcelBps => format!("bps.{}.PC", random_urlsafe(32)),
        };
        let pending = OAuthPendingSession {
            siwc: if self.kind == OAuthClientKind::Siwc {
                let mut siwc = self
                    .siwc
                    .clone()
                    .ok_or_else(|| OAuthError::new(OAuthErrorCode::InvalidConfiguration, false))?;
                siwc.nonce = random_urlsafe(32);
                Some(siwc)
            } else {
                None
            },
            client_kind: self.kind,
            redirect_uri,
            state: oauth_state,
            code_verifier,
            created_at_ms: now_ms,
        };

        let mut authorization_url = self.authorize_endpoint.clone();
        authorization_url
            .query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair(
                "client_id",
                pending
                    .siwc
                    .as_ref()
                    .map_or(self.kind.client_id(), |s| s.client_id.as_str()),
            )
            .append_pair("redirect_uri", &pending.redirect_uri)
            .append_pair("scope", self.kind.scope())
            .append_pair("code_challenge", &code_challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &pending.state);
        if self.kind == OAuthClientKind::Codex {
            authorization_url
                .query_pairs_mut()
                .append_pair("id_token_add_organizations", "true")
                .append_pair("codex_cli_simplified_flow", "true")
                .append_pair("prompt", "login");
        } else if let Some(siwc) = pending.siwc.as_ref() {
            authorization_url
                .query_pairs_mut()
                .append_pair("resource", super::siwc::RESOURCE)
                .append_pair("ext_agent_host_id", &siwc.host_id)
                .append_pair("nonce", &siwc.nonce);
            if siwc.client_id == crate::providers::chatgpt::SIWC_BOOTSTRAP_CLIENT_ID {
                authorization_url.query_pairs_mut().append_pair(
                    "agent_name_hint",
                    &super::siwc::agent_name_hint(&siwc.host_id),
                );
            }
            if siwc.consent {
                authorization_url
                    .query_pairs_mut()
                    .append_pair("prompt", "consent");
            }
            if let Some(email) = siwc.login_hint.as_deref() {
                authorization_url
                    .query_pairs_mut()
                    .append_pair("login_hint", email);
            }
        } else {
            authorization_url
                .query_pairs_mut()
                .append_pair("audience", "https://api.openai.com/v1")
                .append_pair("platform", "PC");
        }

        Ok(OAuthStart {
            authorization_url,
            pending,
        })
    }

    pub async fn exchange_code(
        &self,
        pending: &OAuthPendingSession,
        callback: OAuthCallback,
        now_ms: u64,
    ) -> Result<OAuthTokenSet, OAuthError> {
        if pending.client_kind() != self.kind || pending.is_device() {
            return Err(OAuthError::new(OAuthErrorCode::InvalidConfiguration, false));
        }
        self.exchange_validated_code(pending, callback, now_ms)
            .await
    }

    pub(super) async fn exchange_validated_code(
        &self,
        pending: &OAuthPendingSession,
        callback: OAuthCallback,
        now_ms: u64,
    ) -> Result<OAuthTokenSet, OAuthError> {
        let issued_client_id = callback
            .client_id
            .as_deref()
            .unwrap_or(self.kind.client_id());
        if self.kind == OAuthClientKind::Siwc
            && (!super::siwc::valid_client_id(issued_client_id) || pending.siwc.is_none())
        {
            return Err(OAuthError::new(OAuthErrorCode::InvalidCallback, false));
        }
        let (response, permit) = management_http_gate()
            .send(
                &self.http,
                self.http
                    .post(self.token_endpoint())
                    .form(&AuthorizationCodeRequest {
                        grant_type: "authorization_code",
                        code: callback.code(),
                        redirect_uri: &pending.redirect_uri,
                        client_id: issued_client_id,
                        code_verifier: &pending.code_verifier,
                        resource: (self.kind == OAuthClientKind::Siwc)
                            .then_some(super::siwc::RESOURCE),
                    }),
                HttpClass::Auth,
            )
            .await
            .map_err(|_| OAuthError::new(OAuthErrorCode::Transport, true))?;
        let status = response.status();
        let token_response_body = collect_limited(response, MAX_TOKEN_RESPONSE_BYTES)
            .await
            .map_err(|error| match error {
                Error::UpstreamBodyTooLarge => {
                    OAuthError::new(OAuthErrorCode::ResponseTooLarge, false)
                }
                _ => OAuthError::new(OAuthErrorCode::Transport, true),
            })?;
        drop(permit);
        if !status.is_success() {
            return Err(OAuthError {
                code: OAuthErrorCode::TokenEndpointRejected,
                provider_code: token_refresh_provider_error_code(&token_response_body),
                http_status: Some(status.as_u16()),
                retryable: status.is_server_error() || status.as_u16() == 429,
            });
        }

        if let Some(siwc) = pending.siwc.as_ref() {
            let registration = super::siwc::SiwcRegistration {
                client_id: issued_client_id.to_string(),
                host_id: siwc.host_id.clone(),
                issuer: super::siwc::ISSUER.into(),
                subject: siwc.subject.clone().unwrap_or_default(),
                scopes: Vec::new(),
                earliest_refresh_at_ms: None,
                requires_reauthentication: false,
            };
            return self
                .validate_siwc_tokens(
                    &token_response_body,
                    registration,
                    Some(&siwc.nonce),
                    now_ms,
                )
                .await;
        }
        self.parse_tokens(&token_response_body, now_ms)
    }

    pub async fn exchange_refresh_token(
        &self,
        refresh_token: &str,
        now_ms: u64,
    ) -> Result<OAuthTokenSet, TokenRefreshFailure> {
        self.exchange_refresh_token_with_user_agent(refresh_token, now_ms, None)
            .await
    }

    pub async fn exchange_refresh_token_for_account(
        &self,
        refresh_token: &str,
        now_ms: u64,
        account_id: &str,
    ) -> Result<OAuthTokenSet, TokenRefreshFailure> {
        let user_agent = codex_user_agent_for_device(
            &AccountDeviceIdentity::new(account_id),
            &configured_codex_client_version(),
        );
        self.exchange_refresh_token_with_user_agent(refresh_token, now_ms, Some(&user_agent))
            .await
    }

    async fn exchange_refresh_token_with_user_agent(
        &self,
        refresh_token: &str,
        now_ms: u64,
        user_agent: Option<&str>,
    ) -> Result<OAuthTokenSet, TokenRefreshFailure> {
        if self.kind == OAuthClientKind::Siwc {
            return Err(TokenRefreshFailure::before_send(
                "siwc_registration_required",
            ));
        }
        validate_token(refresh_token)
            .map_err(|_| TokenRefreshFailure::before_send(error_codes::INVALID_REFRESH_TOKEN))?;
        let mut request = self.http.post(self.token_endpoint());
        if let Some(user_agent) = user_agent {
            request = request.header(USER_AGENT, user_agent);
        }
        let payload = RefreshTokenRequest {
            client_id: self.kind.client_id(),
            grant_type: "refresh_token",
            refresh_token,
            scope: (self.kind == OAuthClientKind::Codex).then_some("openid profile email"),
        };
        let request = request.form(&payload);
        let (response, permit) = management_http_gate()
            .send_checked(
                &self.http,
                request,
                HttpClass::Auth,
                || Ok(()),
                || Ok(()),
                |error, issue| self.refresh_send_failure(self.kind, error, issue),
            )
            .await?;
        let status = response.status();
        let failure = self.refresh_response_failure(&response);
        let token_response_body = collect_limited(response, MAX_TOKEN_RESPONSE_BYTES)
            .await
            .map_err(|error| {
                let code = match error {
                    Error::UpstreamBodyTooLarge => "response_too_large",
                    _ => "transport",
                };
                failure(
                    TokenRefreshFailureKind::Transient,
                    code,
                    TokenRefreshStage::ResponseRead,
                )
            })?;
        drop(permit);
        if !status.is_success() {
            let code = token_refresh_provider_error_code(&token_response_body)
                .unwrap_or_else(|| "token_refresh_failed".into());
            return Err(failure(
                token_refresh_failure_kind(&code),
                &code,
                TokenRefreshStage::ResponseStatus,
            ));
        }

        self.parse_tokens(&token_response_body, now_ms)
            .map_err(|_| {
                failure(
                    TokenRefreshFailureKind::Transient,
                    "invalid_response",
                    TokenRefreshStage::ResponseDecode,
                )
            })
    }

    pub(super) fn refresh_response_failure(
        &self,
        response: &reqwest::Response,
    ) -> impl Fn(TokenRefreshFailureKind, &str, TokenRefreshStage) -> TokenRefreshFailure + use<>
    {
        let status = response.status().as_u16();
        let request_id = response
            .headers()
            .get("x-request-id")
            .filter(|value| value.len() <= 128)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let configured_proxy = self.configured_proxy;
        move |kind, code, stage| {
            TokenRefreshFailure::new(kind, code)
                .with_stage(stage)
                .with_response(status, request_id.as_deref(), configured_proxy)
        }
    }

    pub(super) fn refresh_send_failure(
        &self,
        kind: OAuthClientKind,
        error: HttpSendError,
        issue: Option<HttpConnectIssue>,
    ) -> TokenRefreshFailure {
        // No redirects or retries on this client. Only setup failures prove non-delivery.
        let mut failure = match error {
            HttpSendError::Transport {
                phase: HttpTransportPhase::Exchange,
                ..
            } => TokenRefreshFailure::new(TokenRefreshFailureKind::Transient, "transport")
                .with_stage(TokenRefreshStage::Transport),
            _ if kind != OAuthClientKind::Siwc => TokenRefreshFailure::before_send("transport"),
            HttpSendError::Admission(_) | HttpSendError::Stale => {
                TokenRefreshFailure::before_send("siwc_refresh_admission_unavailable")
            }
            HttpSendError::Transport {
                phase: HttpTransportPhase::Build,
                ..
            } => TokenRefreshFailure::before_send("siwc_refresh_request_invalid"),
            HttpSendError::Transport {
                phase: HttpTransportPhase::Connect,
                ..
            } => TokenRefreshFailure::before_send("siwc_refresh_connect_failed"),
        };
        failure.send_error = Some(error);
        failure.connect_issue = issue;
        failure.configured_proxy = Some(self.configured_proxy);
        failure
    }

    fn parse_tokens(
        &self,
        token_response_body: &[u8],
        now_ms: u64,
    ) -> Result<OAuthTokenSet, OAuthError> {
        let tokens = parse_token_response(token_response_body, now_ms)?;
        self.kind
            .validate_token_hints(tokens.id_token(), Some(tokens.access_token()))
            .map_err(|_| OAuthError::new(OAuthErrorCode::InvalidResponse, false))?;
        Ok(tokens)
    }

    pub(super) fn token_endpoint(&self) -> Url {
        let mut endpoint = self.token_endpoint.clone();
        if self.kind == OAuthClientKind::ExcelBps {
            endpoint.query_pairs_mut().append_pair("unified", "true");
        }
        endpoint
    }
}

pub(super) fn oauth_http_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        // A connect failure must not hide an earlier exchange of a rotating grant.
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        // DNS, TCP, proxy and TLS setup should time out before the exchange deadline.
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .user_agent(codex_user_agent_default())
}

impl TokenRefreshAdapter for CodexOAuthClient {
    fn refresh<'a>(
        &'a self,
        account_id: &'a str,
        refresh_token: &'a str,
        now_ms: u64,
    ) -> Pin<Box<dyn Future<Output = Result<TokenRefresh, TokenRefreshFailure>> + Send + 'a>> {
        Box::pin(async move {
            let tokens = self
                .exchange_refresh_token_for_account(refresh_token, now_ms, account_id)
                .await?;
            TokenRefresh::from_material(tokens.tokens).map_err(|_| {
                TokenRefreshFailure::new(TokenRefreshFailureKind::Transient, "invalid_response")
            })
        })
    }
}

#[cfg(test)]
mod tests;
