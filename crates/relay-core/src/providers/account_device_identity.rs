use reqwest::header::{HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use sha2::{Digest, Sha256};
use std::fmt;

/// Stable, local-account-scoped transport identity.
///
/// The identifier is derived from Relay's local account ID, not from provider
/// credentials or host hardware. Reauthentication therefore keeps the device,
/// while a newly imported local account receives an independent profile.
#[derive(Clone, Eq, PartialEq)]
pub struct AccountDeviceIdentity {
    installation_id: String,
    os_name: &'static str,
    os_version: &'static str,
    architecture: &'static str,
    terminal: &'static str,
    browser_user_agent: &'static str,
    browser_platform: &'static str,
    browser_platform_class: &'static str,
    stainless_os: &'static str,
}

impl AccountDeviceIdentity {
    pub fn new(local_account_id: &str) -> Self {
        let digest = Sha256::digest(
            [
                b"zenith-relay/account-device/v1\0".as_slice(),
                local_account_id.as_bytes(),
            ]
            .concat(),
        );
        let mut installation = [0_u8; 16];
        installation.copy_from_slice(&digest[..16]);
        installation[6] = (installation[6] & 0x0f) | 0x40;
        installation[8] = (installation[8] & 0x3f) | 0x80;
        let profile = match digest[16] % 4 {
            0 => Self::windows("10.0", "WindowsTerminal"),
            1 => Self::windows("11", "WindowsTerminal"),
            2 => Self::macos(),
            _ => Self::linux(),
        };
        Self {
            installation_id: uuid::Uuid::from_bytes(installation).to_string(),
            ..profile
        }
    }

    fn windows(os_version: &'static str, terminal: &'static str) -> Self {
        Self {
            installation_id: String::new(),
            os_name: "Windows",
            os_version,
            architecture: "x86_64",
            terminal,
            browser_user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/154.0.0.0 Safari/537.36",
            browser_platform: "Windows",
            browser_platform_class: "PC",
            stainless_os: "Windows",
        }
    }

    fn macos() -> Self {
        Self {
            installation_id: String::new(),
            os_name: "Mac OS",
            os_version: "14.7",
            // This is an x86_64 macOS profile whose browser uses the standard
            // frozen Chrome UA. Do not describe it as Apple Silicon downstream.
            architecture: "x86_64",
            terminal: "Apple_Terminal",
            browser_user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/154.0.0.0 Safari/537.36",
            browser_platform: "macOS",
            browser_platform_class: "Mac",
            stainless_os: "MacOS",
        }
    }

    fn linux() -> Self {
        Self {
            installation_id: String::new(),
            os_name: "Linux",
            os_version: "6.8",
            architecture: "x86_64",
            terminal: "unknown",
            browser_user_agent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/154.0.0.0 Safari/537.36",
            browser_platform: "Linux",
            browser_platform_class: "PC",
            stainless_os: "Linux",
        }
    }

    pub(crate) fn installation_id(&self) -> &str {
        &self.installation_id
    }

    /// Per-account machine identity sent to providers that key a device on
    /// `x-machine-id`. Derived from the saved device profile key, never host
    /// hardware, and stable across reauthentication and runtime rebuilds.
    pub fn machine_id(&self) -> &str {
        &self.installation_id
    }

    /// Per-account Antigravity window session. Distinct from the machine ID so
    /// a session can be reset without changing the device identity.
    pub fn antigravity_session_id(&self) -> String {
        let digest = Sha256::digest(
            [
                b"zenith-relay/antigravity-session/v1\0".as_slice(),
                self.installation_id.as_bytes(),
            ]
            .concat(),
        );
        let mut session = [0_u8; 16];
        session.copy_from_slice(&digest[..16]);
        session[6] = (session[6] & 0x0f) | 0x40;
        session[8] = (session[8] & 0x3f) | 0x80;
        uuid::Uuid::from_bytes(session).to_string()
    }

    /// Antigravity's `aidev_client` user-agent platform pair for this profile.
    pub(crate) fn antigravity_platform(&self) -> (&'static str, &'static str) {
        match self.os_name {
            "Windows" => ("windows", "amd64"),
            "Mac OS" => ("darwin", "amd64"),
            _ => ("linux", "amd64"),
        }
    }

    /// Dynamic SIWC client registration is tied to the same local-account
    /// installation. The issued OAuth client ID remains provider-owned.
    pub fn siwc_host_id(&self) -> String {
        format!("urn:uuid:{}", self.installation_id)
    }

    pub(crate) fn os_name(&self) -> &str {
        self.os_name
    }

    pub(crate) fn os_version(&self) -> &str {
        self.os_version
    }

    pub(crate) fn architecture(&self) -> &str {
        self.architecture
    }

    pub(crate) fn terminal(&self) -> &str {
        self.terminal
    }

    pub(crate) fn stainless_os(&self) -> &'static str {
        self.stainless_os
    }

    pub(crate) fn stainless_arch(&self) -> &'static str {
        match self.architecture {
            "aarch64" => "arm64",
            "x86" => "x32",
            _ => "x64",
        }
    }

    /// Lowercase OS token used by CLI user agents on the synthetic profile.
    pub(crate) fn os_token(&self) -> &'static str {
        match self.os_name {
            "Windows" => "windows",
            "Mac OS" => "macos",
            _ => "linux",
        }
    }

    /// Architecture token used by CLI user agents on the synthetic profile.
    pub(crate) fn arch_token(&self) -> &'static str {
        match self.architecture {
            "aarch64" => "aarch64",
            _ => "x86_64",
        }
    }

    /// OS token used by Devin's hosted chat metadata (Go-style names).
    pub(crate) fn devin_os_token(&self) -> &'static str {
        match self.os_name {
            "Windows" => "windows",
            "Mac OS" => "darwin",
            _ => "linux",
        }
    }

    pub(crate) fn locale(&self) -> &'static str {
        "en-US"
    }

    pub(crate) fn timezone(&self) -> &'static str {
        "UTC"
    }

    /// Synthetic computer name for clients that send a device name. It is
    /// derived from the local account profile and never reads the host name.
    pub(crate) fn device_name(&self) -> String {
        let digest = Sha256::digest(
            [
                b"zenith-relay/device-name/v1\0".as_slice(),
                self.installation_id.as_bytes(),
            ]
            .concat(),
        );
        let suffix = hex::encode(&digest[..2]).to_ascii_uppercase();
        match self.os_name {
            "Windows" => format!("DESKTOP-{suffix}"),
            "Mac OS" => format!("MacBook-Pro-{suffix}"),
            _ => format!("linux-{suffix}"),
        }
    }

    /// Claude Code's 64-hex device identifier, stable for one local account.
    pub(crate) fn claude_device_id(&self) -> String {
        let digest = Sha256::digest(
            [
                b"zenith-relay/claude-device/v1\0".as_slice(),
                self.installation_id.as_bytes(),
            ]
            .concat(),
        );
        hex::encode(digest)
    }

    pub(crate) fn claude_account_uuid(&self) -> String {
        self.deterministic_uuid("claude-account", "")
    }

    pub(crate) fn claude_session_id(&self, conversation_seed: &str) -> String {
        self.deterministic_uuid("claude-session", conversation_seed)
    }

    pub(crate) fn claude_prompt_id(&self, conversation_seed: &str, prompt_text: &str) -> String {
        self.deterministic_uuid(
            "claude-prompt",
            &format!("{conversation_seed}\0{prompt_text}"),
        )
    }

    pub(crate) fn claude_request_id(&self, session_id: &str, body_digest: &[u8]) -> String {
        self.deterministic_uuid(
            "claude-request",
            &format!("{session_id}\0{}", hex::encode(body_digest)),
        )
    }

    pub(crate) fn client_uuid(&self, purpose: &str, material: &str) -> String {
        self.deterministic_uuid(purpose, material)
    }

    fn deterministic_uuid(&self, purpose: &str, material: &str) -> String {
        let digest = Sha256::digest(
            [
                b"zenith-relay/account-profile/v1\0".as_slice(),
                purpose.as_bytes(),
                b"\0",
                self.installation_id.as_bytes(),
                b"\0",
                material.as_bytes(),
            ]
            .concat(),
        );
        let mut bytes = [0_u8; 16];
        bytes.copy_from_slice(&digest[..16]);
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        uuid::Uuid::from_bytes(bytes).to_string()
    }

    pub fn browser_user_agent(&self) -> &str {
        self.browser_user_agent
    }

    pub(crate) fn apply_browser_headers(&self, headers: &mut HeaderMap) {
        headers.insert(
            USER_AGENT,
            HeaderValue::from_static(self.browser_user_agent),
        );
        for (name, value) in [
            // Client Hint string values include the quotes required by the
            // structured-field grammar; the BPS-specific header uses the
            // provider's unquoted captured-platform value.
            (
                "sec-ch-ua-platform",
                match self.browser_platform {
                    "Windows" => "\"Windows\"",
                    "macOS" => "\"macOS\"",
                    "Linux" => "\"Linux\"",
                    _ => unreachable!("fixed browser platform profiles"),
                },
            ),
            (
                "x-openai-internal-basispoints-browser-ua-platform",
                self.browser_platform,
            ),
            (
                "x-openai-internal-basispoints-browser-platform",
                self.browser_platform_class,
            ),
            ("x-stainless-os", self.stainless_os),
        ] {
            headers.insert(
                HeaderName::from_static(name),
                HeaderValue::from_static(value),
            );
        }
    }

    #[cfg(test)]
    pub(crate) fn browser_platform(&self) -> &str {
        self.browser_platform
    }
}

impl fmt::Debug for AccountDeviceIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AccountDeviceIdentity")
            .field("installation_id", &"[redacted]")
            .field("os_name", &self.os_name)
            .field("os_version", &self.os_version)
            .field("architecture", &self.architecture)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_stable_per_local_account_and_independent_between_accounts() {
        let first = AccountDeviceIdentity::new("local-account-one");
        let second = AccountDeviceIdentity::new("local-account-two");
        assert_eq!(first, AccountDeviceIdentity::new("local-account-one"));
        assert_ne!(first.installation_id(), second.installation_id());
        assert_ne!(first.siwc_host_id(), second.siwc_host_id());
        assert_eq!(
            first.siwc_host_id(),
            AccountDeviceIdentity::new("local-account-one").siwc_host_id()
        );
        assert!(uuid::Uuid::parse_str(first.installation_id()).is_ok());
        assert_eq!(
            first.siwc_host_id(),
            format!("urn:uuid:{}", first.installation_id())
        );
        assert_ne!(
            (
                first.os_name(),
                first.os_version(),
                first.browser_user_agent(),
            ),
            (
                second.os_name(),
                second.os_version(),
                second.browser_user_agent(),
            )
        );
    }

    #[test]
    fn antigravity_identity_is_stable_isolated_and_platform_consistent() {
        let first = AccountDeviceIdentity::new("local-account-one");
        let second = AccountDeviceIdentity::new("local-account-two");
        assert_eq!(first.machine_id(), first.installation_id());
        assert_eq!(
            first.machine_id(),
            AccountDeviceIdentity::new("local-account-one").machine_id()
        );
        assert_ne!(first.machine_id(), second.machine_id());
        assert_eq!(
            first.antigravity_session_id(),
            AccountDeviceIdentity::new("local-account-one").antigravity_session_id()
        );
        assert_ne!(
            first.antigravity_session_id(),
            second.antigravity_session_id()
        );
        assert_ne!(first.antigravity_session_id(), first.machine_id());
        assert!(uuid::Uuid::parse_str(&first.antigravity_session_id()).is_ok());
        for index in 0..32 {
            let identity = AccountDeviceIdentity::new(&format!("synthetic-account-{index}"));
            let (os_type, arch) = identity.antigravity_platform();
            assert!(matches!(os_type, "windows" | "darwin" | "linux"));
            assert_eq!(arch, "amd64");
            assert_eq!(
                os_type,
                match identity.os_name() {
                    "Windows" => "windows",
                    "Mac OS" => "darwin",
                    _ => "linux",
                }
            );
        }
    }

    #[test]
    fn browser_and_hardware_fields_describe_the_same_platform() {
        for index in 0..32 {
            let identity = AccountDeviceIdentity::new(&format!("synthetic-account-{index}"));
            let platform = match identity.os_name() {
                "Windows" => "Windows",
                "Mac OS" => "macOS",
                "Linux" => "Linux",
                other => panic!("unexpected profile: {other}"),
            };
            assert_eq!(identity.browser_platform(), platform);
            assert!(!identity.browser_user_agent().is_empty());
            assert_eq!(identity.architecture(), "x86_64");
            let mut headers = HeaderMap::new();
            identity.apply_browser_headers(&mut headers);
            assert_eq!(
                headers["sec-ch-ua-platform"].to_str().unwrap(),
                format!("\"{platform}\"")
            );
            if identity.browser_user_agent().contains("Intel Mac OS X") {
                assert_eq!(identity.os_name(), "Mac OS");
                assert_ne!(identity.architecture(), "arm64");
            }
        }
    }
}
