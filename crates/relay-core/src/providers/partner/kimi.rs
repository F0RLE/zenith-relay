//! A stable per-account device profile for Kimi Code CLI. The device ID and
//! synthetic device fields are derived from the local account key, never from
//! the host name or host OS.
use super::Provider;
use crate::providers::account_device_identity::AccountDeviceIdentity;
use reqwest::header::{HeaderMap, HeaderValue};
use uuid::Uuid;

/// Public Kimi Code CLI release identity. Pinned so the wire matches a
/// shipped client until this value is intentionally refreshed.
const KIMI_CLI_VERSION: &str = "2.10.1";

#[derive(Clone, Eq, PartialEq)]
pub(crate) struct Device {
    id: Uuid,
    identity: AccountDeviceIdentity,
}

impl Device {
    pub(crate) fn for_login(provider: Provider) -> Option<Self> {
        matches!(provider, Provider::KimiCom | Provider::KimiAi).then(|| {
            let id: Uuid = uuid::Builder::from_random_bytes(rand::random()).into_uuid();
            let identity = AccountDeviceIdentity::new(&id.simple().to_string());
            Self { id, identity }
        })
    }

    /// Stable device for one local account. Reauthentication keeps the same
    /// device ID because the account key is the saved source identity.
    pub(crate) fn for_account(provider: Provider, account_key: &str) -> Option<Self> {
        if !matches!(provider, Provider::KimiCom | Provider::KimiAi) {
            return None;
        }
        let identity = AccountDeviceIdentity::new(account_key);
        let id = Uuid::parse_str(&identity.client_uuid("kimi-device", "")).ok()?;
        Some(Self { id, identity })
    }

    pub(super) fn parse(text: &str) -> Option<Self> {
        let id = Uuid::parse_str(text).ok()?;
        // Current grants store the 32 hex digits without dashes; earlier
        // grants remain readable in their hyphenated UUIDv4 form.
        if id.get_version_num() != 4
            || (id.simple().to_string() != text && id.hyphenated().to_string() != text)
        {
            return None;
        }
        let identity = AccountDeviceIdentity::new(&id.simple().to_string());
        Some(Self { id, identity })
    }

    pub(super) fn id(&self) -> String {
        self.id.simple().to_string()
    }

    pub(crate) fn from_grant(key: &str) -> Option<Self> {
        let (provider, device, _) = super::parts(key)?;
        match provider {
            Provider::KimiCom | Provider::KimiAi => Self::parse(device?),
            _ => None,
        }
    }

    pub(crate) fn headers(&self) -> HeaderMap {
        let mut headers = common_headers();
        let mut id = HeaderValue::from_str(&self.id()).expect("device id is ASCII");
        id.set_sensitive(true);
        headers.insert("x-msh-device-id", id);
        let device_name = self.identity.device_name();
        let device_model = kimi_device_model(&self.identity);
        let os_version = self.identity.os_version();
        headers.insert(
            "x-msh-device-name",
            HeaderValue::from_str(&device_name).expect("device name is ASCII"),
        );
        headers.insert(
            "x-msh-device-model",
            HeaderValue::from_str(&device_model).expect("device model is ASCII"),
        );
        headers.insert(
            "x-msh-os-version",
            HeaderValue::from_str(os_version).expect("os version is ASCII"),
        );
        let metadata = serde_json::json!({
            "device_name": device_name,
            "device_model": device_model,
            "os_version": os_version,
        });
        headers.insert(
            "x-msh-client-metadata",
            HeaderValue::from_str(&metadata.to_string()).expect("client metadata is ASCII"),
        );
        headers
    }
}

fn kimi_device_model(identity: &AccountDeviceIdentity) -> String {
    let os = match identity.os_name() {
        "Windows" => "windows",
        "Mac OS" => "macos",
        _ => "linux",
    };
    let arch = match identity.stainless_arch() {
        "arm64" => "aarch64",
        _ => "x86_64",
    };
    format!("{os} {arch}")
}

pub(crate) fn common_headers() -> HeaderMap {
    let version = super::client::client_version("RELAY_KIMI_CLIENT_VERSION", KIMI_CLI_VERSION);
    let mut headers = HeaderMap::new();
    headers.insert(
        "user-agent",
        HeaderValue::from_str(&format!("kimi-code-cli/{version}"))
            .expect("kimi user agent is ASCII"),
    );
    headers.insert("x-msh-platform", HeaderValue::from_static("kimi_code_cli"));
    headers.insert(
        "x-msh-version",
        HeaderValue::from_str(&version).expect("kimi client version is ASCII"),
    );
    headers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_headers_are_stable_per_account_and_never_include_host_details() {
        let first = Device::for_account(Provider::KimiCom, "source-one").unwrap();
        let again = Device::for_account(Provider::KimiCom, "source-one").unwrap();
        let second = Device::for_account(Provider::KimiCom, "source-two").unwrap();
        assert_eq!(first.id(), again.id());
        assert_ne!(first.id(), second.id());
        let headers = first.headers();
        assert!(headers["x-msh-device-id"].is_sensitive());
        assert_eq!(headers["x-msh-device-id"], first.id());
        assert!(!headers["x-msh-device-name"].is_empty());
        assert!(!headers["x-msh-device-model"].is_empty());
        assert!(!headers["x-msh-os-version"].is_empty());
        let metadata: serde_json::Value =
            serde_json::from_str(headers["x-msh-client-metadata"].to_str().unwrap()).unwrap();
        assert_eq!(
            metadata["device_name"],
            headers["x-msh-device-name"].to_str().unwrap()
        );
        assert_eq!(
            metadata["device_model"],
            headers["x-msh-device-model"].to_str().unwrap()
        );
        assert_eq!(
            metadata["os_version"],
            headers["x-msh-os-version"].to_str().unwrap()
        );
        let hostname = std::env::var("COMPUTERNAME").unwrap_or_default();
        if !hostname.is_empty() {
            assert_ne!(headers["x-msh-device-name"], hostname);
        }
    }

    #[test]
    fn legacy_device_parse_remains_stable() {
        let device = Device::parse("b9aa71bb-4bac-4844-9ff3-724da1f2095b").expect("legacy UUID");
        assert_eq!(device.id(), "b9aa71bb4bac48449ff3724da1f2095b");
        assert_eq!(
            device.id(),
            Device::parse("b9aa71bb-4bac-4844-9ff3-724da1f2095b")
                .unwrap()
                .id()
        );
    }
}
