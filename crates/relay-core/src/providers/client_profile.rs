//! Per-provider, per-account client emulation profile.
//!
//! The profile is the single place that describes how one local account should
//! look on the wire: stable device/session identifiers, software versions,
//! headers, body cloaking, transport preferences and pacing defaults. It never
//! contains provider credentials.

use super::account_device_identity::AccountDeviceIdentity;
use super::partner::{Provider, client};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use serde_json::Value;

mod classifier;
#[cfg(test)]
mod tests;

pub use classifier::{ClaudeCodeDetection, ClientClassifier, ClientDetection, detect_claude_code};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClientProvider {
    ClaudeCode,
    Codex,
    GrokCli,
    CopilotCli,
    MuseCode,
    KimiCode,
    Antigravity,
    GoogleUltra,
    Devin,
    Generic,
}

impl ClientProvider {
    pub const fn from_partner(provider: Provider) -> Self {
        match provider {
            Provider::Claude => Self::ClaudeCode,
            Provider::GrokBuild => Self::GrokCli,
            Provider::Copilot => Self::CopilotCli,
            Provider::MuseCode => Self::MuseCode,
            Provider::KimiAi | Provider::KimiCom => Self::KimiCode,
            Provider::Antigravity => Self::Antigravity,
            Provider::GoogleUltra => Self::GoogleUltra,
            Provider::Devin => Self::Devin,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Codex => "codex",
            Self::GrokCli => "grok_cli",
            Self::CopilotCli => "copilot_cli",
            Self::MuseCode => "muse_code",
            Self::KimiCode => "kimi_code",
            Self::Antigravity => "antigravity",
            Self::GoogleUltra => "google_ultra",
            Self::Devin => "devin",
            Self::Generic => "generic",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CredentialKind {
    OAuthGrant,
    ApiKey,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CloakPolicy {
    /// Preserve a confirmed native client; cloak third-party callers.
    Auto,
    /// Always emit the provider's official client profile.
    Always,
    /// Preserve the caller's request shape.
    Never,
}

impl CloakPolicy {
    pub const fn default_for(_provider: ClientProvider, credential: CredentialKind) -> Self {
        match credential {
            CredentialKind::OAuthGrant => Self::Always,
            // API keys stay caller-owned unless a caller opts into Auto/Always.
            CredentialKind::ApiKey => Self::Never,
        }
    }

    pub const fn should_cloak(self, detection: ClientDetection) -> bool {
        match self {
            Self::Auto => matches!(detection, ClientDetection::ThirdParty),
            Self::Always => true,
            Self::Never => false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StableIds {
    installation_id: String,
    device_id: String,
    machine_id: String,
    device_name: String,
    session_id: String,
    account_uuid: String,
    host_id: String,
}

impl StableIds {
    fn from_identity(identity: &AccountDeviceIdentity) -> Self {
        Self {
            installation_id: identity.installation_id().to_string(),
            device_id: identity.claude_device_id(),
            machine_id: identity.machine_id().to_string(),
            device_name: identity.device_name(),
            session_id: identity.claude_session_id("default"),
            account_uuid: identity.claude_account_uuid(),
            host_id: identity.siwc_host_id(),
        }
    }

    pub fn installation_id(&self) -> &str {
        &self.installation_id
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn machine_id(&self) -> &str {
        &self.machine_id
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn account_uuid(&self) -> &str {
        &self.account_uuid
    }

    pub fn host_id(&self) -> &str {
        &self.host_id
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SoftwareProfile {
    pub app_version: String,
    pub sdk_version: String,
    pub runtime_version: String,
    pub os: String,
    pub os_version: String,
    pub arch: String,
    pub terminal: String,
    pub locale: String,
    pub timezone: String,
    pub browser_user_agent: String,
}

impl SoftwareProfile {
    fn from_identity(identity: &AccountDeviceIdentity, provider: Provider) -> Self {
        let (app_version, sdk_version, runtime_version) = match provider {
            Provider::Claude => (
                client::claude_cli_version(),
                client::claude_sdk_version().to_string(),
                client::claude_runtime_version().to_string(),
            ),
            _ => (client::version_for(provider), String::new(), String::new()),
        };
        Self {
            app_version,
            sdk_version,
            runtime_version,
            os: identity.stainless_os().to_string(),
            os_version: identity.os_version().to_string(),
            arch: identity.stainless_arch().to_string(),
            terminal: identity.terminal().to_string(),
            locale: identity.locale().to_string(),
            timezone: identity.timezone().to_string(),
            browser_user_agent: identity.browser_user_agent().to_string(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StainlessProfile {
    pub package_version: String,
    pub runtime_version: String,
    pub os: String,
    pub arch: String,
    pub lang: &'static str,
    pub runtime: &'static str,
    pub retry_count: &'static str,
    pub timeout: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HeaderProfile {
    pub user_agent: String,
    pub originator: Option<String>,
    pub x_app: Option<String>,
    pub stainless: Option<StainlessProfile>,
    pub base: HeaderMap,
}

impl HeaderProfile {
    fn claude(software: &SoftwareProfile) -> Self {
        let stainless = StainlessProfile {
            package_version: software.sdk_version.clone(),
            runtime_version: software.runtime_version.clone(),
            os: software.os.clone(),
            arch: software.arch.clone(),
            lang: "js",
            runtime: "node",
            retry_count: "0",
            timeout: "600",
        };
        let user_agent = format!("claude-cli/{} (external, cli)", software.app_version);
        let mut base = HeaderMap::new();
        base.insert(
            USER_AGENT,
            HeaderValue::from_str(&user_agent).expect("claude user agent is ASCII"),
        );
        base.insert("x-app", HeaderValue::from_static("cli"));
        base.insert(
            "anthropic-dangerous-direct-browser-access",
            HeaderValue::from_static("true"),
        );
        base.insert("x-stainless-retry-count", HeaderValue::from_static("0"));
        base.insert("x-stainless-runtime", HeaderValue::from_static("node"));
        base.insert("x-stainless-lang", HeaderValue::from_static("js"));
        base.insert("x-stainless-timeout", HeaderValue::from_static("600"));
        base.insert(
            "x-stainless-arch",
            HeaderValue::from_str(&stainless.arch).expect("stainless arch is ASCII"),
        );
        base.insert(
            "x-stainless-os",
            HeaderValue::from_str(&stainless.os).expect("stainless os is ASCII"),
        );
        base.insert(
            "x-stainless-package-version",
            HeaderValue::from_str(&stainless.package_version)
                .expect("stainless package version is ASCII"),
        );
        base.insert(
            "x-stainless-runtime-version",
            HeaderValue::from_str(&stainless.runtime_version)
                .expect("stainless runtime version is ASCII"),
        );
        Self {
            user_agent,
            originator: None,
            x_app: Some("cli".to_string()),
            stainless: Some(stainless),
            base,
        }
    }

    fn generic(provider: Provider) -> Self {
        let base = client::headers(provider);
        let user_agent = base
            .get(USER_AGENT)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        Self {
            user_agent,
            originator: None,
            x_app: None,
            stainless: None,
            base,
        }
    }

    pub fn headers(&self) -> HeaderMap {
        self.base.clone()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClaudeBodyCloak {
    pub system_identity: &'static str,
    pub billing_header: bool,
    pub metadata_user_id: bool,
    pub current_date_reminder: bool,
    pub context_management: bool,
    pub cache_control_ttl: Option<&'static str>,
    pub beta_order: &'static [&'static str],
    pub mcp_tool_aliases: bool,
    pub diagnostics: bool,
    pub relocate_system_prompt: bool,
}

impl ClaudeBodyCloak {
    fn for_credential(credential: CredentialKind) -> Self {
        let oauth = credential == CredentialKind::OAuthGrant;
        Self {
            system_identity: "You are Claude Code, Anthropic's official CLI for Claude.",
            billing_header: true,
            metadata_user_id: true,
            current_date_reminder: true,
            context_management: true,
            cache_control_ttl: oauth.then_some("1h"),
            beta_order: CLAUDE_BETA_ORDER,
            mcp_tool_aliases: true,
            diagnostics: true,
            relocate_system_prompt: oauth,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BodyCloakProfile {
    pub claude: Option<ClaudeBodyCloak>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TlsProfile {
    ClaudeCodeBoringSsl,
    Chrome,
    Default,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HttpVersion {
    Http11,
    Http2,
    Http3Allowed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompressionProfile {
    None,
    Gzip { min_bytes: usize },
    Zstd { min_bytes: usize },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TransportProfile {
    pub tls: TlsProfile,
    pub alpn: &'static str,
    pub http_version: HttpVersion,
    pub header_order: &'static [&'static str],
    pub header_casing: bool,
    pub compression: CompressionProfile,
    pub http3: bool,
    pub tls_session_cache: bool,
    pub accept_encoding: &'static str,
}

impl TransportProfile {
    fn claude() -> Self {
        Self {
            tls: TlsProfile::ClaudeCodeBoringSsl,
            alpn: "http/1.1",
            http_version: HttpVersion::Http11,
            header_order: CLAUDE_MESSAGES_HEADER_ORDER,
            header_casing: true,
            compression: CompressionProfile::Gzip { min_bytes: 4096 },
            http3: false,
            tls_session_cache: true,
            accept_encoding: "gzip, deflate, br, zstd",
        }
    }

    fn codex() -> Self {
        Self {
            tls: TlsProfile::Chrome,
            alpn: "h2",
            http_version: HttpVersion::Http2,
            header_order: &[],
            header_casing: false,
            compression: CompressionProfile::Zstd {
                min_bytes: 64 * 1024,
            },
            http3: false,
            tls_session_cache: true,
            accept_encoding: "gzip, deflate, br, zstd",
        }
    }

    fn default_for(provider: ClientProvider) -> Self {
        match provider {
            ClientProvider::Antigravity => Self {
                tls: TlsProfile::Default,
                alpn: "http/1.1",
                http_version: HttpVersion::Http11,
                header_order: &[],
                header_casing: false,
                compression: CompressionProfile::None,
                http3: false,
                tls_session_cache: true,
                accept_encoding: "gzip, deflate, br, zstd",
            },
            _ => Self {
                tls: TlsProfile::Default,
                alpn: "h2",
                http_version: HttpVersion::Http3Allowed,
                header_order: &[],
                header_casing: false,
                compression: CompressionProfile::None,
                http3: false,
                tls_session_cache: true,
                accept_encoding: "gzip, deflate, br, zstd",
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BehaviorProfile {
    pub max_concurrency: u16,
    pub requests_per_minute: u32,
    pub jitter_ms: u64,
    pub cooldown_ms: u64,
    pub session_affinity: bool,
}

impl BehaviorProfile {
    pub fn for_partner(_provider: Provider) -> Self {
        Self::default()
    }
}

impl Default for BehaviorProfile {
    fn default() -> Self {
        // The client family is not quota evidence. Leave admission to the
        // physical window unless the connector supplies an explicit bound.
        Self {
            max_concurrency: 0,
            requests_per_minute: 0,
            jitter_ms: 250,
            cooldown_ms: 60_000,
            session_affinity: true,
        }
    }
}

pub const CLAUDE_MESSAGES_HEADER_ORDER: &[&str] = &[
    "Accept",
    "Authorization",
    "Content-Type",
    "User-Agent",
    "X-Claude-Code-Session-Id",
    "X-Stainless-Arch",
    "X-Stainless-Lang",
    "X-Stainless-OS",
    "X-Stainless-Package-Version",
    "X-Stainless-Retry-Count",
    "X-Stainless-Runtime",
    "X-Stainless-Runtime-Version",
    "X-Stainless-Timeout",
    "anthropic-beta",
    "anthropic-dangerous-direct-browser-access",
    "anthropic-version",
    "x-app",
    "x-claude-1p-request-class",
    "x-claude-code-prompt-id",
    "x-claude-code-request-class",
    "x-claude-code-sandy-plover",
    "x-client-request-id",
    "Connection",
    "Host",
    "Accept-Encoding",
    "Content-Length",
];

pub const CLAUDE_COUNT_TOKENS_HEADER_ORDER: &[&str] = &[
    "Accept",
    "Authorization",
    "Content-Type",
    "User-Agent",
    "X-Claude-Code-Session-Id",
    "X-Stainless-Arch",
    "X-Stainless-Lang",
    "X-Stainless-OS",
    "X-Stainless-Package-Version",
    "X-Stainless-Retry-Count",
    "X-Stainless-Runtime",
    "X-Stainless-Runtime-Version",
    "anthropic-beta",
    "anthropic-dangerous-direct-browser-access",
    "anthropic-version",
    "x-app",
    "x-client-request-id",
    "Connection",
    "Host",
    "Accept-Encoding",
    "Content-Length",
];

pub const CLAUDE_BETA_ORDER: &[&str] = &[
    "claude-code-20250219",
    "oauth-2025-04-20",
    "context-1m-2025-08-07",
    "interleaved-thinking-2025-05-14",
    "redact-thinking-2026-02-12",
    "context-management-2025-06-27",
    "prompt-caching-scope-2026-01-05",
    "mid-conversation-system-2026-04-07",
    "per-turn-control-2026-07-01",
    "timing-2026-09-09",
    "mid-conversation-tool-changes-2026-07-01",
    "inline-tools-2026-09-15",
    "advisor-tool-2026-03-01",
    "tool-provenance-2026-10-26",
    "thinking-token-count-2026-05-13",
    "advanced-tool-use-2025-11-20",
    "mid-conversation-system-clear-at-2026-08-21",
    "effort-2025-11-24",
    "dangerous-tool-use-2026-09-03",
    "server-side-fallback-2026-06-01",
    "fallback-credit-2026-06-01",
    "structured-outputs-2025-12-15",
    "thinking-binding-controls-2026-08-01",
    "thinking-display-updates-2026-08-18",
    "thinking-resumption-2026-07-17",
    "fast-mode-2026-02-01",
    "afk-mode-2026-01-31",
    "extended-cache-ttl-2025-04-11",
    "prompt-caching-evict-2026-05-12",
    "cache-diagnosis-2026-04-07",
    "message-threads-2026-08-12",
];

#[derive(Clone, Debug, PartialEq)]
pub struct ClientProfile {
    provider: ClientProvider,
    policy: CloakPolicy,
    credential: CredentialKind,
    account_key: String,
    identity: AccountDeviceIdentity,
    stable_ids: StableIds,
    software: SoftwareProfile,
    headers: HeaderProfile,
    body_cloak: BodyCloakProfile,
    transport: TransportProfile,
    behavior: BehaviorProfile,
}

impl ClientProfile {
    pub fn for_partner(provider: Provider, account_key: &str, credential: CredentialKind) -> Self {
        let client_provider = ClientProvider::from_partner(provider);
        let identity = AccountDeviceIdentity::new(account_key);
        let stable_ids = StableIds::from_identity(&identity);
        let software = SoftwareProfile::from_identity(&identity, provider);
        let headers = match provider {
            Provider::Claude => HeaderProfile::claude(&software),
            _ => HeaderProfile::generic(provider),
        };
        let body_cloak = BodyCloakProfile {
            claude: (provider == Provider::Claude)
                .then(|| ClaudeBodyCloak::for_credential(credential)),
        };
        Self {
            provider: client_provider,
            policy: CloakPolicy::default_for(client_provider, credential),
            credential,
            account_key: account_key.to_string(),
            identity,
            stable_ids,
            software,
            headers,
            body_cloak,
            transport: if provider == Provider::Claude {
                TransportProfile::claude()
            } else {
                TransportProfile::default_for(client_provider)
            },
            behavior: BehaviorProfile::for_partner(provider),
        }
    }

    pub fn for_codex(
        account_id: &str,
        device_identity: AccountDeviceIdentity,
        client_version: &str,
    ) -> Result<Self, &'static str> {
        let stable_ids = StableIds::from_identity(&device_identity);
        let software = SoftwareProfile {
            app_version: client_version.to_string(),
            sdk_version: String::new(),
            runtime_version: String::new(),
            os: device_identity.stainless_os().to_string(),
            os_version: device_identity.os_version().to_string(),
            arch: device_identity.stainless_arch().to_string(),
            terminal: device_identity.terminal().to_string(),
            locale: device_identity.locale().to_string(),
            timezone: device_identity.timezone().to_string(),
            browser_user_agent: device_identity.browser_user_agent().to_string(),
        };
        let mut base = HeaderMap::new();
        crate::providers::chatgpt::CodexIdentityEnvelope::for_account_device(
            account_id,
            client_version,
            device_identity.clone(),
        )?
        .insert(&mut base);
        let user_agent = base
            .get(USER_AGENT)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        Ok(Self {
            provider: ClientProvider::Codex,
            policy: CloakPolicy::Always,
            credential: CredentialKind::OAuthGrant,
            account_key: account_id.to_string(),
            identity: device_identity,
            stable_ids,
            software,
            headers: HeaderProfile {
                user_agent,
                originator: Some(crate::providers::chatgpt::CODEX_ORIGINATOR.to_string()),
                x_app: None,
                stainless: None,
                base,
            },
            body_cloak: BodyCloakProfile { claude: None },
            transport: TransportProfile::codex(),
            behavior: BehaviorProfile::default(),
        })
    }

    pub fn with_policy(mut self, policy: CloakPolicy) -> Self {
        self.policy = policy;
        self
    }

    pub fn provider(&self) -> ClientProvider {
        self.provider
    }

    pub fn policy(&self) -> CloakPolicy {
        self.policy
    }

    pub fn credential_kind(&self) -> CredentialKind {
        self.credential
    }

    pub fn account_key(&self) -> &str {
        &self.account_key
    }

    pub fn stable_ids(&self) -> &StableIds {
        &self.stable_ids
    }

    pub fn software(&self) -> &SoftwareProfile {
        &self.software
    }

    pub fn headers(&self) -> &HeaderProfile {
        &self.headers
    }

    pub fn body_cloak(&self) -> &BodyCloakProfile {
        &self.body_cloak
    }

    pub fn transport(&self) -> &TransportProfile {
        &self.transport
    }

    pub fn behavior(&self) -> &BehaviorProfile {
        &self.behavior
    }

    pub fn claude_session_id(&self, conversation_seed: &str) -> String {
        self.identity.claude_session_id(conversation_seed)
    }

    pub fn claude_prompt_id(&self, conversation_seed: &str, prompt_text: &str) -> String {
        self.identity
            .claude_prompt_id(conversation_seed, prompt_text)
    }

    pub fn claude_request_id(&self, session_id: &str, body_digest: &[u8]) -> String {
        self.identity.claude_request_id(session_id, body_digest)
    }

    /// Request headers for one Claude Code Messages or count_tokens call.
    pub fn claude_headers(
        &self,
        session_id: &str,
        prompt_id: &str,
        client_request_id: &str,
        count_tokens: bool,
    ) -> HeaderMap {
        let mut headers = self.headers.headers();
        let software = &self.software;
        let user_agent = format!("claude-cli/{} (external, cli)", software.app_version);
        headers.insert(
            USER_AGENT,
            HeaderValue::from_str(&user_agent).expect("claude user agent is ASCII"),
        );
        headers.insert("x-app", HeaderValue::from_static("cli"));
        headers.insert(
            "anthropic-dangerous-direct-browser-access",
            HeaderValue::from_static("true"),
        );
        headers.insert("x-stainless-retry-count", HeaderValue::from_static("0"));
        headers.insert("x-stainless-runtime", HeaderValue::from_static("node"));
        headers.insert("x-stainless-lang", HeaderValue::from_static("js"));
        if !count_tokens {
            headers.insert("x-stainless-timeout", HeaderValue::from_static("600"));
        } else {
            headers.remove("x-stainless-timeout");
        }
        headers.insert(
            "x-stainless-arch",
            HeaderValue::from_str(&software.arch).expect("stainless arch is ASCII"),
        );
        headers.insert(
            "x-stainless-os",
            HeaderValue::from_str(&software.os).expect("stainless os is ASCII"),
        );
        headers.insert(
            "x-stainless-package-version",
            HeaderValue::from_str(&software.sdk_version).expect("stainless package is ASCII"),
        );
        headers.insert(
            "x-stainless-runtime-version",
            HeaderValue::from_str(&software.runtime_version).expect("stainless runtime is ASCII"),
        );
        headers.insert(
            "anthropic-version",
            HeaderValue::from_static(crate::providers::claude::DEFAULT_VERSION),
        );
        headers.insert(
            HeaderName::from_static("x-claude-code-session-id"),
            HeaderValue::from_str(session_id).expect("claude session id is ASCII"),
        );
        headers.insert(
            HeaderName::from_static("x-client-request-id"),
            HeaderValue::from_str(client_request_id).expect("claude request id is ASCII"),
        );
        if !count_tokens {
            headers.insert(
                HeaderName::from_static("x-claude-code-prompt-id"),
                HeaderValue::from_str(prompt_id).expect("claude prompt id is ASCII"),
            );
            headers.insert(
                HeaderName::from_static("x-claude-1p-request-class"),
                HeaderValue::from_static("main"),
            );
            headers.insert(
                HeaderName::from_static("x-claude-code-request-class"),
                HeaderValue::from_static("main"),
            );
            headers.insert(
                HeaderName::from_static("x-claude-code-sandy-plover"),
                HeaderValue::from_static("[]"),
            );
        }
        headers.insert("accept", HeaderValue::from_static("application/json"));
        headers.insert(
            "accept-encoding",
            HeaderValue::from_static(self.transport.accept_encoding),
        );
        headers.insert("connection", HeaderValue::from_static("keep-alive"));
        headers
    }
}

/// Request extension that keeps a provider on TCP instead of opportunistic HTTP/3.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DisableHttp3;

/// Result of classifying a request before choosing passthrough or cloaking.
pub fn should_cloak(policy: CloakPolicy, detection: ClientDetection) -> bool {
    policy.should_cloak(detection)
}

/// Convenience for callers that only have a provider and a parsed body.
pub fn detect(provider: ClientProvider, headers: &HeaderMap, body: &Value) -> ClientDetection {
    ClientClassifier::detect(provider, headers, body)
}
