use super::{
    ProviderSource, SourceProtocolBinding, SourceProtocolBindingKey, WireApi, normalized_base_url,
};
use crate::{Error, Result, UpstreamProtocol};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue};
use std::fmt;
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
    pub(crate) base_url: Url,
    pub(crate) responses_url: Url,
    pub(crate) chat_completions_url: Url,
    pub(crate) messages_url: Url,
    models_url: Url,
    gemini_models_url: Url,
    bearer_authorization: HeaderValue,
    messages_api_key: HeaderValue,
    messages_version: HeaderValue,
    protocol_bindings: Vec<SourceProtocolBinding>,
    pub(crate) proxy: Option<crate::ProxyConfig>,
}

impl SourceConnector {
    pub fn new(source: &ProviderSource, bindings: &[SourceProtocolBinding]) -> Result<Self> {
        Self::with_owned_bindings(source, bindings.to_vec())
    }

    pub(crate) fn with_owned_bindings(
        source: &ProviderSource,
        protocol_bindings: Vec<SourceProtocolBinding>,
    ) -> Result<Self> {
        let base_url = normalized_base_url(&source.base_url)?;
        let mut bearer_authorization = HeaderValue::from_str(&format!("Bearer {}", source.api_key))
            .map_err(|_| {
                Error::Validation("source API key contains invalid header characters".to_string())
            })?;
        bearer_authorization.set_sensitive(true);
        let mut messages_api_key = HeaderValue::from_str(&source.api_key).map_err(|_| {
            Error::Validation("source API key contains invalid header characters".to_string())
        })?;
        messages_api_key.set_sensitive(true);
        let proxy = source
            .proxy_url
            .as_deref()
            .map(str::trim)
            .filter(|proxy_url| !proxy_url.is_empty())
            .map(crate::ProxyConfig::parse)
            .transpose()
            .map_err(|message| Error::Validation(message.to_string()))?;
        Ok(Self {
            id: source.id.clone(),
            base_url: base_url.clone(),
            responses_url: base_url
                .join("responses")
                .map_err(|_| Error::Validation("source responses URL is invalid".to_string()))?,
            chat_completions_url: base_url.join("chat/completions").map_err(|_| {
                Error::Validation("source chat completions URL is invalid".to_string())
            })?,
            messages_url: base_url
                .join("messages")
                .map_err(|_| Error::Validation("source messages URL is invalid".to_string()))?,
            models_url: base_url
                .join(if deepseek_messages_root(&base_url) {
                    "/models"
                } else {
                    "models"
                })
                .map_err(|_| Error::Validation("source models URL is invalid".to_string()))?,
            gemini_models_url: gemini_models_endpoint(&base_url).ok_or_else(|| {
                Error::Validation("source Gemini models URL is invalid".to_string())
            })?,
            bearer_authorization,
            messages_api_key,
            messages_version: HeaderValue::from_static("2023-06-01"),
            protocol_bindings,
            proxy,
        })
    }

    /// Build the same connector below the conventional OpenAI `/v1` root.
    /// This is used only after an explicit root `/models` request returned
    /// 404; it is never a general URL guess for native non-OpenAI protocols.
    pub(crate) fn with_appended_v1(&self, bindings: &[SourceProtocolBinding]) -> Option<Self> {
        if self.base_url.path() != "/" {
            return None;
        }
        let mut base_url = self.base_url.clone();
        base_url.set_path("/v1/");
        Some(Self {
            id: self.id.clone(),
            responses_url: base_url.join("responses").ok()?,
            chat_completions_url: base_url.join("chat/completions").ok()?,
            messages_url: base_url.join("messages").ok()?,
            models_url: base_url.join("models").ok()?,
            gemini_models_url: gemini_models_endpoint(&base_url)?,
            base_url,
            bearer_authorization: self.bearer_authorization.clone(),
            messages_api_key: self.messages_api_key.clone(),
            messages_version: self.messages_version.clone(),
            protocol_bindings: bindings.to_vec(),
            proxy: self.proxy.clone(),
        })
    }

    pub(crate) fn with_messages_version(mut self, version: &'static str) -> Self {
        self.messages_version = HeaderValue::from_static(version);
        self
    }

    pub fn authorization(&self, wire_api: WireApi) -> (HeaderName, HeaderValue) {
        match wire_api {
            WireApi::Messages => (
                HeaderName::from_static("x-api-key"),
                self.messages_api_key.clone(),
            ),
            WireApi::Responses | WireApi::ChatCompletions => {
                (AUTHORIZATION, self.bearer_authorization.clone())
            }
            WireApi::Gemini | WireApi::GeminiInteractions => (
                HeaderName::from_static("x-goog-api-key"),
                self.messages_api_key.clone(),
            ),
        }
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
        match binding.upstream_protocol() {
            UpstreamProtocol::Responses => Some(self.responses_url.clone()),
            UpstreamProtocol::ChatCompletions => Some(self.chat_completions_url.clone()),
            UpstreamProtocol::Messages => Some(self.messages_url.clone()),
            UpstreamProtocol::GeminiGenerateContent => self.gemini_endpoint(model, stream),
            UpstreamProtocol::GeminiInteractions => {
                let base = &self.base_url;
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
        let request = client.get(endpoint);
        if deepseek_messages_root(&self.base_url)
            && binding.upstream_protocol() == UpstreamProtocol::Messages
        {
            // Messages generation and the shared DeepSeek catalog use different auth.
            return request.header(AUTHORIZATION, self.bearer_authorization.clone());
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
        let mut headers = HeaderMap::new();
        if binding.upstream_protocol() == UpstreamProtocol::Messages {
            headers.insert(
                HeaderName::from_static("anthropic-version"),
                self.messages_version.clone(),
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
    fn gemini_bridge_uses_model_url_and_google_key_header() {
        let bindings = vec![SourceProtocolBinding {
            wire_api: WireApi::Responses,
            adapter: SourceAdapter::ResponsesToGemini,
            reasoning_mode: MessagesReasoningMode::Disabled,
            cache_write_ttl: Default::default(),
            model_ids: vec!["gemini-test".to_string()],
        }];
        let connector = SourceConnector::new(&source(), &bindings).unwrap();
        let (name, api_key) = connector.authorization_for_binding(&bindings[0]);
        assert_eq!(name, HeaderName::from_static("x-goog-api-key"));
        assert_eq!(api_key, "source-secret");
        assert_eq!(
            connector
                .endpoint(bindings[0].key(), "gemini-test", false)
                .unwrap()
                .as_str(),
            "https://api.example.test/v1/models/gemini-test:generateContent"
        );
        assert_eq!(
            connector
                .endpoint(bindings[0].key(), "gemini-test", true)
                .unwrap()
                .as_str(),
            "https://api.example.test/v1/models/gemini-test:streamGenerateContent?alt=sse"
        );
        assert!(
            connector
                .endpoint(bindings[0].key(), "../not-a-model", false)
                .is_none()
        );
    }

    #[test]
    fn native_gemini_uses_the_same_upstream_contract_without_bridge_state() {
        let bindings = vec![SourceProtocolBinding {
            wire_api: WireApi::Gemini,
            adapter: SourceAdapter::Native,
            reasoning_mode: MessagesReasoningMode::Disabled,
            cache_write_ttl: Default::default(),
            model_ids: vec!["gemini-test".to_string()],
        }];
        let connector = SourceConnector::new(&source(), &bindings).unwrap();
        let (name, value) = connector.authorization_for_binding(&bindings[0]);
        assert_eq!(name, HeaderName::from_static("x-goog-api-key"));
        assert_eq!(value, "source-secret");
        assert_eq!(
            bindings[0].adapter.upstream_protocol(bindings[0].wire_api),
            UpstreamProtocol::GeminiGenerateContent
        );
        assert_eq!(
            connector
                .endpoint(bindings[0].key(), "gemini-test", false)
                .unwrap()
                .as_str(),
            "https://api.example.test/v1/models/gemini-test:generateContent"
        );
        assert_eq!(
            connector
                .endpoint(bindings[0].key(), "gemini-test", true)
                .unwrap()
                .as_str(),
            "https://api.example.test/v1/models/gemini-test:streamGenerateContent?alt=sse"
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
