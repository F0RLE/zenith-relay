use super::WireApi;
use url::Url;

#[derive(Clone, Copy)]
pub(super) enum Service {
    Zenith,
    RelayFast,
    OpenAi,
    OpenRouter,
    Anthropic,
    Gemini,
    Deepseek,
    Groq,
    HuggingFace,
    Meta,
    Mistral,
    Moonshot,
    KimiCode,
    MiniMax,
    SiliconFlow,
    Xai,
}

impl Service {
    pub(super) fn protocols(self, url: &Url) -> Vec<WireApi> {
        match self {
            // This service publishes all four generation endpoints. The model's
            // native contract is selected separately from the client's wire API.
            Self::Zenith => WireApi::ALL.to_vec(),
            Self::HuggingFace
                if url.as_str().trim_end_matches('/') == crate::providers::device::API_ROOT =>
            {
                vec![
                    WireApi::ChatCompletions,
                    WireApi::Responses,
                    WireApi::Messages,
                ]
            }
            Self::OpenRouter
                if url.as_str().trim_end_matches('/') == crate::providers::openrouter::API_ROOT =>
            {
                vec![
                    WireApi::Responses,
                    WireApi::ChatCompletions,
                    WireApi::Messages,
                ]
            }
            Self::Moonshot if public_https(url) && url.path().trim_end_matches('/') == "/v1" => {
                vec![WireApi::ChatCompletions, WireApi::Responses]
            }
            Self::MiniMax if url.as_str().trim_end_matches('/') == "https://api.minimax.io/v1" => {
                vec![WireApi::ChatCompletions, WireApi::Responses]
            }
            Self::Meta
                if url.as_str().trim_end_matches('/') == crate::providers::keys::META_API_ROOT =>
            {
                vec![
                    WireApi::Responses,
                    WireApi::ChatCompletions,
                    WireApi::Messages,
                ]
            }
            Self::KimiCode
                if url.scheme() == "https"
                    && url.port().is_none()
                    && matches!(url.path().trim_end_matches('/'), "/coding" | "/coding/v1") =>
            {
                vec![
                    WireApi::Messages,
                    WireApi::ChatCompletions,
                    WireApi::Responses,
                ]
            }
            Self::RelayFast if relay_fast_shared_root(url) => WireApi::ALL.to_vec(),
            _ => self.protocol(url).into_iter().collect(),
        }
    }

    /// A documented common endpoint for the models in the shared text catalog.
    pub(super) fn shared_catalog_protocol(self, url: &Url) -> Option<WireApi> {
        let root = url.as_str().trim_end_matches('/');
        ((matches!(self, Self::RelayFast) && relay_fast_shared_root(url))
            || matches!(
                root,
                crate::providers::openrouter::API_ROOT | crate::providers::device::API_ROOT
            ))
        .then_some(WireApi::ChatCompletions)
    }

    pub(super) fn from_host(host: &str) -> Option<Self> {
        match host {
            "api.zenithmarket.dev" => Some(Self::Zenith),
            "relay.fast" | "direct.relay-fast.com" | "ru.relay-fast.com" => Some(Self::RelayFast),
            "api.openai.com" => Some(Self::OpenAi),
            "openrouter.ai" => Some(Self::OpenRouter),
            "api.anthropic.com" => Some(Self::Anthropic),
            "generativelanguage.googleapis.com" => Some(Self::Gemini),
            "api.deepseek.com" => Some(Self::Deepseek),
            "api.groq.com" => Some(Self::Groq),
            "router.huggingface.co" => Some(Self::HuggingFace),
            "api.meta.ai" => Some(Self::Meta),
            "api.mistral.ai" => Some(Self::Mistral),
            "api.moonshot.ai" | "api.moonshot.cn" => Some(Self::Moonshot),
            "api.kimi.ai" | "api.kimi.com" => Some(Self::KimiCode),
            "api.minimax.io" | "api.minimaxi.com" => Some(Self::MiniMax),
            "api.siliconflow.cn" | "api.siliconflow.com" => Some(Self::SiliconFlow),
            "api.x.ai" | "us.api.x.ai" => Some(Self::Xai),
            _ => None,
        }
    }

    /// Published roots where the path selects a single protocol.
    pub(super) fn protocol_root(self, url: &Url) -> Option<WireApi> {
        let path = url.path().trim_end_matches('/');
        match (self, path.strip_suffix("/models").unwrap_or(path)) {
            (Self::RelayFast, "/v1beta") if public_https(url) => Some(WireApi::Gemini),
            (Self::Gemini, "/v1beta/openai") => Some(WireApi::ChatCompletions),
            (Self::Deepseek, "/anthropic" | "/anthropic/v1") => Some(WireApi::Messages),
            (Self::Moonshot, "/anthropic" | "/anthropic/v1") if public_https(url) => {
                Some(WireApi::Messages)
            }
            _ => None,
        }
    }

    pub(super) fn protocol(self, url: &Url) -> Option<WireApi> {
        if let Some(protocol) = self.protocol_root(url) {
            return Some(protocol);
        }
        let path = url.path().trim_end_matches('/');
        match self {
            Self::Deepseek if path.starts_with("/anthropic/") => Some(WireApi::Messages),
            Self::Zenith
            | Self::OpenAi
            | Self::OpenRouter
            | Self::Deepseek
            | Self::Groq
            | Self::Moonshot
            | Self::Meta
            | Self::Xai => Some(WireApi::Responses),
            Self::RelayFast => self.shared_catalog_protocol(url),
            Self::Anthropic => Some(WireApi::Messages),
            Self::Gemini => Some(WireApi::Gemini),
            Self::KimiCode if path == "/coding" || path.starts_with("/coding/") => {
                Some(WireApi::Messages)
            }
            Self::KimiCode => None,
            Self::MiniMax if path == "/anthropic" || path.starts_with("/anthropic/") => {
                Some(WireApi::Messages)
            }
            Self::MiniMax | Self::Mistral | Self::HuggingFace => Some(WireApi::ChatCompletions),
            Self::SiliconFlow => None,
        }
    }

    /// SDKs append `/v1` to these published roots; Relay joins endpoints itself.
    pub(super) fn normalize_api_root(self, url: &mut Url) {
        let path = match (self, url.path().trim_end_matches('/')) {
            (Self::RelayFast, "") if relay_fast_shared_root(url) => "/v1/",
            (Self::KimiCode, "/coding") => "/coding/v1/",
            (Self::MiniMax | Self::Deepseek | Self::Moonshot, "/anthropic") => "/anthropic/v1/",
            _ => return,
        };
        url.set_path(path);
    }

    /// Published Gemini endpoints can use a different root from OpenAI routes.
    /// Keep custom roots and explicitly selected Gemini versions intact.
    pub(super) fn normalize_gemini_api_root(self, url: &mut Url) {
        let path = match (self, url.path().trim_end_matches('/')) {
            (Self::Zenith, "" | "/v1") => "/v1beta/",
            (Self::RelayFast, _) if relay_fast_shared_root(url) => "/v1beta/",
            (Self::Gemini, "" | "/v1beta/openai") => "/v1beta/",
            _ => return,
        };
        url.set_path(path);
    }
}

fn public_https(url: &Url) -> bool {
    url.scheme() == "https" && url.port_or_known_default() == Some(443)
}

fn relay_fast_shared_root(url: &Url) -> bool {
    public_https(url) && matches!(url.path().trim_end_matches('/'), "" | "/v1" | "/v1/models")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextCacheContract {
    OpenAi,
    Xai,
    KimiCode,
}

impl TextCacheContract {
    pub(crate) fn for_endpoint(url: &Url) -> Option<Self> {
        if !public_https(url) {
            return None;
        }
        match (url.host_str()?, url.path()) {
            ("api.openai.com", "/v1/responses" | "/v1/chat/completions") => Some(Self::OpenAi),
            (
                "api.x.ai" | "us.api.x.ai" | "cli-chat-proxy.grok.com",
                "/v1/responses" | "/v1/chat/completions",
            ) => Some(Self::Xai),
            (
                "api.kimi.ai" | "api.kimi.com",
                "/coding/v1/responses" | "/coding/v1/chat/completions",
            ) => Some(Self::KimiCode),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_defaults_distinguish_provider_compatibility_roots() {
        for (raw, protocol, root) in [
            (
                "https://api.deepseek.com/anthropic",
                WireApi::Messages,
                "/anthropic/v1/",
            ),
            ("https://api.deepseek.com/v1", WireApi::Responses, "/v1/"),
            (
                "https://api.moonshot.cn/anthropic",
                WireApi::Messages,
                "/anthropic/v1/",
            ),
            (
                "https://api.moonshot.ai/anthropic/v1",
                WireApi::Messages,
                "/anthropic/v1/",
            ),
            (
                "https://generativelanguage.googleapis.com/v1beta/openai",
                WireApi::ChatCompletions,
                "/v1beta/openai/",
            ),
        ] {
            let url = Url::parse(raw).unwrap();
            let service = Service::from_host(url.host_str().unwrap()).unwrap();
            assert_eq!(service.protocol(&url), Some(protocol));
            assert_eq!(super::super::normalized_base_url(raw).unwrap().path(), root);
        }
    }

    #[test]
    fn cache_contract_requires_the_exact_public_text_endpoint() {
        for (raw, expected) in [
            (
                "https://api.openai.com/v1/chat/completions",
                Some(TextCacheContract::OpenAi),
            ),
            (
                "https://api.x.ai/v1/responses",
                Some(TextCacheContract::Xai),
            ),
            (
                "https://us.api.x.ai/v1/chat/completions",
                Some(TextCacheContract::Xai),
            ),
            (
                "https://cli-chat-proxy.grok.com/v1/responses",
                Some(TextCacheContract::Xai),
            ),
            (
                "https://api.kimi.ai/coding/v1/chat/completions",
                Some(TextCacheContract::KimiCode),
            ),
            (
                "https://api.kimi.com/coding/v1/responses",
                Some(TextCacheContract::KimiCode),
            ),
            ("https://api.kimi.ai/coding/v1/messages", None),
            ("https://api.kimi.ai/v1/responses", None),
            ("https://api.kimi.com:8443/coding/v1/responses", None),
            (
                "https://api.kimi.com.example.test/coding/v1/responses",
                None,
            ),
            ("https://api.moonshot.ai/coding/v1/chat/completions", None),
            ("http://api.kimi.ai/coding/v1/chat/completions", None),
            ("https://api.x.ai:8443/v1/responses", None),
            ("https://api.x.ai/proxy/v1/responses", None),
            ("https://api.x.ai/v1/messages", None),
            ("https://api.x.ai.example.test/v1/responses", None),
            ("https://api.deepseek.com/v1/responses", None),
            ("http://api.x.ai/v1/responses", None),
        ] {
            assert_eq!(
                TextCacheContract::for_endpoint(&Url::parse(raw).unwrap()),
                expected
            );
        }
    }
}
