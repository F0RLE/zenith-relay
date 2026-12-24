use super::{
    CodexIdentityEnvelope, codex_user_agent_default, codex_user_agent_for_device,
    configured_codex_client_version, is_agent_identity_task_invalid_response,
};
use crate::ProxyConfig;
use crate::scheduler::refresh::http::ManagementHttpScope;
use reqwest::{
    header::{AUTHORIZATION, HeaderValue, USER_AGENT},
    redirect::Policy,
};
use std::time::Duration;
use url::Url;

mod basis_points;
mod failure;
mod parse;
mod request;
pub use basis_points::{
    BASIS_POINTS_ACCESS_ENDPOINT, BasisPointsCatalogDiagnostics, BasisPointsModelAccess,
    BasisPointsModelDiagnostic, BasisPointsModelOutcome, MAX_BASIS_POINTS_ACCESS_BYTES,
    basis_points_access_url, parse_basis_points_model_access,
    parse_basis_points_model_access_with_diagnostics,
};
pub(crate) use basis_points::{BasisPointsModel, normalize_basis_points_reasoning_effort};
pub use failure::{ModelDiscoveryFailure, ModelDiscoveryFailureCode};

pub const CODEX_MODELS_ENDPOINT: &str = "https://chatgpt.com/backend-api/codex/models";

const MAX_ACCOUNT_ID_BYTES: usize = 512;
const MAX_MODEL_SLUG_BYTES: usize = 256;
const MAX_MODELS: usize = 4_096;

#[derive(Clone, Debug)]
pub struct AccountModelsDiscovery {
    pub models: Vec<String>,
    pub basis_points_diagnostics: Option<BasisPointsCatalogDiagnostics>,
}

#[derive(Clone)]
pub struct AccountModelsClient {
    http: reqwest::Client,
    endpoint: Url,
    endpoint_is_custom: bool,
    scope: ManagementHttpScope,
    client_kind: super::OAuthClientKind,
    device_identity: super::AccountDeviceIdentity,
}

impl AccountModelsClient {
    pub fn new_with_proxy(proxy: Option<&ProxyConfig>) -> Result<Self, ModelDiscoveryFailure> {
        let user_agent = codex_user_agent_default();
        Self::new_with_proxy_and_timeout_and_user_agent(proxy, Duration::from_secs(20), &user_agent)
    }

    pub fn new_with_proxy_and_timeout_and_user_agent(
        proxy: Option<&ProxyConfig>,
        request_timeout: Duration,
        user_agent: &str,
    ) -> Result<Self, ModelDiscoveryFailure> {
        let endpoint = Url::parse(CODEX_MODELS_ENDPOINT)
            .map_err(|_| ModelDiscoveryFailure::new(ModelDiscoveryFailureCode::InvalidEndpoint))?;
        Self::with_endpoint_proxy_timeout_and_user_agent(
            endpoint,
            proxy,
            request_timeout,
            user_agent,
        )
    }

    #[cfg(test)]
    pub fn with_endpoint(endpoint: Url) -> Result<Self, ModelDiscoveryFailure> {
        let user_agent = codex_user_agent_default();
        let mut client = Self::with_endpoint_proxy_timeout_and_user_agent(
            endpoint,
            None,
            Duration::from_secs(10),
            &user_agent,
        )?;
        client.endpoint_is_custom = true;
        Ok(client)
    }

    fn with_endpoint_proxy_timeout_and_user_agent(
        endpoint: Url,
        proxy: Option<&ProxyConfig>,
        request_timeout: Duration,
        user_agent: &str,
    ) -> Result<Self, ModelDiscoveryFailure> {
        parse::validate_endpoint(&endpoint)?;
        let builder = reqwest::Client::builder()
            .redirect(Policy::none())
            .timeout(request_timeout)
            .user_agent(user_agent);
        let http = match proxy {
            Some(proxy) => proxy.apply(builder),
            None => builder,
        }
        .build()
        .map_err(|_| ModelDiscoveryFailure::new(ModelDiscoveryFailureCode::InvalidEndpoint))?;
        Ok(Self {
            http,
            endpoint,
            endpoint_is_custom: false,
            scope: ManagementHttpScope::default(),
            client_kind: super::OAuthClientKind::Codex,
            device_identity: super::AccountDeviceIdentity::new("unbound-model-discovery"),
        })
    }

    pub fn with_oauth_client_kind(mut self, kind: super::OAuthClientKind) -> Self {
        if self.client_kind != kind && !self.endpoint_is_custom {
            self.endpoint = Url::parse(match kind {
                super::OAuthClientKind::ExcelBps => BASIS_POINTS_ACCESS_ENDPOINT,
                super::OAuthClientKind::Codex => CODEX_MODELS_ENDPOINT,
                super::OAuthClientKind::Siwc => "https://api.openai.com/v1/models",
            })
            .expect("constant HTTPS endpoint");
        }
        self.client_kind = kind;
        self
    }

    pub fn with_account_device_identity(
        mut self,
        device_identity: super::AccountDeviceIdentity,
    ) -> Self {
        self.device_identity = device_identity;
        self
    }

    pub fn with_http_scope(mut self, scope: ManagementHttpScope) -> Self {
        self.scope = scope;
        self
    }

    pub async fn discover(
        &self,
        access_token: &str,
        chatgpt_account_id: &str,
        client_version: &str,
    ) -> Result<Vec<String>, ModelDiscoveryFailure> {
        parse::validate_access_token(access_token)?;
        let mut authorization =
            HeaderValue::from_str(&format!("Bearer {access_token}")).map_err(|_| {
                ModelDiscoveryFailure::new(ModelDiscoveryFailureCode::InvalidAccessToken)
            })?;
        authorization.set_sensitive(true);
        self.discover_authorized(authorization, chatgpt_account_id, client_version)
            .await
    }

    pub async fn discover_authorized(
        &self,
        authorization: HeaderValue,
        chatgpt_account_id: &str,
        client_version: &str,
    ) -> Result<Vec<String>, ModelDiscoveryFailure> {
        self.discover_authorized_with_diagnostics(
            authorization,
            chatgpt_account_id,
            client_version,
            false,
        )
        .await
        .map(|discovery| discovery.models)
    }

    pub async fn discover_authorized_with_diagnostics(
        &self,
        authorization: HeaderValue,
        chatgpt_account_id: &str,
        client_version: &str,
        collect_diagnostics: bool,
    ) -> Result<AccountModelsDiscovery, ModelDiscoveryFailure> {
        parse::validate_account_id(chatgpt_account_id)?;
        let basis_points = self.client_kind == super::OAuthClientKind::ExcelBps;
        let siwc = self.client_kind == super::OAuthClientKind::Siwc;
        let mut request_url = self.endpoint.clone();
        if basis_points {
            request_url
                .query_pairs_mut()
                .append_pair("include_models", "true");
        } else if !siwc {
            parse::validate_client_version(client_version)?;
            request_url
                .query_pairs_mut()
                .append_pair("client_version", client_version);
        }
        let request = self
            .http
            .get(request_url)
            .header(AUTHORIZATION, authorization);
        let request = if basis_points {
            request
                .headers(super::basis_points_headers(
                    chatgpt_account_id,
                    None,
                    None,
                    Some(&self.device_identity),
                ))
                .timeout(Duration::from_secs(5))
        } else if siwc {
            let user_agent = codex_user_agent_for_device(
                &self.device_identity,
                &configured_codex_client_version(),
            );
            request.header(USER_AGENT, user_agent)
        } else {
            CodexIdentityEnvelope::for_account_device(
                chatgpt_account_id,
                client_version,
                self.device_identity.clone(),
            )
            .map_err(|_| ModelDiscoveryFailure::new(ModelDiscoveryFailureCode::InvalidAccountId))?
            .apply(request)
        };
        let (status, retry_after_ms, models_response_body) =
            self.read_response(request, basis_points).await?;
        if !status.is_success() {
            let mut failure = ModelDiscoveryFailure::from_http_status(status, retry_after_ms);
            if is_agent_identity_task_invalid_response(status.as_u16(), &models_response_body) {
                failure.code = ModelDiscoveryFailureCode::AgentTaskInvalid;
            }
            return Err(failure);
        }

        let (models, basis_points_diagnostics) = if basis_points && collect_diagnostics {
            let (access, diagnostics) =
                parse_basis_points_model_access_with_diagnostics(&models_response_body)?;
            (access.model_ids(), Some(diagnostics))
        } else if basis_points {
            (
                parse_basis_points_model_access(&models_response_body)?.model_ids(),
                None,
            )
        } else if siwc {
            (parse::parse_siwc_models(&models_response_body)?, None)
        } else {
            (parse::parse_models(&models_response_body)?, None)
        };
        Ok(AccountModelsDiscovery {
            models,
            basis_points_diagnostics,
        })
    }
}

#[cfg(test)]
mod tests;
