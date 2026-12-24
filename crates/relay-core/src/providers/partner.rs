//! Provider OAuth applications. Public identifiers default to the official
//! shipped clients unless a Relay build or runtime setting overrides them;
//! arbitrary OAuth endpoints or permissions inferred from an access token
//! remain forbidden.
use super::{
    connectors::{
        AccountConnector, AccountConnectorDescriptor, AccountProviderFamily, AccountSignInFlow,
    },
    device,
    keys::{KeyConnector, KeyEndpoint},
};
use crate::WireApi;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

mod browser;
pub(crate) mod client;
pub(super) mod contract;
pub(super) mod copilot;
mod credential;
mod dialog;
pub(super) mod exchange;
mod google;
pub(crate) mod google_ultra_replay;
mod identity;
pub(crate) mod kimi;
mod login;
mod profile;
pub(crate) mod rpc;
pub(super) mod setup;
#[cfg(test)]
mod tests;
pub use super::access::GrantInfo;
pub use browser::BrowserCallback;
pub use contract::ConnectorInfo;
pub(crate) use copilot::visible_chat_model;
pub use credential::{
    AuthorizationRevision, MuseRejection, PENDING_MUSE_KEY, RenewalError, StoredGrant,
};
pub(crate) use dialog::Dialog;
pub use login::{AuthorizationFailure, Challenge, Login, Progress, http_client};
#[cfg(test)]
pub(crate) use tests::muse_fixture;

type Result<T> = std::result::Result<T, &'static str>;
const INVALID: &str = "provider authorization failed";
const DISABLED: &str = "provider application disabled or incompatible";
const EXPIRED: &str = "provider authorization expired or cancelled";
const UNAVAILABLE: &str = "provider authorization unavailable";
const SETTINGS_REQUIRED: &str = "provider OAuth issuer settings required";
const PROJECT_REQUIRED: &str = "Cloud Code project setup required";
const INELIGIBLE: &str = "Cloud Code account or project is not eligible";
pub(crate) const PREFIX: &str = "relay-grant-v1:";

pub fn reserved_credential(value: &str) -> bool {
    value.trim_start().starts_with(PREFIX)
}

/// Internal transport framing, never sent on the wire or accepted as a key.
/// Both the protected slot and the exact destination are checked separately.
pub(crate) fn bearer(key: &str) -> Option<(Provider, &str)> {
    parts(key).map(|(p, _, value)| (p, value))
}

/// Validated Cloud Code project bound to an Antigravity grant.
pub(crate) fn antigravity_project(key: &str) -> Option<&str> {
    match parts(key)? {
        (Provider::Antigravity, Some(project), _) => Some(project),
        _ => None,
    }
}

fn parts(key: &str) -> Option<(Provider, Option<&str>, &str)> {
    let (id, value) = key.strip_prefix(PREFIX)?.split_once(':')?;
    // The optional device binding is outside the opaque token. Older
    // unbound grants remain readable without inventing a new device on use.
    let (id, device) = id
        .split_once('@')
        .map_or((id, None), |(id, device)| (id, Some(device)));
    let provider = Provider::ALL.into_iter().find(|p| p.connector_id() == id)?;
    let (context, value) = if provider == Provider::Copilot {
        copilot::route(device)?;
        (device, value)
    } else if provider == Provider::Devin {
        if let Some(tag) = device
            && (tag.len() != 64 || !tag.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return None;
        }
        (device, value)
    } else if let Some(device) = device {
        if !matches!(provider, Provider::KimiAi | Provider::KimiCom) {
            return None;
        }
        kimi::Device::parse(device)?;
        (Some(device), value)
    } else if provider == Provider::Antigravity {
        let (project, token) = value.split_once(':')?;
        (Some(rpc::project_id(project)?), token)
    } else {
        (None, value)
    };
    (valid(value, 8192)
        && !value.starts_with(PREFIX)
        && !(provider.secondary()
            && ["gho_", "ghu_", "dca:"]
                .iter()
                .any(|prefix| value.starts_with(prefix))))
    .then_some((provider, context, value))
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Claude,
    Antigravity,
    GoogleUltra,
    Copilot,
    KimiCom,
    KimiAi,
    GrokBuild,
    MuseCode,
    Devin,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    #[default]
    Off,
    /// Only for an omitted configuration field. Never a credential audience.
    #[serde(skip)]
    Automatic,
    /// Verify the login and return a receipt; no inference credential is saved.
    SignIn,
    Desktop,
    Hosted,
}

#[derive(Clone, Copy, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum LoginMode {
    #[default]
    Standard,
    ClaudeCode,
    ClaudeCodeWithKey,
    DevinHeadless,
    AntigravityOnboard,
    MuseDeferred,
    MuseReplace,
}

/// Only backend configuration may construct an active application. Client
/// secrets, when required, are supplied separately by the backend process.
#[derive(Clone, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Application {
    pub provider: Provider,
    #[serde(default = "setup::automatic")]
    pub access: Access,
    #[serde(default)]
    pub(super) client_id: String,
    #[serde(default)]
    redirect_uri: Option<String>,
    /// Legacy spending declaration accepted for compatibility; it no longer
    /// gates inference. Explicit `Access::SignIn` remains verification-only.
    #[serde(default)]
    pub extra_usage_disabled: bool,
    /// Omitted means automatic for supported inference registrations.
    #[serde(default, deserialize_with = "verification_flag")]
    verify_account: Option<bool>,
    #[serde(default)]
    login_mode: LoginMode,
}

fn verification_flag<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> std::result::Result<Option<bool>, D::Error> {
    bool::deserialize(input).map(Some)
}

impl Application {
    fn headless(&self) -> bool {
        self.login_mode == LoginMode::DevinHeadless
    }

    const fn account_lookup(&self) -> bool {
        matches!(self.access, Access::Desktop | Access::Hosted)
            && self.provider.supports_account_lookup()
            && !matches!(self.verify_account, Some(false))
    }

    /// A pre-existing Hosted registration may pin only the authorization host.
    /// Do not infer permission to contact a missing profile host. An explicit
    /// requirement still fails pin validation rather than falling back.
    pub fn with_pinned_hosts(mut self, pinned: impl Fn(&str) -> bool) -> Self {
        if self.access == Access::Hosted
            && self.verify_account.is_none()
            && self.account_lookup()
            && !self.auth_hosts().iter().all(|host| pinned(host))
        {
            self.verify_account = Some(false);
        }
        self
    }

    pub fn validate(&self, host: Access) -> Result<()> {
        if self.access == Access::Off {
            return Ok(());
        }
        let client_ok = if self.provider == Provider::Devin {
            self.client_id.is_empty()
        } else {
            device::Attempt::valid_client_id(&self.client_id)
        };
        let mode_ok = match self.login_mode {
            LoginMode::Standard => true,
            LoginMode::ClaudeCode | LoginMode::ClaudeCodeWithKey => {
                self.provider == Provider::Claude && self.access != Access::SignIn
            }
            LoginMode::DevinHeadless => self.provider == Provider::Devin,
            LoginMode::AntigravityOnboard => {
                self.provider == Provider::Antigravity && self.access != Access::SignIn
            }
            LoginMode::MuseDeferred | LoginMode::MuseReplace => {
                self.provider == Provider::MuseCode && self.access != Access::SignIn
            }
        };
        if !matches!(host, Access::Desktop | Access::Hosted)
            || (self.verify_account == Some(true)
                && (self.access == Access::SignIn || !self.provider.supports_account_lookup()))
            || (self.access != Access::SignIn
                && (self.access != host || self.provider.route().is_none()))
            || !client_ok
            || !mode_ok
            || (self.provider.browser() && !self.headless()) != self.redirect_uri.is_some()
            || self
                .redirect_uri
                .as_deref()
                .is_some_and(|uri| !self.compatible_callback(uri))
        {
            return Err(DISABLED);
        }
        Ok(())
    }

    pub fn descriptor(&self, host: Access) -> Option<AccountConnectorDescriptor> {
        self.validate(host).ok()?;
        if self.access == Access::Off {
            return None;
        }
        let mut method =
            super::connectors::source_sign_in_connector(KeyConnector::Partner(self.provider))?
                .clone();
        if self.headless() {
            method.sign_in_flow = AccountSignInFlow::HeadlessPkce;
            method.alternate_flows.clear();
        }
        Some(method)
    }

    pub fn auth_hosts(&self) -> &'static [&'static str] {
        match self.provider {
            Provider::KimiAi if self.account_lookup() => &["auth.kimi.ai", "api.kimi.ai"],
            Provider::KimiCom if self.account_lookup() => &["auth.kimi.com", "api.kimi.com"],
            Provider::Antigravity if self.access == Access::Hosted => &[
                "oauth2.googleapis.com",
                "www.googleapis.com",
                "cloudcode-pa.googleapis.com",
            ],
            _ => self.provider.auth_hosts(),
        }
    }

    pub(super) fn scope(&self) -> &'static str {
        match (self.access, self.provider) {
            (Access::SignIn, Provider::Claude) => "user:profile",
            (_, Provider::Claude) if self.login_mode == LoginMode::ClaudeCodeWithKey => {
                "org:create_api_key user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload"
            }
            (Access::SignIn, Provider::GoogleUltra | Provider::Antigravity) => "openid",
            (Access::SignIn, Provider::GrokBuild) => "openid profile",
            _ => self.renewal_scope(),
        }
    }

    fn renewal_scope(&self) -> &'static str {
        if self.provider == Provider::Claude && self.login_mode != LoginMode::Standard {
            "user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload"
        } else {
            self.provider.scope()
        }
    }

    fn secret(&self) -> Result<Option<Zeroizing<String>>> {
        // Public installed-app client secrets of the pinned official clients.
        // Desktop client secrets are not confidential (RFC 8252); a backend
        // environment override still wins.
        const ANTIGRAVITY_CLIENT_SECRET: &str = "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";
        const GOOGLE_ULTRA_CLIENT_SECRET: &str = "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";
        let (var, default) = match self.provider {
            Provider::GoogleUltra => (
                "RELAY_GOOGLE_ULTRA_CLIENT_SECRET",
                GOOGLE_ULTRA_CLIENT_SECRET,
            ),
            Provider::Antigravity => ("RELAY_ANTIGRAVITY_CLIENT_SECRET", ANTIGRAVITY_CLIENT_SECRET),
            _ => return Ok(None),
        };
        match std::env::var(var) {
            Ok(value) if valid(&value, 512) => Ok(Some(Zeroizing::new(value))),
            Err(std::env::VarError::NotPresent) if self.pinned_client() => {
                Ok(Some(Zeroizing::new(default.to_owned())))
            }
            Err(std::env::VarError::NotPresent) => Ok(None),
            _ => Err(DISABLED),
        }
    }
}

fn valid(value: &str, limit: usize) -> bool {
    !value.is_empty() && value.len() <= limit && value.bytes().all(|b| b.is_ascii_graphic())
}

impl Provider {
    /// Registered adapter kinds, independent of the installation's enabled methods.
    pub const ALL: [Self; 9] = [
        Self::Claude,
        Self::Antigravity,
        Self::GoogleUltra,
        Self::Copilot,
        Self::KimiCom,
        Self::KimiAi,
        Self::GrokBuild,
        Self::MuseCode,
        Self::Devin,
    ];

    pub const fn family(self) -> AccountProviderFamily {
        use AccountProviderFamily as F;
        match self {
            Self::Claude => F::Anthropic,
            Self::Antigravity | Self::GoogleUltra => F::Google,
            Self::KimiAi | Self::KimiCom => F::Moonshot,
            Self::Copilot => F::Github,
            Self::GrokBuild => F::Xai,
            Self::MuseCode => F::Meta,
            Self::Devin => F::Cognition,
        }
    }

    pub const fn browser(self) -> bool {
        matches!(
            self,
            Self::Claude | Self::Antigravity | Self::GoogleUltra | Self::Devin
        )
    }

    pub const fn renewable(self) -> bool {
        matches!(
            self,
            Self::Claude
                | Self::GoogleUltra
                | Self::Antigravity
                | Self::KimiAi
                | Self::KimiCom
                | Self::GrokBuild
                | Self::Copilot
                | Self::MuseCode
        )
    }

    const fn secondary(self) -> bool {
        matches!(self, Self::Copilot | Self::MuseCode)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Antigravity => "Antigravity",
            Self::GoogleUltra => "Google AI Ultra",
            Self::Copilot => "GitHub Copilot",
            Self::KimiCom => "Kimi.com",
            Self::KimiAi => "Kimi.ai",
            Self::GrokBuild => "Grok Build",
            Self::MuseCode => "Muse Code",
            Self::Devin => "Devin",
        }
    }

    /// The native format on the Relay side of each provider adapter.
    pub fn route(self) -> Option<&'static KeyEndpoint> {
        use super::keys::{
            GEMINI_ROOT, KIMI_AI, KIMI_COM, KIMI_DEVICE_WIRES, META_API_ROOT, XAI_ROOT,
        };
        use Provider::*;
        use WireApi::*;
        const ROUTES: &[KeyEndpoint] = &[
            KeyConnector::Partner(Antigravity).endpoint(rpc::GOOGLE_ROOT, &[Gemini]),
            KeyConnector::Partner(Devin).endpoint(rpc::DEVIN_ROOT, &[ChatCompletions]),
            KeyConnector::Partner(Claude).endpoint(super::claude::API_ROOT, &[Messages]),
            KeyConnector::Partner(GoogleUltra).endpoint(GEMINI_ROOT, &[GeminiInteractions]),
            KeyConnector::Partner(KimiCom).endpoint(KIMI_COM, KIMI_DEVICE_WIRES),
            KeyConnector::Partner(KimiAi).endpoint(KIMI_AI, KIMI_DEVICE_WIRES),
            KeyConnector::Partner(GrokBuild).endpoint(XAI_ROOT, &[Responses]),
            KeyConnector::Partner(MuseCode).endpoint(META_API_ROOT, &[ChatCompletions, Responses]),
        ];
        if self == Copilot {
            return copilot::route(None);
        }
        ROUTES
            .iter()
            .find(|r| r.connector == KeyConnector::Partner(self))
    }

    pub fn routes(self) -> impl Iterator<Item = &'static KeyEndpoint> {
        self.route().into_iter().chain(
            copilot::ROUTES[1..]
                .iter()
                .filter(move |_| self == Self::Copilot)
                .map(|(_, r)| r),
        )
    }

    pub(crate) fn credential_route(self, key: &str) -> Option<&'static KeyEndpoint> {
        let (p, context, _) = parts(key)?;
        if self != p {
            return None;
        }
        if p == Self::Copilot {
            copilot::route(context)
        } else {
            self.route()
        }
    }

    pub fn hosted_endpoint(self) -> Option<String> {
        self.hosted_endpoint_for(*self.route()?.upstream.first()?)
    }

    pub fn hosted_endpoint_for(self, wire: WireApi) -> Option<String> {
        let route = self.route()?;
        if !route.upstream.contains(&wire) {
            return None;
        }
        if let Some(url) = rpc::endpoint(self, false) {
            return Some(url.into());
        }
        route.hosted_endpoint(wire)
    }

    pub fn grant_only(self) -> bool {
        matches!(
            self,
            Self::Antigravity | Self::Devin | Self::Copilot | Self::KimiAi | Self::KimiCom
        )
    }

    pub fn for_endpoint(endpoint: &str) -> Option<Self> {
        Self::hosted_route(endpoint).map(|(provider, _)| provider)
    }

    /// The approved Hosted endpoint fixes one native protocol, even when
    /// Desktop can use several protocols under the same regional API root.
    pub fn hosted_route(endpoint: &str) -> Option<(Self, WireApi)> {
        type Routes = std::collections::HashMap<String, (Provider, WireApi)>;
        static MAP: std::sync::LazyLock<Routes> = std::sync::LazyLock::new(|| {
            let mut routes = Routes::new();
            for p in Provider::ALL {
                for route in p.routes() {
                    for &wire in route.upstream {
                        let endpoint = if p == Provider::Copilot {
                            route.hosted_endpoint(wire).unwrap()
                        } else {
                            p.hosted_endpoint_for(wire).unwrap()
                        };
                        assert!(routes.insert(endpoint, (p, wire)).is_none());
                    }
                }
            }
            routes
        });
        MAP.get(endpoint).copied()
    }

    pub(crate) fn accepts_wire(self, key: &str, root: &str, wire: WireApi) -> bool {
        self.credential_route(key).is_some_and(|route| {
            route.upstream.contains(&wire)
                && (root.trim_end_matches('/') == route.base_url
                    || (Self::hosted_route(root) == Some((self, wire))
                        && (self != Self::Copilot
                            || route.hosted_endpoint(wire).as_deref() == Some(root))))
        })
    }

    /// Base hosts. Use `Application::auth_hosts` for the configured exchanges.
    pub fn auth_hosts(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["platform.claude.com", "api.anthropic.com"],
            Self::Antigravity | Self::GoogleUltra => {
                &["oauth2.googleapis.com", "www.googleapis.com"]
            }
            Self::KimiAi => &["auth.kimi.ai"],
            Self::KimiCom => &["auth.kimi.com"],
            Self::GrokBuild => &["auth.x.ai"],
            Self::MuseCode => &["auth.meta.com", "api.meta.ai"],
            Self::Copilot => &["github.com", "api.github.com"],
            Self::Devin => &["api.devin.ai"],
        }
    }

    pub(super) fn scope(self) -> &'static str {
        match self {
            Self::Claude => "user:profile user:inference",
            Self::Antigravity => concat!(
                "openid ",
                "https://www.googleapis.com/auth/cloud-platform ",
                "https://www.googleapis.com/auth/userinfo.email ",
                "https://www.googleapis.com/auth/userinfo.profile ",
                "https://www.googleapis.com/auth/aicode ",
                "https://www.googleapis.com/auth/cclog ",
                "https://www.googleapis.com/auth/experimentsandconfigs"
            ),
            Self::GoogleUltra => {
                "openid email profile https://www.googleapis.com/auth/generative-language.peruserquota"
            }
            Self::Copilot => "read:user",
            Self::GrokBuild => "openid profile offline_access grok-cli:access api:access",
            Self::MuseCode | Self::Devin | Self::KimiCom | Self::KimiAi => "",
        }
    }

    pub fn token_origin(self) -> &'static str {
        match self {
            Self::Claude => "https://platform.claude.com",
            Self::Antigravity | Self::GoogleUltra => "https://oauth2.googleapis.com",
            Self::KimiAi => "https://auth.kimi.ai",
            Self::KimiCom => "https://auth.kimi.com",
            Self::GrokBuild => "https://auth.x.ai",
            Self::MuseCode => "https://auth.meta.com",
            Self::Copilot => "https://github.com",
            Self::Devin => "https://api.devin.ai",
        }
    }
}

impl AccountConnector for Provider {
    type Grant = StoredGrant;

    fn connector_id(self) -> &'static str {
        match self {
            Self::Claude => "anthropic.claude_pkce",
            Self::Antigravity => "google.antigravity_pkce",
            Self::GoogleUltra => "google.ultra_pkce",
            Self::Copilot => "github.copilot_device",
            Self::KimiCom => "moonshot.kimi_com_device",
            Self::KimiAi => "moonshot.kimi_ai_device",
            Self::GrokBuild => "xai.grok_build_device",
            Self::MuseCode => "meta.muse_code_device",
            Self::Devin => "cognition.devin_pkce",
        }
    }

    fn descriptor(self) -> AccountConnectorDescriptor {
        AccountConnectorDescriptor {
            id: self.connector_id().into(),
            provider_family: self.family(),
            oauth_client_kind: None,
            sign_in_flow: if self.browser() {
                AccountSignInFlow::AuthorizationCodePkce
            } else {
                AccountSignInFlow::DeviceAuthorization
            },
            alternate_flows: if self == Self::Devin {
                vec![AccountSignInFlow::HeadlessPkce]
            } else {
                vec![]
            },
        }
    }

    fn owns_grant(self, binding: &str, grant: &StoredGrant) -> bool {
        grant.provider() == self && grant.bound_to(binding)
    }

    fn permits_pool(self, grant: &StoredGrant) -> bool {
        self.route().is_some() && grant.permits(self)
    }
}
