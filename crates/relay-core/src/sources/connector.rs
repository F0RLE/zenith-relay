use super::{
    ProviderSource, SourceProtocolBinding, SourceProtocolBindingKey, WireApi, normalized_base_url,
};
use crate::providers::keys::{MOONSHOT_CN_MESSAGES, MOONSHOT_MESSAGES};
use crate::providers::partner::{Provider, client, rpc};
use crate::{Error, Result, UpstreamProtocol};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue};
use std::{fmt, time::Duration};
use url::Url;

/// Source-local HTTP connector.
///
/// The connector owns only transport details that belong to a configured
/// source: endpoint construction, protocol-specific authentication, and model
/// membership. It deliberately does not translate request or response bodies;
/// that work stays in the protocol adapter core.
#[derive(Clone)]
pub struct SourceConnector {
    pub(crate) id: String,
    pub(super) base_url: Url,
    responses_url: Url,
    chat_completions_url: Url,
    messages_url: Url,
    models_url: Url,
    gemini_models_url: Url,
    headers: SourceHeaders,
    protocol_bindings: Vec<SourceProtocolBinding>,
    pub(crate) proxy: Option<crate::ProxyConfig>,
}

#[derive(Clone)]
struct SourceHeaders {
    bearer: HeaderValue,
    api_key: HeaderValue,
    messages_version: HeaderValue,
    partner: Option<crate::providers::partner::Provider>,
}

fn api_key_header_name(wire_api: WireApi) -> HeaderName {
    match wire_api {
        WireApi::Messages => HeaderName::from_static("x-api-key"),
        WireApi::Responses | WireApi::ChatCompletions => AUTHORIZATION,
        WireApi::Gemini | WireApi::GeminiInteractions => HeaderName::from_static("x-goog-api-key"),
    }
}

fn api_key_header_value(api_key: &str, bearer: bool) -> Result<HeaderValue> {
    let mut value = if bearer {
        HeaderValue::from_str(&format!("Bearer {api_key}"))
    } else {
        HeaderValue::from_str(api_key)
    }
    .map_err(|_| {
        Error::Validation("source API key contains invalid header characters".to_string())
    })?;
    value.set_sensitive(true);
    Ok(value)
}

/// Build the sensitive credential header for a selected upstream API.
pub fn source_api_key_header(
    wire_api: WireApi,
    api_key: &str,
) -> Result<(HeaderName, HeaderValue)> {
    source_api_key_header_for("", wire_api, api_key)
}

fn endpoint_header(base_url: &str, wire_api: WireApi) -> HeaderName {
    if wire_api == WireApi::Gemini && crate::providers::vertex::is_root(base_url) {
        return AUTHORIZATION;
    }
    let root = base_url.trim_end_matches('/');
    if wire_api == WireApi::Messages
        && matches!(
            root.strip_suffix("/messages").unwrap_or(root),
            crate::providers::openrouter::API_ROOT
                | crate::providers::device::API_ROOT
                | crate::providers::keys::META_API_ROOT
                | MOONSHOT_MESSAGES
                | MOONSHOT_CN_MESSAGES
        )
    {
        AUTHORIZATION
    } else {
        api_key_header_name(wire_api)
    }
}

/// Auxiliary requests must use the same issuer-specific header as generation.
pub fn source_api_key_header_for(
    base_url: &str,
    wire_api: WireApi,
    api_key: &str,
) -> Result<(HeaderName, HeaderValue)> {
    if let Some((provider, value)) = partner_token(base_url, wire_api, api_key)? {
        return Ok((AUTHORIZATION, partner_authorization(provider, value)?));
    }
    let name = endpoint_header(base_url, wire_api);
    let value = api_key_header_value(api_key, name == AUTHORIZATION)?;
    Ok((name, value))
}

fn partner_authorization(provider: Provider, token: &str) -> Result<HeaderValue> {
    if provider == Provider::Devin {
        let basic = zeroize::Zeroizing::new(format!("Basic {token}-{token}"));
        api_key_header_value(&basic, false)
    } else {
        api_key_header_value(token, true)
    }
}

fn partner_token<'a>(
    root: &str,
    wire: WireApi,
    key: &'a str,
) -> Result<Option<(crate::providers::partner::Provider, &'a str)>> {
    use crate::providers::partner;
    if !key.starts_with(partner::PREFIX) {
        return Ok(None);
    }
    partner::bearer(key)
        .filter(|(provider, _)| provider.accepts_wire(key, root, wire))
        .map(Some)
        .ok_or_else(|| Error::Validation("invalid authorization destination".into()))
}

impl SourceHeaders {
    fn new(source: &ProviderSource) -> Result<Self> {
        let api_key = source.api_key.as_str();
        let partner = partner_token(&source.base_url, source.wire_api, api_key)?;
        Ok(Self {
            bearer: match partner {
                Some((p, value)) => partner_authorization(p, value)?,
                None => api_key_header_value(api_key, true)?,
            },
            api_key: api_key_header_value(api_key, false)?,
            messages_version: HeaderValue::from_static(crate::providers::claude::DEFAULT_VERSION),
            partner: partner.map(|(p, _)| p),
        })
    }
}

impl SourceConnector {
    pub(crate) fn partner(&self) -> Option<Provider> {
        self.headers.partner
    }

    pub(crate) fn partner_credential(&self) -> &str {
        self.headers.api_key.to_str().unwrap_or_default()
    }

    pub(crate) fn claude_executor(
        &self,
        binding: SourceProtocolBindingKey,
    ) -> Option<crate::providers::claude::Executor> {
        crate::providers::claude::Executor::select_for_account(
            &self.messages_url,
            binding,
            self.headers.partner == Some(Provider::Claude),
            &self.id,
        )
    }

    pub(crate) fn rpc(&self) -> Option<rpc::Rpc<'_>> {
        self.headers.partner.and_then(|p| rpc::endpoint(p, false))?;
        rpc::Rpc::from_grant(self.headers.api_key.to_str().ok()?, &self.id)
    }

    pub(crate) fn validate_key_access(
        &self,
        access: crate::providers::keys::KeyAccess,
    ) -> Result<()> {
        let key = self
            .headers
            .api_key
            .to_str()
            .map_err(|_| Error::Validation("invalid provider credential".into()))?;
        access.validate_key(self.base_url.as_str(), key)?;
        access.validate_routes(self.base_url.as_str(), &self.protocol_bindings)
    }

    pub fn new(source: &ProviderSource, bindings: &[SourceProtocolBinding]) -> Result<Self> {
        Self::with_owned_bindings(source, bindings.to_vec())
    }

    pub(super) fn from_configured_bindings(
        source: &ProviderSource,
        bindings: &[SourceProtocolBinding],
    ) -> Result<Self> {
        source.validate()?;
        let bindings = super::normalize_source_protocol_bindings(
            bindings.to_vec(),
            source.wire_api,
            &source.models,
        )?;
        Self::with_owned_bindings(source, bindings)
    }

    pub(crate) fn with_owned_bindings(
        source: &ProviderSource,
        protocol_bindings: Vec<SourceProtocolBinding>,
    ) -> Result<Self> {
        let base_url = normalized_base_url(&source.base_url)?;
        let headers = SourceHeaders::new(source)?;
        if let Some(provider) = headers.partner
            && protocol_bindings.iter().any(|b| {
                !provider.accepts_wire(
                    &source.api_key,
                    &source.base_url,
                    b.upstream_protocol().wire_api(),
                )
            })
        {
            return Err(Error::Validation(
                "unexpected authorization protocol".into(),
            ));
        }
        let proxy = source
            .proxy_url
            .as_deref()
            .map(str::trim)
            .filter(|proxy_url| !proxy_url.is_empty())
            .map(crate::ProxyConfig::parse)
            .transpose()
            .map_err(|message| Error::Validation(message.to_string()))?;
        Self::for_root(
            source.id.clone(),
            base_url,
            headers,
            protocol_bindings,
            proxy,
        )
    }

    fn for_root(
        id: String,
        base_url: Url,
        headers: SourceHeaders,
        protocol_bindings: Vec<SourceProtocolBinding>,
        proxy: Option<crate::ProxyConfig>,
    ) -> Result<Self> {
        Ok(Self {
            id,
            responses_url: base_url
                .join("responses")
                .map_err(|_| Error::Validation("source responses URL is invalid".to_string()))?,
            chat_completions_url: base_url.join("chat/completions").map_err(|_| {
                Error::Validation("source chat completions URL is invalid".to_string())
            })?,
            messages_url: base_url
                .join(if headers.partner == Some(Provider::Copilot) {
                    "/v1/messages"
                } else {
                    "messages"
                })
                .map_err(|_| Error::Validation("source messages URL is invalid".to_string()))?,
            models_url: base_url
                .join(if crate::providers::vertex::is_root(base_url.as_str()) {
                    "/v1beta1/publishers/google/models"
                } else if headers.partner == Some(Provider::Copilot)
                    || deepseek_messages_root(&base_url)
                {
                    // Hosted Copilot Messages is approved at /v1/messages,
                    // but the account catalog is always at the origin root.
                    "/models"
                } else if moonshot_messages_root(&base_url) {
                    "/v1/models"
                } else {
                    "models"
                })
                .map_err(|_| Error::Validation("source models URL is invalid".to_string()))?,
            gemini_models_url: gemini_models_endpoint(&base_url).ok_or_else(|| {
                Error::Validation("source Gemini models URL is invalid".to_string())
            })?,
            base_url,
            headers,
            protocol_bindings,
            proxy,
        })
    }

    /// Build the same connector below the conventional OpenAI `/v1` root.
    /// This is used only after an explicit root `/models` request returned
    /// 404; it is never a general URL guess for native non-OpenAI protocols.
    pub(super) fn with_appended_v1(&self, protocol: UpstreamProtocol) -> Option<Self> {
        if self.headers.partner.is_some()
            || self.base_url.path() != "/"
            || !matches!(
                protocol,
                UpstreamProtocol::Responses | UpstreamProtocol::ChatCompletions
            )
        {
            return None;
        }
        let mut base_url = self.base_url.clone();
        base_url.set_path("/v1/");
        Self::for_root(
            self.id.clone(),
            base_url,
            self.headers.clone(),
            self.protocol_bindings.clone(),
            self.proxy.clone(),
        )
        .ok()
    }

    pub(super) fn management_client(
        &self,
        connect_timeout: Duration,
        timeout: Duration,
    ) -> Result<reqwest::Client> {
        let builder = reqwest::Client::builder()
            .connect_timeout(connect_timeout)
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none());
        let builder = match &self.proxy {
            Some(proxy) => proxy.apply(builder),
            None => builder,
        };
        Ok(builder.build()?)
    }

    pub(crate) fn with_messages_version(mut self, version: &'static str) -> Self {
        self.headers.messages_version = HeaderValue::from_static(version);
        self
    }

    pub fn authorization(&self, wire_api: WireApi) -> (HeaderName, HeaderValue) {
        // Some issuers accept the Messages body with their own bearer credential.
        // Keep Anthropic's header on other origins, including compatible URLs.
        let name = if self.headers.partner.is_some() {
            AUTHORIZATION
        } else {
            endpoint_header(self.base_url.as_str(), wire_api)
        };
        let value = if name == AUTHORIZATION {
            &self.headers.bearer
        } else {
            &self.headers.api_key
        };
        (name, value.clone())
    }

    pub fn endpoint(
        &self,
        binding_key: SourceProtocolBindingKey,
        model: &str,
        stream: bool,
    ) -> Option<Url> {
        let binding = self.binding_for(binding_key)?;
        self.endpoint_for_binding(binding, model, stream)
    }

    pub(crate) fn endpoint_for_binding(
        &self,
        binding: &SourceProtocolBinding,
        model: &str,
        stream: bool,
    ) -> Option<Url> {
        if let Some(endpoint) = self.headers.partner.and_then(|p| rpc::endpoint(p, stream)) {
            return Url::parse(endpoint).ok();
        }
        if self.headers.partner == Some(Provider::GrokBuild)
            && binding.upstream_protocol() == UpstreamProtocol::Responses
        {
            // OAuth Grok CLI HTTP chat uses the CLI chat proxy. API-key
            // sources keep their configured `api.x.ai` root.
            return Url::parse(&format!(
                "{}/responses",
                crate::providers::keys::XAI_CLI_CHAT_ROOT
            ))
            .ok();
        }
        match binding.upstream_protocol() {
            UpstreamProtocol::Responses => Some(self.responses_url.clone()),
            UpstreamProtocol::ChatCompletions => Some(self.chat_completions_url.clone()),
            UpstreamProtocol::Messages => Some(self.messages_url.clone()),
            UpstreamProtocol::GeminiGenerateContent => self.gemini_endpoint(model, stream),
            UpstreamProtocol::GeminiInteractions => {
                let base = &self.base_url;
                if self.headers.partner == Some(crate::providers::partner::Provider::GoogleUltra) {
                    return base.join("./interactions:createPerUserQuota").ok();
                }
                let path = match (base.host_str(), base.path()) {
                    (Some("generativelanguage.googleapis.com"), "/") => "/v1/interactions",
                    _ => "interactions",
                };
                base.join(path).ok()
            }
        }
    }

    fn gemini_endpoint(&self, model: &str, stream: bool) -> Option<Url> {
        let model_id = model.strip_prefix("models/").unwrap_or(model);
        if model_id.is_empty()
            || !model_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        {
            return None;
        }
        let mut url = self.gemini_models_url.clone();
        {
            let mut segments = url.path_segments_mut().ok()?;
            segments.pop_if_empty().push(model_id);
        }
        let path = format!(
            "{}:{}",
            url.path(),
            if stream {
                "streamGenerateContent"
            } else {
                "generateContent"
            }
        );
        url.set_path(&path);
        if stream {
            url.query_pairs_mut().append_pair("alt", "sse");
        }
        Some(url)
    }

    pub(crate) fn models_endpoint_for_binding(&self, binding: &SourceProtocolBinding) -> &Url {
        if crate::providers::vertex::is_root(self.base_url.as_str()) {
            return &self.models_url;
        }
        match binding.upstream_protocol() {
            UpstreamProtocol::GeminiGenerateContent | UpstreamProtocol::GeminiInteractions => {
                &self.gemini_models_url
            }
            _ => &self.models_url,
        }
    }

    pub(crate) fn model_catalog_request(
        &self,
        client: &reqwest::Client,
        binding: &SourceProtocolBinding,
        endpoint: Url,
    ) -> reqwest::RequestBuilder {
        if let Some(rpc) = self.rpc() {
            return rpc
                .catalog(client)
                .header(AUTHORIZATION, self.headers.bearer.clone());
        }
        let request = client.get(endpoint);
        if (deepseek_messages_root(&self.base_url) || moonshot_messages_root(&self.base_url))
            && binding.upstream_protocol() == UpstreamProtocol::Messages
        {
            // The shared OpenAI catalog is not an Anthropic endpoint.
            return request.header(AUTHORIZATION, self.headers.bearer.clone());
        }
        let (name, value) = self.authorization_for_binding(binding);
        request
            .headers(self.protocol_headers_for_binding(binding))
            .header(name, value)
    }

    pub fn canonical_model_for(
        &self,
        binding_key: SourceProtocolBindingKey,
        model: &str,
    ) -> Option<String> {
        self.binding_for(binding_key)?
            .canonical_model(model)
            .map(str::to_owned)
    }

    pub fn binding_for(
        &self,
        binding_key: SourceProtocolBindingKey,
    ) -> Option<&SourceProtocolBinding> {
        self.protocol_bindings
            .iter()
            .find(|binding| binding.key() == binding_key)
    }

    pub fn authorization_for_binding(
        &self,
        binding: &SourceProtocolBinding,
    ) -> (HeaderName, HeaderValue) {
        self.authorization(binding.upstream_protocol().wire_api())
    }

    /// Returns headers required by the selected upstream wire contract.
    ///
    /// Authentication stays separate because the runtime may refresh account
    /// credentials before a request is sent. Keeping protocol headers here
    /// means gateway execution does not need to know whether a source route is
    /// native Responses, native Messages, or a bridge.
    pub fn protocol_headers_for_binding(&self, binding: &SourceProtocolBinding) -> HeaderMap {
        let mut headers = self
            .headers
            .partner
            .map(|provider| {
                client::grant_headers(
                    provider,
                    self.headers.api_key.to_str().unwrap_or_default(),
                    &self.id,
                )
            })
            .unwrap_or_default();
        if binding.upstream_protocol() == UpstreamProtocol::Messages {
            headers.insert(
                HeaderName::from_static("anthropic-version"),
                self.headers.messages_version.clone(),
            );
        }
        if self.headers.partner == Some(Provider::GoogleUltra) {
            headers.insert(
                HeaderName::from_static("api-revision"),
                HeaderValue::from_static(client::GEMINI_INTERACTIONS_API_REVISION),
            );
        }
        headers
    }

    pub fn protocol_headers(&self, binding_key: SourceProtocolBindingKey) -> Option<HeaderMap> {
        self.binding_for(binding_key)
            .map(|binding| self.protocol_headers_for_binding(binding))
    }

    pub fn models_for(&self, binding_key: SourceProtocolBindingKey) -> Option<&[String]> {
        self.binding_for(binding_key)
            .map(|binding| binding.model_ids.as_slice())
    }

    pub fn protocol_bindings(&self) -> &[SourceProtocolBinding] {
        &self.protocol_bindings
    }
}

fn deepseek_messages_root(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("api.deepseek.com")
        && url.port_or_known_default() == Some(443)
        && url.path() == "/anthropic/v1/"
}

fn moonshot_messages_root(url: &Url) -> bool {
    matches!(
        url.as_str().trim_end_matches('/'),
        MOONSHOT_MESSAGES | MOONSHOT_CN_MESSAGES
    )
}

fn gemini_models_endpoint(base_url: &Url) -> Option<Url> {
    let mut root = base_url.clone();
    if let Some(service) = root
        .host_str()
        .and_then(super::services::Service::from_host)
    {
        service.normalize_gemini_api_root(&mut root);
    }
    root.join("models").ok()
}

impl fmt::Debug for SourceConnector {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SourceConnector")
            .field("id", &self.id)
            .field("base_url", &self.base_url)
            .field("responses_url", &self.responses_url)
            .field("chat_completions_url", &self.chat_completions_url)
            .field("messages_url", &self.messages_url)
            .field("authorization", &"[redacted]")
            .field("protocol_bindings", &self.protocol_bindings)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MessagesReasoningMode, SourceAdapter};

    fn source() -> ProviderSource {
        ProviderSource {
            id: "source-1".to_string(),
            name: "Synthetic source".to_string(),
            base_url: "https://api.example.test/v1".to_string(),
            api_key: "source-secret".to_string(),
            proxy_url: None,
            wire_api: WireApi::Responses,
            models: vec!["responses-model".to_string(), "messages-model".to_string()],
        }
    }

    #[test]
    fn relay_fast_builds_generation_urls_on_the_documented_api_roots() {
        use WireApi::{ChatCompletions, Gemini, Messages, Responses};
        for url in [
            "https://relay.fast/v1",
            "https://direct.relay-fast.com",
            "https://ru.relay-fast.com/v1beta",
        ] {
            let mut source = source();
            source.base_url = url.into();
            let connector = SourceConnector::new(&source, &[]).unwrap();
            for (wire, path, key_header) in [
                (
                    Gemini,
                    "/v1beta/models/responses-model:generateContent",
                    "x-goog-api-key",
                ),
                (Messages, "/v1/messages", "x-api-key"),
                (Responses, "/v1/responses", "authorization"),
                (ChatCompletions, "/v1/chat/completions", "authorization"),
            ] {
                // An explicitly selected Gemini root doesn't rewrite its other paths.
                if url.ends_with("/v1beta") && wire != Gemini {
                    continue;
                }
                let binding = SourceProtocolBinding::legacy(wire, &source.models);
                let endpoint = connector
                    .endpoint_for_binding(&binding, &source.models[0], false)
                    .unwrap();
                assert_eq!(endpoint.path(), path);
                assert_eq!(endpoint.origin(), Url::parse(url).unwrap().origin());
                assert_eq!(connector.authorization_for_binding(&binding).0, key_header);
                if wire == Gemini {
                    let endpoint = connector
                        .endpoint_for_binding(&binding, &source.models[0], true)
                        .unwrap();
                    assert_eq!(
                        endpoint.path(),
                        "/v1beta/models/responses-model:streamGenerateContent"
                    );
                    assert_eq!(endpoint.query(), Some("alt=sse"));
                }
            }
        }
    }

    #[test]
    fn messages_uses_only_the_origin_bound_bearer_for_catalog_and_generation() {
        let binding = SourceProtocolBinding::legacy(WireApi::Messages, &["demo".into()]);
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for (base, bearer) in [
            (crate::providers::openrouter::API_ROOT, true),
            ("https://openrouter.ai/api/v1/messages", true),
            ("https://openrouter.ai/v1/messages", false),
            ("https://openrouter.ai.example.test/api/v1", false),
            (crate::providers::device::API_ROOT, true),
            (crate::providers::keys::HF_MESSAGES, true),
            (
                "https://router.huggingface.co.example.test/v1/messages",
                false,
            ),
            (crate::providers::keys::META_API_ROOT, true),
            ("https://api.meta.ai/v1/messages", true),
            ("https://api.meta.ai.example.test/v1", false),
            ("https://api.moonshot.cn/anthropic/v1/messages", true),
            ("https://api.moonshot.ai/anthropic/v1", true),
            ("https://api.moonshot.ai.example.test/anthropic/v1", false),
            ("https://api.moonshot.ai/v1", false),
            ("https://api.anthropic.com/v1", false),
        ] {
            let mut source = source();
            source.base_url = base.into();
            let connector = SourceConnector::new(&source, std::slice::from_ref(&binding)).unwrap();
            let (header, value) = connector.authorization_for_binding(&binding);
            assert_eq!(header == AUTHORIZATION, bearer);
            assert!(value.is_sensitive());
            let request = connector
                .model_catalog_request(
                    &client,
                    &binding,
                    connector.models_endpoint_for_binding(&binding).clone(),
                )
                .build()
                .unwrap();
            assert_eq!(request.headers().get(&header), Some(&value));
            assert_eq!(request.headers().contains_key("x-api-key"), !bearer);
            assert_eq!(request.headers().contains_key(AUTHORIZATION), bearer);
            if base.starts_with(MOONSHOT_MESSAGES) || base.starts_with(MOONSHOT_CN_MESSAGES) {
                assert_eq!(request.url().path(), "/v1/models");
                assert_eq!(request.url().origin(), Url::parse(base).unwrap().origin());
                assert!(!request.headers().contains_key("anthropic-version"));
            }
            if bearer {
                assert_eq!(value, "Bearer source-secret");
                let url = connector
                    .endpoint_for_binding(&binding, "demo", false)
                    .unwrap();
                assert_eq!(
                    url.as_str(),
                    format!("{}/messages", base.trim_end_matches("/messages"))
                );
            }
        }
    }

    #[test]
    fn source_api_key_header_matches_the_cached_connector_header() {
        let source = source();
        let connector = SourceConnector::new(&source, &[]).unwrap();
        for (wire, name, value) in [
            (WireApi::Responses, "authorization", "Bearer source-secret"),
            (
                WireApi::ChatCompletions,
                "authorization",
                "Bearer source-secret",
            ),
            (WireApi::Messages, "x-api-key", "source-secret"),
            (WireApi::Gemini, "x-goog-api-key", "source-secret"),
            (
                WireApi::GeminiInteractions,
                "x-goog-api-key",
                "source-secret",
            ),
        ] {
            for (actual_name, actual_value) in [
                source_api_key_header(wire, &source.api_key).unwrap(),
                connector.authorization(wire),
            ] {
                assert_eq!(actual_name, name);
                assert_eq!(actual_value, value);
                assert!(actual_value.is_sensitive());
            }
            assert!(source_api_key_header(wire, "invalid\nsynthetic").is_err());
        }
    }

    #[test]
    fn google_ultra_protocol_headers_include_the_interactions_revision() {
        let mut source = source();
        source.api_key = format!(
            "{}google.ultra_pkce:synthetic-token",
            crate::providers::partner::PREFIX
        );
        source.base_url = "https://generativelanguage.googleapis.com/v1beta".into();
        source.wire_api = WireApi::GeminiInteractions;
        let binding =
            SourceProtocolBinding::legacy(WireApi::GeminiInteractions, &["gemini-test".into()]);
        let connector = SourceConnector::new(&source, std::slice::from_ref(&binding)).unwrap();
        let headers = connector.protocol_headers_for_binding(&binding);
        assert_eq!(
            headers
                .get("api-revision")
                .and_then(|value| value.to_str().ok()),
            Some(crate::providers::partner::client::GEMINI_INTERACTIONS_API_REVISION)
        );
    }

    #[test]
    fn connector_owns_protocol_headers_for_native_and_bridged_routes() {
        let bindings = vec![
            SourceProtocolBinding {
                wire_api: WireApi::Responses,
                adapter: SourceAdapter::Native,
                reasoning_mode: MessagesReasoningMode::Disabled,
                cache_write_ttl: Default::default(),
                model_ids: vec!["responses-model".to_string()],
            },
            SourceProtocolBinding {
                wire_api: WireApi::Responses,
                adapter: SourceAdapter::ResponsesToMessages,
                reasoning_mode: MessagesReasoningMode::Adaptive,
                cache_write_ttl: Default::default(),
                model_ids: vec!["messages-model".to_string()],
            },
        ];
        let connector = SourceConnector::new(&source(), &bindings).unwrap();

        assert!(
            connector
                .protocol_headers(bindings[0].key())
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            connector
                .protocol_headers(bindings[1].key())
                .unwrap()
                .get("anthropic-version")
                .and_then(|header_value| header_value.to_str().ok()),
            Some("2023-06-01")
        );
    }

    #[test]
    fn deepseek_messages_keeps_generation_and_catalog_contracts_separate() {
        let binding = SourceProtocolBinding {
            wire_api: WireApi::Messages,
            adapter: SourceAdapter::Native,
            reasoning_mode: MessagesReasoningMode::Adaptive,
            cache_write_ttl: Default::default(),
            model_ids: vec!["synthetic-model".into()],
        };
        let client = reqwest::Client::new();
        let mut source = source();
        for (host, official) in [("api.deepseek.com", true), ("example.test", false)] {
            let root = if official {
                "anthropic"
            } else {
                "anthropic/v1"
            };
            source.base_url = format!("https://{host}/{root}");
            let connector = SourceConnector::new(&source, std::slice::from_ref(&binding)).unwrap();
            let generation = connector.endpoint(binding.key(), "", false).unwrap();
            assert_eq!(generation.path(), "/anthropic/v1/messages");
            assert_eq!(connector.authorization_for_binding(&binding).0, "x-api-key");
            let url = connector.models_endpoint_for_binding(&binding).clone();
            let catalog = connector
                .model_catalog_request(&client, &binding, url)
                .build()
                .unwrap();
            if official {
                assert_eq!(catalog.url().path(), "/models");
                assert_eq!(catalog.headers()[AUTHORIZATION], "Bearer source-secret");
                assert!(catalog.headers()[AUTHORIZATION].is_sensitive());
                assert!(!catalog.headers().contains_key("x-api-key"));
                assert!(!catalog.headers().contains_key("anthropic-version"));
            } else {
                assert_eq!(catalog.url().path(), "/anthropic/v1/models");
                assert_eq!(catalog.headers()["x-api-key"], "source-secret");
                assert_eq!(catalog.headers()["anthropic-version"], "2023-06-01");
                assert!(!catalog.headers().contains_key(AUTHORIZATION));
            }
        }
    }

    #[test]
    fn native_and_bridged_gemini_use_the_same_generation_contract() {
        let bindings = [
            (WireApi::Gemini, SourceAdapter::Native),
            (WireApi::Responses, SourceAdapter::ResponsesToGemini),
        ]
        .map(|(wire_api, adapter)| SourceProtocolBinding {
            wire_api,
            adapter,
            reasoning_mode: MessagesReasoningMode::Disabled,
            cache_write_ttl: Default::default(),
            model_ids: vec!["gemini-test".to_string()],
        });
        let connector = SourceConnector::new(&source(), &bindings).unwrap();
        for binding in &bindings {
            assert_eq!(
                binding.upstream_protocol(),
                UpstreamProtocol::GeminiGenerateContent
            );
            let (name, api_key) = connector.authorization_for_binding(binding);
            assert_eq!(name, HeaderName::from_static("x-goog-api-key"));
            assert_eq!(api_key, "source-secret");
            assert_eq!(
                connector
                    .endpoint(binding.key(), "gemini-test", false)
                    .unwrap()
                    .as_str(),
                "https://api.example.test/v1/models/gemini-test:generateContent"
            );
            assert_eq!(
                connector
                    .endpoint(binding.key(), "gemini-test", true)
                    .unwrap()
                    .as_str(),
                "https://api.example.test/v1/models/gemini-test:streamGenerateContent?alt=sse"
            );
            assert!(
                connector
                    .endpoint(binding.key(), "../not-a-model", false)
                    .is_none()
            );
        }
    }

    #[test]
    fn grok_partner_generation_uses_cli_chat_proxy_while_api_keys_keep_xai_root() {
        use crate::providers::connectors::AccountConnector;
        let mut source = source();
        source.base_url = Provider::GrokBuild.route().unwrap().base_url.into();
        source.wire_api = WireApi::Responses;
        let binding = SourceProtocolBinding::legacy(WireApi::Responses, &source.models);
        source.api_key = format!(
            "{}{}:synthetic",
            crate::providers::partner::PREFIX,
            Provider::GrokBuild.connector_id()
        );
        let connector = SourceConnector::new(&source, std::slice::from_ref(&binding)).unwrap();
        assert_eq!(
            connector
                .endpoint(binding.key(), &source.models[0], false)
                .unwrap()
                .as_str(),
            "https://cli-chat-proxy.grok.com/v1/responses"
        );
        source.api_key = "synthetic-api-key".into();
        let connector = SourceConnector::new(&source, std::slice::from_ref(&binding)).unwrap();
        assert_eq!(
            connector
                .endpoint(binding.key(), &source.models[0], false)
                .unwrap()
                .as_str(),
            "https://api.x.ai/v1/responses"
        );
    }

    #[test]
    fn google_interactions_default_to_stable_v1_without_rewriting_explicit_versions() {
        let binding = SourceProtocolBinding {
            wire_api: WireApi::GeminiInteractions,
            adapter: SourceAdapter::Native,
            reasoning_mode: MessagesReasoningMode::Disabled,
            cache_write_ttl: Default::default(),
            model_ids: vec!["gemini-test".into()],
        };
        let mut source = source();
        for (url, path) in [
            (
                "https://generativelanguage.googleapis.com",
                "/v1/interactions",
            ),
            (
                "https://generativelanguage.googleapis.com/v1/interactions",
                "/v1/interactions",
            ),
            (
                "https://generativelanguage.googleapis.com/v1beta",
                "/v1beta/interactions",
            ),
            ("https://api.example.test", "/interactions"),
        ] {
            source.base_url = url.into();
            let connector = SourceConnector::new(&source, std::slice::from_ref(&binding)).unwrap();
            for stream in [false, true] {
                let endpoint = connector
                    .endpoint(binding.key(), "gemini-test", stream)
                    .unwrap();
                assert_eq!(endpoint.path(), path);
                assert!(endpoint.query().is_none());
            }
        }
    }
}
