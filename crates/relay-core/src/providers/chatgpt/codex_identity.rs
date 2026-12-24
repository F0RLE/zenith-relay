use reqwest::header::{HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use std::sync::{LazyLock, RwLock};

// Relay-owned OAuth calls start on the last verified stable Rust Codex release
// and may advance only to a newer stable release fetched from the official
// release feed. API-key routes preserve the downstream client's identity
// headers instead.
pub const CODEX_STABLE_FALLBACK_VERSION: &str = "0.179.0";
pub const CODEX_CLIENT_VERSION: &str = CODEX_STABLE_FALLBACK_VERSION;
pub const CODEX_ORIGINATOR: &str = "codex_cli_rs";

static CONFIGURED_CODEX_CLIENT_VERSION: LazyLock<RwLock<String>> =
    LazyLock::new(|| RwLock::new(CODEX_CLIENT_VERSION.to_string()));

/// Returns the newest verified stable Codex Rust release configured for this
/// process. A built-in fallback remains available before the first network
/// refresh or when GitHub cannot be reached.
pub fn configured_codex_client_version() -> String {
    crate::poison::read(&CONFIGURED_CODEX_CLIENT_VERSION).clone()
}

/// Replaces the process-wide Codex release after the host verifies it from the
/// official release feed. Pre-release tags, delayed results, and equal versions
/// are ignored, so the process can never downgrade or move onto an alpha/beta.
pub fn configure_codex_client_version(candidate_version: &str) -> bool {
    let mut configured = crate::poison::write(&CONFIGURED_CODEX_CLIENT_VERSION);
    if !is_newer_official_release(candidate_version, &configured) {
        return false;
    }
    *configured = candidate_version.to_string();
    true
}

fn is_newer_official_release(candidate: &str, configured: &str) -> bool {
    let (Ok(candidate), Ok(configured)) = (
        semver::Version::parse(candidate),
        semver::Version::parse(configured),
    ) else {
        return false;
    };
    candidate.pre.is_empty() && configured.pre.is_empty() && candidate > configured
}

#[derive(Clone, Debug)]
pub struct CodexIdentityEnvelope {
    account_id: HeaderValue,
    originator: HeaderValue,
    user_agent: HeaderValue,
    version: HeaderValue,
    client_version: String,
    device_identity: Option<super::AccountDeviceIdentity>,
}

impl CodexIdentityEnvelope {
    pub fn standard(account_id: &str) -> Result<Self, &'static str> {
        let client_version = configured_codex_client_version();
        Self::new(account_id, &client_version)
    }

    pub fn new(account_id: &str, client_version: &str) -> Result<Self, &'static str> {
        if account_id.is_empty() || account_id.len() > 512 {
            return Err("ChatGPT account id is invalid");
        }
        if !valid_codex_client_version(client_version) {
            return Err("Codex client version is invalid");
        }
        let mut account_id = HeaderValue::from_str(account_id)
            .map_err(|_| "ChatGPT account id contains invalid header characters")?;
        account_id.set_sensitive(true);
        let user_agent = HeaderValue::from_str(&codex_user_agent_for_device(
            &super::AccountDeviceIdentity::new("codex-default"),
            client_version,
        ))
        .map_err(|_| "Codex user agent is invalid")?;
        let version =
            HeaderValue::from_str(client_version).map_err(|_| "Codex client version is invalid")?;
        Ok(Self {
            account_id,
            originator: HeaderValue::from_static(CODEX_ORIGINATOR),
            user_agent,
            version,
            client_version: client_version.to_string(),
            device_identity: None,
        })
    }

    pub fn for_account_device(
        account_id: &str,
        client_version: &str,
        device_identity: super::AccountDeviceIdentity,
    ) -> Result<Self, &'static str> {
        let mut identity = Self::new(account_id, client_version)?;
        identity.user_agent = HeaderValue::from_str(&codex_user_agent(
            client_version,
            device_identity.os_name(),
            device_identity.os_version(),
            device_identity.architecture(),
            device_identity.terminal(),
        ))
        .map_err(|_| "Codex user agent is invalid")?;
        identity.device_identity = Some(device_identity);
        Ok(identity)
    }

    pub fn client_version(&self) -> &str {
        &self.client_version
    }

    pub fn with_client_version(&self, client_version: &str) -> Result<Self, &'static str> {
        let account_id = self
            .account_id
            .to_str()
            .map_err(|_| "ChatGPT account id is invalid")?;
        match &self.device_identity {
            Some(device) => Self::for_account_device(account_id, client_version, device.clone()),
            None => Self::new(account_id, client_version),
        }
    }

    /// Rebuilds the envelope with the current process release while retaining
    /// only the already-validated account header. This avoids stale identity
    /// headers in a gateway that was started before a background update.
    pub fn with_configured_client_version(&self) -> Result<Self, &'static str> {
        let client_version = configured_codex_client_version();
        self.with_client_version(&client_version)
    }

    /// Applies Relay's account binding and client profile to discovery and
    /// quota probes. Gateway forwarding uses `insert` on the existing headers.
    pub fn apply(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let mut headers = HeaderMap::new();
        self.insert(&mut headers);
        request.headers(headers)
    }

    /// Preserve a complete client profile as one unit. An incomplete profile
    /// uses the entire Relay envelope, never a mixture of the two clients.
    pub fn insert(&self, headers: &mut HeaderMap) {
        let complete_profile = self.device_identity.is_none()
            && [USER_AGENT.as_str(), "version", "originator"]
                .iter()
                .all(|name| {
                    let mut values = headers.get_all(*name).iter();
                    values.next().is_some_and(|value| {
                        value
                            .to_str()
                            .ok()
                            .is_some_and(|value| !value.trim().is_empty() && value.len() <= 1024)
                    }) && values.next().is_none()
                })
            && headers["version"]
                .to_str()
                .ok()
                .is_some_and(valid_codex_client_version);
        if !complete_profile {
            headers.insert(USER_AGENT, self.user_agent.clone());
            headers.insert(HeaderName::from_static("version"), self.version.clone());
            headers.insert(
                HeaderName::from_static("originator"),
                self.originator.clone(),
            );
        }
        if let Some(device) = &self.device_identity {
            headers.insert(
                HeaderName::from_static("x-codex-installation-id"),
                HeaderValue::from_str(device.installation_id())
                    .expect("validated account installation id"),
            );
        }
        for name in [
            "x-oai-attestation",
            "openai-project",
            "openai-organization",
            "x-openai-project",
            "x-openai-organization",
        ] {
            headers.remove(name);
        }
        // This is an account-binding header, not a client identity header.
        // Never allow a forwarded value to bind a request to another account.
        headers.insert(
            HeaderName::from_static("chatgpt-account-id"),
            self.account_id.clone(),
        );
    }
}

/// Official Codex CLI User-Agent for the configured release and the synthetic
/// account device profile. Used by OAuth/refresh and other account-level
/// requests that do not yet carry a ChatGPT account binding header.
pub fn codex_user_agent_default() -> String {
    codex_user_agent_for_device(
        &super::AccountDeviceIdentity::new("codex-oauth-default"),
        &configured_codex_client_version(),
    )
}

/// Official Codex CLI User-Agent for one account's saved device profile.
pub fn codex_user_agent_for_device(
    device: &super::AccountDeviceIdentity,
    client_version: &str,
) -> String {
    codex_user_agent(
        client_version,
        device.os_name(),
        device.os_version(),
        device.architecture(),
        device.terminal(),
    )
}

pub fn valid_codex_client_version(client_version: &str) -> bool {
    !client_version.is_empty()
        && client_version.len() <= 64
        && client_version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'+' | b'_'))
}

fn codex_user_agent(
    client_version: &str,
    os_name: &str,
    os_version: &str,
    architecture: &str,
    terminal: &str,
) -> String {
    format!(
        "{CODEX_ORIGINATOR}/{client_version} ({os_name} {os_version}; {architecture}) {terminal}"
    )
}

#[cfg(test)]
fn sanitize_user_agent_token(user_agent_token: &str) -> String {
    user_agent_token
        .trim()
        .chars()
        .take(128)
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.' | '/') {
                character
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_envelope_keeps_originator_user_agent_and_version_consistent() {
        let identity = CodexIdentityEnvelope::new("account-1", CODEX_CLIENT_VERSION).unwrap();
        let mut headers = HeaderMap::new();
        identity.insert(&mut headers);

        assert_eq!(identity.client_version(), CODEX_CLIENT_VERSION);
        assert_eq!(headers["originator"], CODEX_ORIGINATOR);
        assert_eq!(headers["version"], CODEX_CLIENT_VERSION);
        assert!(
            headers[USER_AGENT]
                .to_str()
                .unwrap()
                .starts_with(&format!("{CODEX_ORIGINATOR}/{CODEX_CLIENT_VERSION} ("))
        );
        assert_eq!(headers["chatgpt-account-id"], "account-1");
    }

    #[test]
    fn user_agent_uses_the_official_codex_shape() {
        assert_eq!(
            codex_user_agent(
                CODEX_CLIENT_VERSION,
                "Windows",
                "10.0",
                "x86_64",
                "WindowsTerminal"
            ),
            "codex_cli_rs/0.179.0 (Windows 10.0; x86_64) WindowsTerminal"
        );
    }

    #[test]
    fn explicit_client_versions_remain_available_for_downstream_clients() {
        let identity = CodexIdentityEnvelope::new("account-1", CODEX_CLIENT_VERSION).unwrap();
        let client_identity = identity.with_client_version("0.154.0").unwrap();
        assert_eq!(client_identity.client_version(), "0.154.0");
        assert_eq!(identity.client_version(), CODEX_CLIENT_VERSION);
    }

    #[test]
    fn client_version_validation_is_shared_by_gateway_and_identity_headers() {
        assert!(valid_codex_client_version(CODEX_CLIENT_VERSION));
        assert!(valid_codex_client_version("release_test+1"));
        assert!(!valid_codex_client_version(""));
        assert!(!valid_codex_client_version("0.155.0-alpha.3\ninvalid"));
        assert!(!valid_codex_client_version(&"a".repeat(65)));
    }

    #[test]
    fn newer_verified_release_never_downgrades_process_identity() {
        assert!(is_newer_official_release("0.180.0", CODEX_CLIENT_VERSION));
        assert!(!is_newer_official_release(CODEX_CLIENT_VERSION, "0.180.0"));
        assert!(!is_newer_official_release(
            CODEX_CLIENT_VERSION,
            CODEX_CLIENT_VERSION
        ));
        assert!(!is_newer_official_release(
            "0.180.0-alpha.1",
            CODEX_CLIENT_VERSION
        ));
        assert!(!is_newer_official_release(
            "not-semver",
            CODEX_CLIENT_VERSION
        ));
    }

    #[test]
    fn user_agent_tokens_are_header_safe_and_bounded() {
        assert_eq!(
            sanitize_user_agent_token(" Windows Terminal 1.2\n"),
            "Windows_Terminal_1.2"
        );
        assert_eq!(sanitize_user_agent_token(&"x".repeat(129)).len(), 128);
    }

    #[test]
    fn insert_preserves_downstream_identity_but_owns_account_binding() {
        let identity =
            CodexIdentityEnvelope::new("selected-account", CODEX_CLIENT_VERSION).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static("client/9.9"));
        headers.insert(
            HeaderName::from_static("originator"),
            HeaderValue::from_static("ChatGPT Desktop"),
        );
        headers.insert(
            HeaderName::from_static("version"),
            HeaderValue::from_static("9.9.9"),
        );
        headers.insert(
            HeaderName::from_static("chatgpt-account-id"),
            HeaderValue::from_static("client-selected-account"),
        );

        identity.insert(&mut headers);

        assert_eq!(headers[USER_AGENT], "client/9.9");
        assert_eq!(headers["originator"], "ChatGPT Desktop");
        assert_eq!(headers["version"], "9.9.9");
        assert_eq!(headers["chatgpt-account-id"], "selected-account");
    }

    #[test]
    fn account_device_replaces_forwarded_client_identity() {
        let device = super::super::AccountDeviceIdentity::new("synthetic-local-account");
        let identity = CodexIdentityEnvelope::for_account_device(
            "selected-account",
            CODEX_CLIENT_VERSION,
            device.clone(),
        )
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static("client/9.9"));
        headers.insert(
            HeaderName::from_static("originator"),
            HeaderValue::from_static("client-originator"),
        );
        headers.insert(
            HeaderName::from_static("version"),
            HeaderValue::from_static("9.9.9"),
        );
        headers.insert(
            HeaderName::from_static("x-codex-installation-id"),
            HeaderValue::from_static("client-installation"),
        );

        identity.insert(&mut headers);

        assert_eq!(headers["x-codex-installation-id"], device.installation_id());
        assert_eq!(headers["originator"], CODEX_ORIGINATOR);
        assert_eq!(headers["version"], CODEX_CLIENT_VERSION);
        assert!(
            headers[USER_AGENT]
                .to_str()
                .unwrap()
                .contains(device.os_name())
        );
        assert!(!headers[USER_AGENT].to_str().unwrap().contains("client/9.9"));
    }

    #[test]
    fn insert_fills_missing_identity_headers_from_relay_fallback() {
        let identity = CodexIdentityEnvelope::new("selected-account", "0.155.0").unwrap();
        let mut headers = HeaderMap::new();

        identity.insert(&mut headers);

        assert!(
            headers[USER_AGENT]
                .to_str()
                .unwrap()
                .starts_with("codex_cli_rs/0.155.0 (")
        );
        assert_eq!(headers["originator"], CODEX_ORIGINATOR);
        assert_eq!(headers["version"], "0.155.0");
        assert_eq!(headers["chatgpt-account-id"], "selected-account");
    }
}
