//! Named credentials are bound to a provider, endpoint and billing mode.
//! A custom compatible URL is still usable, but never infers a subscription.
use super::connectors::AccountProviderFamily;
use crate::{Error, Result, SourceProtocolBinding, WireApi};
use WireApi::{ChatCompletions, Gemini, GeminiInteractions, Messages, Responses};
use serde::{Deserialize, Serialize};

#[cfg(test)]
mod dispatch;

pub const META_API_ROOT: &str = "https://api.meta.ai/v1";
pub(super) const GEMINI_ROOT: &str = "https://generativelanguage.googleapis.com/v1beta";
pub(super) const XAI_ROOT: &str = "https://api.x.ai/v1";
/// Grok CLI OAuth HTTP chat uses the CLI chat proxy; API keys, compact and
/// WebSocket traffic stay on `api.x.ai`.
pub const XAI_CLI_CHAT_ROOT: &str = "https://cli-chat-proxy.grok.com/v1";
pub const HF_MESSAGES: &str = "https://router.huggingface.co/v1/messages";
pub const OPENROUTER_MESSAGES: &str = "https://openrouter.ai/api/v1/messages";
pub(crate) const KIMI_AI: &str = "https://api.kimi.ai/coding/v1";
pub(crate) const KIMI_COM: &str = "https://api.kimi.com/coding/v1";
// Preserve the preferred wire of existing Desktop key connections.
const KIMI_KEY_WIRES: &[WireApi] = &[Messages, ChatCompletions, Responses];
pub(super) const KIMI_DEVICE_WIRES: &[WireApi] = &[ChatCompletions, Responses, Messages];
const MINIMAX_ROOT: &str = "https://api.minimax.io/v1";
const MINIMAX_MESSAGES: &str = "https://api.minimax.io/anthropic/v1";
const MINIMAX_WIRES: &[WireApi] = &[ChatCompletions, Responses];

/// Only these registered Messages destinations take namespaced model IDs
/// in the JSON body. Never use such IDs as a path component.
pub fn router_messages(endpoint: &str) -> bool {
    matches!(endpoint, HF_MESSAGES | OPENROUTER_MESSAGES)
}
pub(crate) const MOONSHOT_MESSAGES: &str = "https://api.moonshot.ai/anthropic/v1";
pub(crate) const MOONSHOT_CN_MESSAGES: &str = "https://api.moonshot.cn/anthropic/v1";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyConnector {
    Openai,
    Anthropic,
    Gemini,
    Vertex,
    Xai,
    Meta,
    Moonshot,
    KimiCode,
    Minimax,
    MinimaxPlan,
    Openrouter,
    Huggingface,
    Partner(super::partner::Provider),
}

/// Non-renewable plans. An endpoint or a token prefix alone never selects
/// this authorization method: it must be explicitly approved and sealed.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionKey {
    KimiCode,
    MinimaxPlan,
}

/// A usage counter is not a credential. Kimi device grants and keys share
/// one counter format, but must always keep their own authorization checks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PlanMeter {
    KimiUsage,
    MinimaxRemains,
    AntigravityQuota,
    GoogleUltraQuota,
    DevinSeat,
}

impl PlanMeter {
    pub(crate) const fn origin(self) -> crate::quota::QuotaOrigin {
        use crate::quota::QuotaOrigin;
        match self {
            Self::KimiUsage => QuotaOrigin::SubscriptionUsage,
            Self::MinimaxRemains => QuotaOrigin::PlanRemains,
            Self::AntigravityQuota | Self::GoogleUltraQuota | Self::DevinSeat => {
                QuotaOrigin::ProviderCounter
            }
        }
    }
}

impl SubscriptionKey {
    pub const ALL: [Self; 2] = [Self::KimiCode, Self::MinimaxPlan];

    pub const fn connector(self) -> KeyConnector {
        match self {
            Self::KimiCode => KeyConnector::KimiCode,
            Self::MinimaxPlan => KeyConnector::MinimaxPlan,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::KimiCode => "kimi_code",
            Self::MinimaxPlan => "minimax_plan",
        }
    }

    /// Only the selected wire on the exact registered origin and path.
    pub fn hosted_base(self, endpoint: &str, wire: WireApi) -> Option<&'static str> {
        KeyEndpoint::hosted(self.connector(), endpoint, wire).map(|entry| entry.base_url)
    }

    pub fn validate(self, endpoint: &str, wire: WireApi, key: &str) -> Option<&'static str> {
        let base = self.hosted_base(endpoint, wire)?;
        KeyAccess {
            connector: self.connector(),
            grant_expires_at_ms: None,
            extra_usage_disabled: true,
            reserve_basis_points: 0,
        }
        .validate_key(base, key)
        .ok()?;
        Some(base)
    }

    /// No authoritative subject is available for a static plan. An extra key
    /// or another protocol cannot manufacture more schedulable capacity.
    pub fn capacity(
        self,
        endpoint: &str,
        wire: WireApi,
    ) -> Option<super::connectors::GrantCapacity> {
        self.claim(self.hosted_base(endpoint, wire)?)
            .map(|claim| claim.capacity)
    }

    pub fn claim(self, base: &str) -> Option<super::connectors::GrantClaim> {
        use super::connectors::{GrantCapacity, GrantClaim};
        use super::partner::Provider;
        Some(GrantClaim::shared(
            match (self, base.trim_end_matches('/')) {
                (Self::KimiCode, KIMI_AI) => Provider::KimiAi.issuer_capacity(),
                (Self::KimiCode, KIMI_COM) => Provider::KimiCom.issuer_capacity(),
                (Self::MinimaxPlan, MINIMAX_ROOT | MINIMAX_MESSAGES) => {
                    GrantCapacity::derive("minimax.m_plan", &[])
                }
                _ => return None,
            },
        ))
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeyAccess {
    pub connector: KeyConnector,
    /// An issued credential has its own protected slot, never a static key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_expires_at_ms: Option<u64>,
    /// Legacy owner attestation accepted for compatibility; it no longer gates
    /// subscription or metered credentials.
    #[serde(default)]
    pub extra_usage_disabled: bool,
    #[serde(default)]
    pub reserve_basis_points: u16,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyEndpoint {
    pub connector: KeyConnector,
    pub provider_family: AccountProviderFamily,
    pub subscription: bool,
    pub base_url: &'static str,
    pub upstream: &'static [WireApi],
    pub authorization: &'static [KeyAuthorization],
}

impl KeyEndpoint {
    fn hosted_suffix(wire: WireApi) -> &'static str {
        match wire {
            Responses | Gemini => "",
            ChatCompletions => "/chat/completions",
            Messages => "/messages",
            GeminiInteractions => "/interactions",
        }
    }

    pub fn hosted_endpoint(&self, wire: WireApi) -> Option<String> {
        if self.connector == KeyConnector::Partner(super::partner::Provider::Copilot)
            && wire == Messages
        {
            return Some(format!("{}/v1/messages", self.base_url));
        }
        self.upstream
            .contains(&wire)
            .then(|| format!("{}{}", self.base_url, Self::hosted_suffix(wire)))
    }

    /// A transport address can support more than one authorization method.
    pub fn hosted_routes(
        endpoint: &str,
        wire: WireApi,
    ) -> impl Iterator<Item = &'static Self> + '_ {
        let base = endpoint.strip_suffix(Self::hosted_suffix(wire));
        KEY_ENDPOINTS
            .iter()
            .filter(move |entry| Some(entry.base_url) == base && entry.upstream.contains(&wire))
    }

    /// Never infer funding from an address shared by a plan and a metered key.
    pub fn hosted(connector: KeyConnector, endpoint: &str, wire: WireApi) -> Option<&'static Self> {
        Self::hosted_routes(endpoint, wire).find(|entry| entry.connector == connector)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyAuthorization {
    Key,
    AuthorizationCodePkce,
    HeadlessPkce,
    DeviceCode,
    ServiceAccount,
}

impl KeyConnector {
    /// Interactive methods come from registered source adapters, not from
    /// the spelling of an endpoint or a caller's requested credential kind.
    pub fn sign_in_method(self) -> Option<KeyAuthorization> {
        use super::connectors::{AccountSignInFlow, source_sign_in_connector};
        let entry = source_sign_in_connector(self)?;
        if entry.provider_family != self.family() {
            return None;
        }
        match entry.sign_in_flow {
            AccountSignInFlow::AuthorizationCodePkce => {
                Some(KeyAuthorization::AuthorizationCodePkce)
            }
            AccountSignInFlow::HeadlessPkce => Some(KeyAuthorization::HeadlessPkce),
            AccountSignInFlow::DeviceAuthorization => Some(KeyAuthorization::DeviceCode),
            AccountSignInFlow::ServiceAccount => Some(KeyAuthorization::ServiceAccount),
            _ => None,
        }
    }

    pub const fn subscription(self) -> bool {
        matches!(self, Self::KimiCode | Self::MinimaxPlan | Self::Partner(_))
    }

    /// The largest possible overlap for this registration. Never use it
    /// instead of a sealed owner to identify a person or renew a credential.
    pub fn subscription_issuer(self, base: &str) -> Option<super::connectors::GrantCapacity> {
        match self {
            Self::Partner(provider) => Some(provider.issuer_capacity()),
            _ => SubscriptionKey::ALL
                .into_iter()
                .find(|plan| plan.connector() == self)?
                .claim(base)
                .map(|claim| claim.capacity),
        }
    }

    /// The common MiniMax API catalog includes a pay-as-you-go-only SKU.
    /// A weekly counter or a manually supplied model ID cannot grant it.
    pub fn allows_model(self, model: &str) -> bool {
        self != Self::MinimaxPlan || !model.eq_ignore_ascii_case("MiniMax-M4-Highspeed")
    }

    pub(crate) const fn plan_meter(self) -> Option<PlanMeter> {
        use super::partner::Provider::{Antigravity, Devin, GoogleUltra, KimiAi, KimiCom};
        match self {
            Self::KimiCode | Self::Partner(KimiAi | KimiCom) => Some(PlanMeter::KimiUsage),
            Self::MinimaxPlan => Some(PlanMeter::MinimaxRemains),
            Self::Partner(Antigravity) => Some(PlanMeter::AntigravityQuota),
            Self::Partner(GoogleUltra) => Some(PlanMeter::GoogleUltraQuota),
            Self::Partner(Devin) => Some(PlanMeter::DevinSeat),
            _ => None,
        }
    }

    pub fn plan_counter(self) -> Option<crate::quota::QuotaOrigin> {
        self.plan_meter().map(PlanMeter::origin)
    }

    const fn family(self) -> AccountProviderFamily {
        use AccountProviderFamily as Family;
        match self {
            Self::Openai => Family::Openai,
            Self::Anthropic => Family::Anthropic,
            Self::Gemini | Self::Vertex => Family::Google,
            Self::Xai => Family::Xai,
            Self::Meta => Family::Meta,
            Self::Moonshot | Self::KimiCode => Family::Moonshot,
            Self::Minimax | Self::MinimaxPlan => Family::Minimax,
            Self::Openrouter => Family::Openrouter,
            Self::Huggingface => Family::Huggingface,
            Self::Partner(provider) => provider.family(),
        }
    }

    pub(super) const fn endpoint(
        self,
        base_url: &'static str,
        upstream: &'static [WireApi],
    ) -> KeyEndpoint {
        KeyEndpoint {
            connector: self,
            provider_family: self.family(),
            subscription: self.subscription(),
            base_url,
            upstream,
            authorization: match self {
                Self::Openrouter => &[KeyAuthorization::Key, KeyAuthorization::HeadlessPkce],
                Self::Huggingface => &[KeyAuthorization::Key, KeyAuthorization::DeviceCode],
                Self::Vertex => &[KeyAuthorization::ServiceAccount],
                Self::Partner(p) if p.browser() => &[KeyAuthorization::AuthorizationCodePkce],
                Self::Partner(_) => &[KeyAuthorization::DeviceCode],
                Self::Openai
                | Self::Anthropic
                | Self::Gemini
                | Self::Xai
                | Self::Meta
                | Self::Moonshot
                | Self::KimiCode
                | Self::Minimax
                | Self::MinimaxPlan => &[KeyAuthorization::Key],
            },
        }
    }
}

// Not a static API key endpoint. The actual project and location come
// from the validated service account and are bound to its protected slot.
pub const VERTEX_ENDPOINT: KeyEndpoint =
    KeyConnector::Vertex.endpoint(super::vertex::GLOBAL_ROOT, &[Gemini]);

pub const KEY_ENDPOINTS: &[KeyEndpoint] = &[
    KeyConnector::Huggingface.endpoint(
        super::device::API_ROOT,
        &[ChatCompletions, Responses, Messages],
    ),
    KeyConnector::Openrouter.endpoint(
        super::openrouter::API_ROOT,
        &[Responses, ChatCompletions, Messages],
    ),
    KeyConnector::Openai.endpoint("https://api.openai.com/v1", &[Responses, ChatCompletions]),
    KeyConnector::Anthropic.endpoint(super::claude::API_ROOT, &[Messages]),
    KeyConnector::Gemini.endpoint(GEMINI_ROOT, &[Gemini, GeminiInteractions]),
    KeyConnector::Xai.endpoint(XAI_ROOT, &[Responses, ChatCompletions]),
    KeyConnector::Xai.endpoint("https://us.api.x.ai/v1", &[Responses, ChatCompletions]),
    KeyConnector::Meta.endpoint(META_API_ROOT, &[Responses, ChatCompletions, Messages]),
    KeyConnector::Moonshot.endpoint("https://api.moonshot.ai/v1", &[ChatCompletions, Responses]),
    KeyConnector::Moonshot.endpoint("https://api.moonshot.cn/v1", &[ChatCompletions, Responses]),
    KeyConnector::Moonshot.endpoint(MOONSHOT_MESSAGES, &[Messages]),
    KeyConnector::Moonshot.endpoint(MOONSHOT_CN_MESSAGES, &[Messages]),
    KeyConnector::KimiCode.endpoint(KIMI_AI, KIMI_KEY_WIRES),
    KeyConnector::KimiCode.endpoint(KIMI_COM, KIMI_KEY_WIRES),
    KeyConnector::Minimax.endpoint(MINIMAX_ROOT, MINIMAX_WIRES),
    KeyConnector::Minimax.endpoint(MINIMAX_MESSAGES, &[Messages]),
    KeyConnector::MinimaxPlan.endpoint(MINIMAX_ROOT, MINIMAX_WIRES),
    KeyConnector::MinimaxPlan.endpoint(MINIMAX_MESSAGES, &[Messages]),
];

impl KeyAccess {
    /// Metered keys do not reserve a subscription or identify an OAuth owner.
    pub fn pool_issuer(self, base: &str) -> Option<super::connectors::GrantCapacity> {
        use super::connectors::{AccountConnector, GrantCapacity};
        if self.grant_expires_at_ms.is_some() {
            let id = match self.connector {
                KeyConnector::Huggingface => super::device::HuggingFace.connector_id(),
                KeyConnector::Vertex => super::vertex::Vertex.connector_id(),
                _ => return self.connector.subscription_issuer(base),
            };
            return Some(GrantCapacity::derive(id, &[]));
        }
        self.connector.subscription_issuer(base)
    }

    pub fn bind_protocol(self, base: &str, config: &mut crate::SourceProtocolConfig) -> Result<()> {
        let endpoint = self.endpoint(base)?;
        config.credential_protocols = matches!(
            self.connector,
            KeyConnector::Partner(super::partner::Provider::MuseCode)
        )
        .then(|| endpoint.upstream.to_vec());
        if let [only] = endpoint.upstream {
            config.endpoint_hint = Some(*only);
        }
        Ok(())
    }

    pub fn endpoint(self, base: &str) -> Result<&'static KeyEndpoint> {
        if self.grant_expires_at_ms.is_some_and(|at| {
            at == 0
                || !matches!(
                    self.connector.sign_in_method(),
                    Some(
                        KeyAuthorization::DeviceCode
                            | KeyAuthorization::ServiceAccount
                            | KeyAuthorization::AuthorizationCodePkce
                    )
                )
        }) || self.reserve_basis_points > 10_000
            || (!self.connector.subscription() && self.reserve_basis_points != 0)
        {
            return Err(Error::Validation(
                "invalid credential spending policy".into(),
            ));
        }
        let base = base.strip_suffix('/').unwrap_or(base);
        if let KeyConnector::Partner(p) = self.connector {
            return p
                .routes()
                .find(|r| r.base_url == base)
                .filter(|_| self.grant_expires_at_ms.is_some())
                .ok_or_else(|| Error::Validation("invalid partner credential endpoint".into()));
        }
        if self.connector == KeyConnector::Vertex
            && self.grant_expires_at_ms.is_some()
            && super::vertex::is_root(base)
        {
            return Ok(&VERTEX_ENDPOINT);
        }
        KEY_ENDPOINTS
            .iter()
            .find(|e| e.connector == self.connector && e.base_url == base)
            .ok_or_else(|| Error::Validation("credential does not belong to this endpoint".into()))
    }

    pub fn validate_key(self, base: &str, key: &str) -> Result<()> {
        let endpoint = self.endpoint(base)?;
        if self.grant_expires_at_ms.is_none()
            && !endpoint.authorization.contains(&KeyAuthorization::Key)
        {
            return Err(Error::Validation(
                "static key authorization is not enabled".into(),
            ));
        }
        let plan_mismatch = match self.connector {
            KeyConnector::Partner(p) => p
                .credential_route(key)
                .is_none_or(|bound| bound.base_url != endpoint.base_url),
            KeyConnector::MinimaxPlan => !has_suffix(key, MINIMAX_PLAN_PREFIX),
            KeyConnector::KimiCode => !has_suffix(key, KIMI_CODE_PREFIX),
            issuer if self.grant_expires_at_ms.is_some() => !issuer.accepts_grant_token(key),
            _ => not_metered_key(key.as_bytes()),
        };
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_graphic()) || plan_mismatch {
            return Err(Error::Validation("incompatible provider credential".into()));
        }
        Ok(())
    }

    pub fn validate_routes(self, base: &str, bindings: &[SourceProtocolBinding]) -> Result<()> {
        let endpoint = self.endpoint(base)?;
        if bindings.iter().any(|b| {
            !endpoint
                .upstream
                .contains(&b.upstream_protocol().wire_api())
        }) {
            return Err(Error::Validation("unsupported provider protocol".into()));
        }
        Ok(())
    }
}

impl KeyConnector {
    /// A grant's provenance comes from its protected slot, not its prefix.
    /// Even a typed slot must reject a known credential of another issuer.
    pub(super) fn accepts_grant_token(self, token: &str) -> bool {
        let bytes = token.as_bytes();
        matches!(self, Self::Huggingface | Self::Vertex)
            && (1..=4096).contains(&token.len())
            && bytes.iter().all(u8::is_ascii_graphic)
            && (!not_metered_key(bytes)
                || (self == Self::Huggingface && has_suffix(token, "hf_oauth_")))
    }
}

const KIMI_CODE_PREFIX: &str = "sk-kimi-";
const MINIMAX_PLAN_PREFIX: &str = "sk-cp-";

fn has_suffix(key: &str, prefix: &str) -> bool {
    key.strip_prefix(prefix)
        .is_some_and(|rest| !rest.is_empty())
}

/// Personal plan credentials must not be staged as pay-as-you-go sources.
pub fn personal_plan_key(key: &[u8]) -> bool {
    key.starts_with(MINIMAX_PLAN_PREFIX.as_bytes()) || key.starts_with(KIMI_CODE_PREFIX.as_bytes())
}

/// A short-lived OAuth grant needs its own expiry and cannot be imported
/// through the static API key path, even under a different provider label.
pub fn not_metered_key(key: &[u8]) -> bool {
    personal_plan_key(key)
        || key.starts_with(super::partner::PREFIX.as_bytes())
        || key.starts_with(b"dca:")
        || key.starts_with(b"devin-session-token$")
        || key.starts_with(b"sk-ant-oat")
        || key.starts_with(b"hf_oauth_")
        || [b"gho_", b"ghu_", b"ghr_"]
            .iter()
            .any(|prefix| key.starts_with(*prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosted_key_catalog_roundtrips_without_guessing_the_authorization() {
        for entry in KEY_ENDPOINTS {
            for wire in WireApi::ALL_NATIVE {
                let Some(endpoint) = entry.hosted_endpoint(wire) else {
                    assert!(!entry.upstream.contains(&wire));
                    continue;
                };
                let exact = KeyEndpoint::hosted(entry.connector, &endpoint, wire).unwrap();
                assert_eq!(exact.base_url, entry.base_url);
                assert!(
                    KeyEndpoint::hosted(entry.connector, &format!("{endpoint}/"), wire).is_none()
                );
                if entry.connector == KeyConnector::KimiCode {
                    let plan = SubscriptionKey::KimiCode;
                    let (provider, protocol) =
                        super::super::partner::Provider::hosted_route(&endpoint).unwrap();
                    assert_eq!(protocol, wire);
                    assert_eq!(provider.route().unwrap().base_url, entry.base_url);
                    assert!(
                        plan.capacity(&endpoint, wire) == plan.capacity(entry.base_url, Responses)
                    );
                }
            }
        }
    }

    #[test]
    fn device_tokens_require_their_issuer_and_expiry() {
        let key = "hf_oauth_fixture";
        let mut access = KeyAccess {
            connector: KeyConnector::Huggingface,
            grant_expires_at_ms: None,
            extra_usage_disabled: false,
            reserve_basis_points: 0,
        };
        let root = crate::providers::device::API_ROOT;
        assert!(access.validate_key(root, key).is_err());
        assert!(access.validate_key(root, "hf_static_fixture").is_ok());
        access.grant_expires_at_ms = Some(100);
        assert!(access.validate_key(root, key).is_ok());
        for token in [
            "gho_test",
            "ghu_test",
            "ghr_test",
            "sk-cp-test",
            "sk-kimi-test",
            "hf_oauth_",
        ] {
            assert!(access.validate_key(root, token).is_err());
            assert!(!KeyConnector::Vertex.accepts_grant_token(token));
        }
        assert!(!KeyConnector::Vertex.accepts_grant_token(key));
        assert!(KeyConnector::Vertex.accepts_grant_token("opaque-test"));
        access.connector = KeyConnector::Openai;
        assert!(
            access
                .validate_key("https://api.openai.com/v1", key)
                .is_err()
        );
        access.connector = KeyConnector::Openrouter;
        assert!(access.endpoint(super::super::openrouter::API_ROOT).is_err());
    }

    #[test]
    fn catalog_accepts_only_bound_https_origins_and_supported_upstreams() {
        for endpoint in KEY_ENDPOINTS.iter().chain([&VERTEX_ENDPOINT]) {
            let method = endpoint.connector.sign_in_method();
            for flow in [
                KeyAuthorization::DeviceCode,
                KeyAuthorization::HeadlessPkce,
                KeyAuthorization::ServiceAccount,
            ] {
                assert_eq!(endpoint.authorization.contains(&flow), method == Some(flow));
            }
        }
        for endpoint in KEY_ENDPOINTS {
            let access = KeyAccess {
                connector: endpoint.connector,
                grant_expires_at_ms: None,
                extra_usage_disabled: endpoint.subscription,
                reserve_basis_points: 0,
            };
            for wire in endpoint.upstream {
                access
                    .validate_routes(
                        endpoint.base_url,
                        &[SourceProtocolBinding::legacy(*wire, &[])],
                    )
                    .unwrap();
            }
            for bad in [
                "http://api.kimi.ai/coding/v1",
                "https://api.kimi.ai.demo.invalid/coding/v1",
                "https://key@api.kimi.ai/coding/v1",
                "https://api.kimi.ai/coding/v1?redirect",
            ] {
                assert!(access.endpoint(bad).is_err());
            }
        }
    }

    #[test]
    fn subscription_is_not_inferred_from_a_host_or_a_label() {
        let base = "https://api.minimax.io/v1";
        let access = KeyAccess {
            connector: KeyConnector::MinimaxPlan,
            grant_expires_at_ms: None,
            extra_usage_disabled: false,
            reserve_basis_points: 200,
        };
        access.validate_key(base, "sk-cp-fixture").unwrap();
        assert!(access.validate_key(base, "sk-cp-").is_err());
        assert!(access.validate_key(base, "sk-cpother").is_err());
        assert!(!personal_plan_key(b"sk-cpother"));
        assert!(access.validate_key(base, "metered-fixture").is_err());
        assert!(
            access
                .validate_routes(base, &[SourceProtocolBinding::legacy(Messages, &[])])
                .is_err()
        );
        assert!(
            access
                .validate_key("https://api.moonshot.ai/v1", "sk-cp-fixture")
                .is_err()
        );
    }
}
