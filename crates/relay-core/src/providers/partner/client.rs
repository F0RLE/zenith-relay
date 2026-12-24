//! Pinned public client identities for partner OAuth and inference traffic.
//!
//! These strings mirror shipped first-party clients so a valid OAuth grant is
//! not accompanied by a distinct third-party header signature. They are not
//! secrets and carry no account identity.
use super::{Provider, kimi};
use crate::providers::account_device_identity::AccountDeviceIdentity;
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::{Method, RequestBuilder};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Claude Code CLI 2.1.353 / @anthropic-ai/sdk 0.128.0 / Node v26.12.1.
const CLAUDE_CLI_VERSION: &str = "2.1.353";
const CLAUDE_SDK_VERSION: &str = "0.128.0";
const CLAUDE_RUNTIME_VERSION: &str = "v26.12.1";

/// GitHub Copilot CLI 1.0.129 (Node v24.24.0 runtime token).
const COPILOT_CLI_VERSION: &str = "1.0.129";
const COPILOT_NODE_VERSION: &str = "v24.24.0";

/// Grok CLI interactive client (`grok-pager` / `grok-shell`).
const GROK_CLI_VERSION: &str = "1.0.116";

/// Meta Muse Code CLI.
const MUSE_CLI_VERSION: &str = "1.5.1";
pub(crate) const MUSE_API_VERSION: &str = "1.0.0";

/// Gemini Interactions API revision required on the per-user quota path.
pub(crate) const GEMINI_INTERACTIONS_API_REVISION: &str = "2026-05-20";

/// OpenCode's allowlisted Google AI Ultra desktop client attribution.
const GOOGLE_ULTRA_CLIENT_VERSION: &str = "opencode/2.6.6";

/// Antigravity Hub language-server release and its official changelist.
const ANTIGRAVITY_HUB_VERSION: &str = "2.42.0";
const ANTIGRAVITY_HUB_CHANGELIST: &str = "1047352452";

/// Known Hub release -> language_server changelist pairs. An unknown runtime
/// override keeps the pinned changelist unless RELAY_ANTIGRAVITY_CHANGELIST is
/// set, so the User-Agent never omits cl=.
const ANTIGRAVITY_HUB_CHANGELISTS: &[(&str, &str)] = &[
    ("2.23.0", "998057262"),
    ("2.24.0", "1000335682"),
    ("2.29.0", "1013060670"),
    ("2.32.1", "1021296516"),
    ("2.32.2", "1022991777"),
    ("2.33.0", "1023160026"),
    ("2.34.0", "1026637980"),
    ("2.35.0", "1028447422"),
    ("2.35.1", "1029194470"),
    ("2.35.2", "1029311855"),
    ("2.36.0", "1031268331"),
    ("2.37.0", "1033035865"),
    ("2.38.0", "1035709027"),
    ("2.39.0", "1038497264"),
    ("2.40.0", "1042482837"),
    ("2.40.1", "1044234510"),
    ("2.41.1", "1044616450"),
    ("2.41.2", "1045694864"),
    ("2.41.3", "1047239238"),
    ("2.42.0", "1047352452"),
];

/// Devin hosted-chat client name/version (distinct from the IDE version).
pub(crate) const DEVIN_CHAT_CLIENT_NAME: &str = "chisel";
const DEVIN_CHAT_CLIENT_VERSION: &str = "3000.17.20";

/// Runtime override for a pinned release token. Invalid values fall back to
/// the pinned default so a typo cannot send an unvalidated header value.
pub(crate) fn client_version(name: &str, fallback: &str) -> String {
    release_token(std::env::var(name).ok().as_deref(), fallback)
}

pub(crate) fn claude_cli_version() -> String {
    client_version("RELAY_CLAUDE_CLIENT_VERSION", CLAUDE_CLI_VERSION)
}

pub(crate) fn claude_sdk_version() -> &'static str {
    CLAUDE_SDK_VERSION
}

pub(crate) fn claude_runtime_version() -> &'static str {
    CLAUDE_RUNTIME_VERSION
}

pub(crate) fn version_for(provider: Provider) -> String {
    match provider {
        Provider::Claude => claude_cli_version(),
        Provider::Antigravity => {
            client_version("RELAY_ANTIGRAVITY_CLIENT_VERSION", ANTIGRAVITY_HUB_VERSION)
        }
        Provider::GrokBuild => client_version("RELAY_GROK_BUILD_CLIENT_VERSION", GROK_CLI_VERSION),
        Provider::Copilot => client_version("RELAY_COPILOT_CLIENT_VERSION", COPILOT_CLI_VERSION),
        Provider::MuseCode => client_version("RELAY_MUSE_CODE_CLIENT_VERSION", MUSE_CLI_VERSION),
        Provider::KimiAi | Provider::KimiCom => {
            client_version("RELAY_KIMI_CLIENT_VERSION", "2.10.1")
        }
        Provider::GoogleUltra => ultra_version()
            .ok()
            .flatten()
            .and_then(|value| value.to_str().ok().map(str::to_owned))
            .unwrap_or_default(),
        Provider::Devin => devin_chat_client_version(),
    }
}

fn release_token(value: Option<&str>, fallback: &str) -> String {
    let Some(value) = value.map(str::trim) else {
        return fallback.to_string();
    };
    let valid = !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'+' | b'_'));
    if valid {
        value.to_string()
    } else {
        fallback.to_string()
    }
}

fn resolve_changelist(version: &str, override_value: Option<&str>) -> String {
    let pinned = ANTIGRAVITY_HUB_CHANGELISTS
        .iter()
        .find(|(candidate, _)| *candidate == version)
        .map(|(_, changelist)| *changelist)
        .unwrap_or(ANTIGRAVITY_HUB_CHANGELIST);
    let Some(value) = override_value.map(str::trim) else {
        return pinned.to_string();
    };
    if !value.is_empty() && value.len() <= 20 && value.bytes().all(|byte| byte.is_ascii_digit()) {
        value.to_string()
    } else {
        pinned.to_string()
    }
}

fn antigravity_changelist(version: &str) -> String {
    resolve_changelist(
        version,
        std::env::var("RELAY_ANTIGRAVITY_CHANGELIST")
            .ok()
            .as_deref(),
    )
}

pub(super) fn ultra_version() -> Result<Option<HeaderValue>, crate::providers::access::Readiness> {
    use crate::providers::access::Readiness::InvalidConfiguration;
    match std::env::var("RELAY_GOOGLE_ULTRA_CLIENT_VERSION") {
        Ok(version)
            if !version.trim().is_empty()
                && version.len() <= 256
                && version.bytes().all(|b| b == b' ' || b.is_ascii_graphic()) =>
        {
            HeaderValue::from_str(&version)
                .map(Some)
                .map_err(|_| InvalidConfiguration)
        }
        Err(std::env::VarError::NotPresent) => {
            Ok(Some(HeaderValue::from_static(GOOGLE_ULTRA_CLIENT_VERSION)))
        }
        _ => Err(InvalidConfiguration),
    }
}

pub(crate) fn headers(provider: Provider) -> HeaderMap {
    match provider {
        Provider::Claude => claude(),
        Provider::Antigravity => {
            let mut headers = HeaderMap::new();
            headers.insert(
                "user-agent",
                HeaderValue::from_str(&antigravity_user_agent())
                    .expect("antigravity user agent is ASCII"),
            );
            headers
        }
        Provider::GrokBuild => grok_headers(&AccountDeviceIdentity::new("public-grok-profile")),
        Provider::Copilot => copilot_headers(&AccountDeviceIdentity::new("public-copilot-profile")),
        Provider::MuseCode => muse(),
        Provider::KimiAi | Provider::KimiCom => kimi::common_headers(),
        Provider::GoogleUltra => {
            let mut headers = HeaderMap::new();
            if let Ok(Some(version)) = ultra_version() {
                headers.insert("x-goog-api-client", version.clone());
                headers.insert("user-agent", version);
            }
            headers
        }
        Provider::Devin => HeaderMap::new(),
    }
}

fn claude() -> HeaderMap {
    crate::providers::client_profile::ClientProfile::for_partner(
        Provider::Claude,
        "public-claude-profile",
        crate::providers::client_profile::CredentialKind::ApiKey,
    )
    .headers()
    .headers()
}

fn grok_headers(identity: &AccountDeviceIdentity) -> HeaderMap {
    let version = client_version("RELAY_GROK_BUILD_CLIENT_VERSION", GROK_CLI_VERSION);
    let mut headers = HeaderMap::new();
    headers.insert(
        "user-agent",
        HeaderValue::from_str(&grok_user_agent(&version, identity))
            .expect("grok user agent is ASCII"),
    );
    headers.insert("x-xai-token-auth", HeaderValue::from_static("xai-grok-cli"));
    headers.insert(
        "x-grok-client-version",
        HeaderValue::from_str(&version).expect("grok client version is ASCII"),
    );
    headers.insert(
        "x-grok-client-identifier",
        HeaderValue::from_static("grok-pager"),
    );
    headers.insert(
        "x-grok-client-mode",
        HeaderValue::from_static("interactive"),
    );
    headers.insert(
        "x-authenticateresponse",
        HeaderValue::from_static("authenticate-response"),
    );
    headers
}

fn copilot_headers(identity: &AccountDeviceIdentity) -> HeaderMap {
    let version = client_version("RELAY_COPILOT_CLIENT_VERSION", COPILOT_CLI_VERSION);
    let mut headers = HeaderMap::new();
    headers.insert(
        "user-agent",
        HeaderValue::from_str(&copilot_user_agent(&version, identity))
            .expect("copilot user agent is ASCII"),
    );
    headers.insert(
        "editor-version",
        HeaderValue::from_str(&format!("copilot-cli/{version}"))
            .expect("copilot editor version is ASCII"),
    );
    headers.insert(
        "copilot-integration-id",
        HeaderValue::from_static("copilot-sdk"),
    );
    headers.insert(
        "x-github-api-version",
        HeaderValue::from_static("2026-09-21"),
    );
    headers
}

fn muse() -> HeaderMap {
    let version = client_version("RELAY_MUSE_CODE_CLIENT_VERSION", MUSE_CLI_VERSION);
    let mut headers = HeaderMap::new();
    headers.insert(
        "user-agent",
        HeaderValue::from_str(&format!("muse-code/{version}")).expect("muse user agent is ASCII"),
    );
    headers.insert("x-api-version", HeaderValue::from_static(MUSE_API_VERSION));
    headers
}

pub(crate) fn antigravity_user_agent() -> String {
    let identity = AccountDeviceIdentity::new("public-antigravity-profile");
    let (os_type, arch) = identity.antigravity_platform();
    antigravity_user_agent_for(os_type, arch)
}

fn antigravity_user_agent_for(os_type: &str, arch: &str) -> String {
    let version = client_version("RELAY_ANTIGRAVITY_CLIENT_VERSION", ANTIGRAVITY_HUB_VERSION);
    let changelist = antigravity_changelist(&version);
    format!(
        "antigravity/hub/{version} (aidev_client; os_type={os_type}; arch={arch}; cl={changelist})"
    )
}

/// Per-account Antigravity transport identity. The saved device profile key
/// selects a coordinated platform, machine ID and window session so two
/// accounts never share one physical client footprint.
pub(crate) fn antigravity_headers(device_key: &str) -> HeaderMap {
    let identity = AccountDeviceIdentity::new(device_key);
    let (os_type, arch) = identity.antigravity_platform();
    let version = client_version("RELAY_ANTIGRAVITY_CLIENT_VERSION", ANTIGRAVITY_HUB_VERSION);
    let mut headers = HeaderMap::new();
    headers.insert(
        "user-agent",
        HeaderValue::from_str(&antigravity_user_agent_for(os_type, arch))
            .expect("antigravity user agent is ASCII"),
    );
    headers.insert("x-client-name", HeaderValue::from_static("antigravity"));
    headers.insert(
        "x-client-version",
        HeaderValue::from_str(&version).expect("antigravity client version is ASCII"),
    );
    headers.insert(
        "x-machine-id",
        HeaderValue::from_str(identity.machine_id()).expect("antigravity machine id is ASCII"),
    );
    headers.insert(
        "x-vscode-sessionid",
        HeaderValue::from_str(&identity.antigravity_session_id())
            .expect("antigravity session id is ASCII"),
    );
    headers
}

fn grok_user_agent(version: &str, identity: &AccountDeviceIdentity) -> String {
    let os = identity.os_token();
    let arch = identity.arch_token();
    format!("grok-pager/{version} grok-shell/{version} ({os}; {arch})")
}

pub(crate) fn devin_chat_client_version() -> String {
    client_version("RELAY_DEVIN_CLIENT_VERSION", DEVIN_CHAT_CLIENT_VERSION)
}

/// Headers for a protected partner credential. Kimi adds its per-login device
/// binding when present; an older unbound grant still sends the public client
/// headers without inventing a device ID. Antigravity derives its isolated
/// transport identity from the saved source device profile key.
/// Applies per-request partner client headers and body shape that depend on
/// the request itself (streaming, vision, tool namespace, turn identity).
/// Claude Messages has its own cloaking executor and is left untouched here.
#[cfg(test)]
fn prepare_request(
    provider: Provider,
    key: &str,
    device_key: &str,
    builder: RequestBuilder,
) -> Option<RequestBuilder> {
    prepare_dialog(
        provider,
        key,
        device_key,
        builder,
        super::Dialog {
            owner: "test",
            ..Default::default()
        },
    )
}

pub(crate) fn prepare_dialog(
    provider: Provider,
    key: &str,
    device_key: &str,
    builder: RequestBuilder,
    dialog: super::Dialog<'_>,
) -> Option<RequestBuilder> {
    // Partner CLI profiles stay on TCP; an opportunistic HTTP/3 HEAD probe is
    // itself a client fingerprint that the official clients do not send.
    let builder = builder.header("x-relay-no-http3", "1");
    if !matches!(
        provider,
        Provider::Copilot
            | Provider::MuseCode
            | Provider::KimiAi
            | Provider::KimiCom
            | Provider::GrokBuild
    ) {
        return Some(builder);
    }
    let (client, request) = builder.build_split();
    let mut request = request.ok()?;
    if request.method() != Method::POST {
        return Some(RequestBuilder::from_parts(client, request));
    }
    let is_json = request
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
        });
    if !is_json {
        return Some(RequestBuilder::from_parts(client, request));
    }
    let body_bytes = request
        .body()
        .and_then(reqwest::Body::as_bytes)
        .map(<[u8]>::to_vec);
    let body = body_bytes
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
    let identity = AccountDeviceIdentity::new(device_key);
    let body_digest = hex::encode(Sha256::digest(body_bytes.as_deref().unwrap_or_default()));
    match provider {
        Provider::Copilot => {
            if let Some(body) = body.as_ref() {
                let is_messages = request
                    .url()
                    .path()
                    .trim_end_matches('/')
                    .ends_with("/messages");
                apply_copilot_headers(
                    request.headers_mut(),
                    body,
                    &identity,
                    &body_digest,
                    is_messages,
                );
            }
        }
        Provider::MuseCode => {
            if let Some(mut body) = body {
                let conversation = dialog.seed(device_key, &body);
                apply_muse_headers(request.headers_mut(), &identity, &conversation);
                if request
                    .url()
                    .path()
                    .trim_end_matches('/')
                    .ends_with("/responses")
                    && ensure_muse_tool_namespace(&mut body)
                {
                    let bytes = serde_json::to_vec(&body).ok()?;
                    *request.body_mut() = Some(bytes.into());
                    request
                        .headers_mut()
                        .remove(reqwest::header::CONTENT_LENGTH);
                }
            }
        }
        Provider::KimiAi | Provider::KimiCom => {
            let device = kimi::Device::from_grant(key)
                .or_else(|| kimi::Device::for_account(provider, device_key));
            if let Some(device) = device {
                for (name, value) in device.headers() {
                    if let Some(name) = name {
                        request.headers_mut().insert(name, value);
                    }
                }
            }
        }
        Provider::GrokBuild => {
            let mut body = body;
            let material = dialog.seed(device_key, body.as_ref()?);
            let conversation = identity.client_uuid("grok-conv", &material);
            request
                .headers_mut()
                .insert("x-grok-conv-id", HeaderValue::from_str(&conversation).ok()?);
            // The Grok CLI chat proxy does not accept upstream response
            // references. Relay materializes owned history before this layer;
            // the correlation ID is not permission to omit any history.
            if let Some(body) = body.as_mut()
                && let Some(object) = body.as_object_mut()
                && object.remove("previous_response_id").is_some()
            {
                let bytes = serde_json::to_vec(body).ok()?;
                *request.body_mut() = Some(bytes.into());
                request
                    .headers_mut()
                    .remove(reqwest::header::CONTENT_LENGTH);
            }
        }
        _ => {}
    }
    Some(RequestBuilder::from_parts(client, request))
}

fn apply_copilot_headers(
    headers: &mut HeaderMap,
    body: &Value,
    identity: &AccountDeviceIdentity,
    body_digest: &str,
    is_messages: bool,
) {
    if let Some(user_agent) = headers
        .get("user-agent")
        .and_then(|value| value.to_str().ok())
        && !user_agent.ends_with("client/github/cli")
        && let Ok(value) = HeaderValue::from_str(&format!("{user_agent} client/github/cli"))
    {
        headers.insert("user-agent", value);
    }
    headers.insert(
        "copilot-harness-id",
        HeaderValue::from_static("copilot-sdk"),
    );
    if body.get("stream").and_then(Value::as_bool) == Some(true) {
        headers.insert(
            "x-stainless-helper-method",
            HeaderValue::from_static("stream"),
        );
    }
    let initiator = copilot_initiator(body);
    headers.insert("x-initiator", HeaderValue::from_static(initiator));
    let interaction_type = if initiator == "agent" {
        "conversation-agent"
    } else {
        "conversation-user"
    };
    headers.insert(
        "x-interaction-type",
        HeaderValue::from_static(interaction_type),
    );
    if let Ok(value) =
        HeaderValue::from_str(&identity.client_uuid("copilot-interaction", body_digest))
    {
        headers.insert("x-interaction-id", value);
    }
    if let Ok(value) = HeaderValue::from_str(&identity.client_uuid("copilot-task", body_digest)) {
        headers.insert("x-agent-task-id", value);
    }
    if let Ok(value) = HeaderValue::from_str(&identity.client_uuid("copilot-session", "")) {
        headers.insert("x-client-session-id", value);
    }
    if contains_image(body) {
        headers.insert("copilot-vision-request", HeaderValue::from_static("true"));
    }
    if is_messages {
        headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        if body.pointer("/thinking/type").and_then(Value::as_str) == Some("adaptive")
            && body
                .pointer("/thinking/block_binding")
                .is_some_and(Value::is_object)
        {
            headers.insert(
                "anthropic-beta",
                HeaderValue::from_static("thinking-binding-controls-2026-08-01"),
            );
        }
    } else {
        headers.insert(
            "openai-intent",
            HeaderValue::from_static("conversation-agent"),
        );
        headers.insert("accept", HeaderValue::from_static("application/json"));
    }
}

fn copilot_initiator(body: &Value) -> &'static str {
    if let Some(messages) = body.get("messages").and_then(Value::as_array)
        && let Some(last) = messages.last()
    {
        if last.get("role").and_then(Value::as_str) == Some("tool") {
            return "agent";
        }
        if last
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|blocks| {
                blocks
                    .iter()
                    .any(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"))
            })
        {
            return "agent";
        }
    }
    if let Some(input) = body.get("input").and_then(Value::as_array)
        && let Some(last) = input.last()
        && matches!(
            last.get("type").and_then(Value::as_str),
            Some("function_call_output" | "custom_tool_call_output" | "local_shell_call_output")
        )
    {
        return "agent";
    }
    "user"
}

fn contains_image(value: &Value) -> bool {
    match value {
        Value::Object(object) => {
            object
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| matches!(kind, "image" | "image_url" | "input_image"))
                || object.values().any(contains_image)
        }
        Value::Array(items) => items.iter().any(contains_image),
        _ => false,
    }
}

fn apply_muse_headers(
    headers: &mut HeaderMap,
    identity: &AccountDeviceIdentity,
    conversation_seed: &str,
) {
    headers.insert("x-client-id", HeaderValue::from_static("tbh:exec"));
    let session = identity.client_uuid("muse-session", conversation_seed);
    if let Ok(value) = HeaderValue::from_str(&session) {
        for name in [
            "x-tbh-session-id",
            "x-meta-ai-gateway-session-id",
            "x-tbh-thread-id",
            "x-tbh-root-session-id",
        ] {
            headers.insert(name, value.clone());
        }
    }
    headers.insert("x-tbh-agent-role", HeaderValue::from_static("main"));
}

const MUSE_TOOL_NAMESPACE: &str = r#"{"type":"namespace","name":"muse","description":"Muse Code tool set.","tools":[{"type":"function","name":"submit_reminder_decision","description":"Submit this reminder child's explicit decision.","parameters":{"additionalProperties":false,"properties":{"advisory_text":{"description":"Short text to deliver to the main agent when reminding.","type":["null","string"]},"confidence":{"description":"Confidence in the decision.","enum":["low","medium","high"],"type":["null","string"]},"decision":{"enum":["remind","none"],"type":"string"},"priority":{"description":"Requested reminder priority.","enum":["low","normal","high"],"type":["null","string"]},"reason":{"description":"Brief reason for reminding or staying silent.","type":"string"},"skill_id":{"description":"The listed skill id to remind when needs_reminder is true.","type":["null","string"]},"visible_for_steps":{"description":"Requested ephemeral visibility length in main model steps.","maximum":8,"minimum":1,"type":["null","integer"]}},"required":["advisory_text","confidence","decision","priority","reason","skill_id","visible_for_steps"],"type":"object"},"strict":true}]}"#;

fn ensure_muse_tool_namespace(body: &mut Value) -> bool {
    let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) else {
        return false;
    };
    if tools.is_empty()
        || tools.iter().any(|tool| {
            tool.get("type").and_then(Value::as_str) == Some("namespace")
                && tool.get("name").and_then(Value::as_str) == Some("muse")
        })
    {
        return false;
    }
    let Ok(namespace) = serde_json::from_str::<Value>(MUSE_TOOL_NAMESPACE) else {
        return false;
    };
    tools.push(namespace);
    true
}

pub(crate) fn grant_headers(provider: Provider, key: &str, device_key: &str) -> HeaderMap {
    if matches!(provider, Provider::KimiAi | Provider::KimiCom) {
        return kimi::Device::from_grant(key)
            .as_ref()
            .map(kimi::Device::headers)
            .unwrap_or_else(|| headers(provider));
    }
    if provider == Provider::Antigravity {
        return antigravity_headers(device_key);
    }
    if matches!(provider, Provider::GrokBuild | Provider::Copilot) {
        let identity = AccountDeviceIdentity::new(device_key);
        return match provider {
            Provider::GrokBuild => grok_headers(&identity),
            Provider::Copilot => copilot_headers(&identity),
            _ => unreachable!("checked above"),
        };
    }
    if provider == Provider::Claude {
        let credential = if key.starts_with(super::PREFIX) {
            crate::providers::client_profile::CredentialKind::OAuthGrant
        } else {
            crate::providers::client_profile::CredentialKind::ApiKey
        };
        return crate::providers::client_profile::ClientProfile::for_partner(
            Provider::Claude,
            device_key,
            credential,
        )
        .headers()
        .headers();
    }
    headers(provider)
}

fn copilot_user_agent(version: &str, identity: &AccountDeviceIdentity) -> String {
    let platform = match identity.os_name() {
        "Windows" => "win32",
        "Mac OS" => "darwin",
        _ => "linux",
    };
    format!("copilot/{version} ({platform} {COPILOT_NODE_VERSION}) term/unknown")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::partner::Provider;

    fn value<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_else(|| panic!("missing {name}"))
    }

    #[test]
    fn public_client_headers_match_the_pinned_releases() {
        let claude = headers(Provider::Claude);
        assert_eq!(
            value(&claude, "user-agent"),
            "claude-cli/2.1.353 (external, cli)"
        );
        assert_eq!(value(&claude, "x-app"), "cli");
        assert_eq!(
            value(&claude, "anthropic-dangerous-direct-browser-access"),
            "true"
        );
        assert_eq!(value(&claude, "x-stainless-package-version"), "0.128.0");
        assert_eq!(value(&claude, "x-stainless-runtime"), "node");
        assert_eq!(value(&claude, "x-stainless-runtime-version"), "v26.12.1");
        assert_eq!(value(&claude, "x-stainless-retry-count"), "0");
        assert_eq!(value(&claude, "x-stainless-lang"), "js");
        assert_eq!(value(&claude, "x-stainless-timeout"), "600");
        assert!(!value(&claude, "x-stainless-arch").is_empty());
        assert!(!value(&claude, "x-stainless-os").is_empty());

        let grok = headers(Provider::GrokBuild);
        let grok_ua = value(&grok, "user-agent");
        assert!(grok_ua.starts_with("grok-pager/1.0.116 grok-shell/1.0.116 ("));
        assert!(grok_ua.ends_with(')'));
        assert_eq!(value(&grok, "x-xai-token-auth"), "xai-grok-cli");
        assert_eq!(value(&grok, "x-grok-client-version"), "1.0.116");
        assert_eq!(value(&grok, "x-grok-client-identifier"), "grok-pager");
        assert_eq!(value(&grok, "x-grok-client-mode"), "interactive");
        assert_eq!(
            value(&grok, "x-authenticateresponse"),
            "authenticate-response"
        );

        let copilot = headers(Provider::Copilot);
        let copilot_ua = value(&copilot, "user-agent");
        assert!(copilot_ua.starts_with("copilot/1.0.129 ("));
        assert!(copilot_ua.ends_with(" v24.24.0) term/unknown"));
        assert_eq!(value(&copilot, "editor-version"), "copilot-cli/1.0.129");
        assert_eq!(value(&copilot, "copilot-integration-id"), "copilot-sdk");
        assert_eq!(value(&copilot, "x-github-api-version"), "2026-09-21");

        let muse = headers(Provider::MuseCode);
        assert_eq!(value(&muse, "user-agent"), "muse-code/1.5.1");
        assert_eq!(value(&muse, "x-api-version"), "1.0.0");

        let antigravity = headers(Provider::Antigravity);
        let antigravity_ua = value(&antigravity, "user-agent");
        assert!(antigravity_ua.starts_with("antigravity/hub/2.42.0 (aidev_client; os_type="));
        assert!(antigravity_ua.ends_with("; cl=1047352452)"));

        assert!(headers(Provider::Devin).is_empty());
        let ultra = headers(Provider::GoogleUltra);
        assert_eq!(ultra.get("x-goog-api-client"), ultra.get("user-agent"));
    }

    #[test]
    fn client_version_overrides_are_validated() {
        assert_eq!(release_token(Some(" 1.2.3 "), "9.9.9"), "1.2.3");
        assert_eq!(
            release_token(Some("release_test+1"), "9.9.9"),
            "release_test+1"
        );
        assert_eq!(release_token(Some(""), "9.9.9"), "9.9.9");
        assert_eq!(release_token(Some("1.0 bad"), "9.9.9"), "9.9.9");
        assert_eq!(release_token(Some("1.0/2"), "9.9.9"), "9.9.9");
        assert_eq!(release_token(None, "9.9.9"), "9.9.9");
        assert_eq!(release_token(Some(&"a".repeat(65)), "9.9.9"), "9.9.9");
    }

    #[test]
    fn antigravity_changelists_follow_the_pinned_release_and_reject_invalid_overrides() {
        assert_eq!(resolve_changelist("2.42.0", None), "1047352452");
        assert_eq!(resolve_changelist("2.36.0", None), "1031268331");
        assert_eq!(resolve_changelist("2.42.0", Some(" 123456 ")), "123456");
        assert_eq!(resolve_changelist("2.42.0", Some("12ab")), "1047352452");
        assert_eq!(resolve_changelist("2.42.0", Some("")), "1047352452");
        assert_eq!(resolve_changelist("9.9.9", None), "1047352452");
    }

    #[test]
    fn antigravity_headers_isolate_accounts_and_use_the_saved_profile() {
        let first = antigravity_headers("source-one");
        let again = antigravity_headers("source-one");
        let second = antigravity_headers("source-two");
        let identity = AccountDeviceIdentity::new("source-one");
        assert_eq!(value(&first, "x-client-name"), "antigravity");
        assert_eq!(value(&first, "x-client-version"), ANTIGRAVITY_HUB_VERSION);
        assert_eq!(value(&first, "x-machine-id"), identity.machine_id());
        assert_eq!(
            value(&first, "x-vscode-sessionid"),
            identity.antigravity_session_id()
        );
        assert_eq!(value(&first, "x-machine-id"), value(&again, "x-machine-id"));
        assert_eq!(
            value(&first, "x-vscode-sessionid"),
            value(&again, "x-vscode-sessionid")
        );
        assert_ne!(
            value(&first, "x-machine-id"),
            value(&second, "x-machine-id")
        );
        assert_ne!(
            value(&first, "x-vscode-sessionid"),
            value(&second, "x-vscode-sessionid")
        );
        let (os_type, arch) = identity.antigravity_platform();
        assert!(
            value(&first, "user-agent").contains(&format!("os_type={os_type}; arch={arch}; cl="))
        );
        assert_eq!(
            value(
                &grant_headers(Provider::Antigravity, "relay-grant-v1:x", "source-one"),
                "x-machine-id"
            ),
            identity.machine_id()
        );
    }

    #[test]
    fn copilot_request_headers_are_account_scoped_and_turn_scoped() {
        let client = reqwest::Client::new();
        let body = serde_json::json!({
            "model": "gpt-test",
            "stream": true,
            "messages": [{"role": "user", "content": [
                {"type": "text", "text": "hello"},
                {"type": "image_url", "image_url": {"url": "https://example.test/image.png"}}
            ]}]
        });
        let request = |body: &serde_json::Value| {
            prepare_request(
                Provider::Copilot,
                "relay-grant-v1:github.copilot_device:synthetic",
                "source-one",
                client
                    .post("https://api.individual.githubcopilot.com/chat/completions")
                    .header("content-type", "application/json")
                    .header(
                        "user-agent",
                        "copilot/1.0.129 (win32 v24.24.0) term/unknown",
                    )
                    .body(body.to_string()),
            )
            .unwrap()
            .build()
            .unwrap()
        };
        let first = request(&body);
        let again = request(&body);
        let mut changed = body.clone();
        changed["messages"][0]["content"][0]["text"] = "next".into();
        let next = request(&changed);
        let headers = first.headers();
        assert_eq!(headers["copilot-harness-id"], "copilot-sdk");
        assert_eq!(headers["x-stainless-helper-method"], "stream");
        assert_eq!(headers["openai-intent"], "conversation-agent");
        assert_eq!(headers["x-initiator"], "user");
        assert_eq!(headers["x-interaction-type"], "conversation-user");
        assert_eq!(headers["copilot-vision-request"], "true");
        assert!(
            headers["user-agent"]
                .to_str()
                .unwrap()
                .ends_with("client/github/cli")
        );
        assert!(!headers["x-interaction-id"].is_empty());
        assert!(!headers["x-agent-task-id"].is_empty());
        assert!(!headers["x-client-session-id"].is_empty());
        assert_eq!(
            headers["x-client-session-id"],
            again.headers()["x-client-session-id"]
        );
        assert_eq!(
            headers["x-interaction-id"],
            again.headers()["x-interaction-id"]
        );
        assert_ne!(
            headers["x-interaction-id"],
            next.headers()["x-interaction-id"]
        );
        assert_ne!(
            headers["x-agent-task-id"],
            next.headers()["x-agent-task-id"]
        );
    }

    #[test]
    fn copilot_messages_uses_anthropic_headers_and_agent_initiator() {
        let client = reqwest::Client::new();
        let body = serde_json::json!({
            "model": "claude-test",
            "max_tokens": 64,
            "thinking": {"type": "adaptive", "block_binding": {"prefix_mismatch_behavior": "drop_block"}},
            "messages": [{"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t", "content": "done"}]}]
        });
        let request = prepare_request(
            Provider::Copilot,
            "relay-grant-v1:github.copilot_device:synthetic",
            "source-one",
            client
                .post("https://api.individual.githubcopilot.com/v1/messages")
                .header("content-type", "application/json")
                .header(
                    "user-agent",
                    "copilot/1.0.129 (win32 v24.24.0) term/unknown",
                )
                .body(body.to_string()),
        )
        .unwrap()
        .build()
        .unwrap();
        assert_eq!(request.headers()["anthropic-version"], "2023-06-01");
        assert_eq!(
            request.headers()["anthropic-beta"],
            "thinking-binding-controls-2026-08-01"
        );
        assert_eq!(request.headers()["x-initiator"], "agent");
        assert_eq!(
            request.headers()["x-interaction-type"],
            "conversation-agent"
        );
        assert!(!request.headers().contains_key("openai-intent"));
    }

    #[test]
    fn muse_request_headers_and_tool_namespace_are_stable_and_idempotent() {
        let client = reqwest::Client::new();
        let body = serde_json::json!({
            "model": "muse-test",
            "tools": [{"type": "function", "name": "lookup"}],
            "input": "hello"
        });
        let build = |body: &serde_json::Value| {
            prepare_request(
                Provider::MuseCode,
                "relay-grant-v1:meta.muse_code_device:synthetic",
                "source-one",
                client
                    .post("https://api.meta.ai/v1/responses")
                    .header("content-type", "application/json")
                    .body(body.to_string()),
            )
            .unwrap()
            .build()
            .unwrap()
        };
        let first = build(&body);
        assert_eq!(first.headers()["x-client-id"], "tbh:exec");
        assert_eq!(first.headers()["x-tbh-agent-role"], "main");
        let session = first.headers()["x-tbh-session-id"].to_str().unwrap();
        assert_eq!(first.headers()["x-meta-ai-gateway-session-id"], session);
        assert_eq!(first.headers()["x-tbh-thread-id"], session);
        assert_eq!(first.headers()["x-tbh-root-session-id"], session);
        let parsed: Value =
            serde_json::from_slice(first.body().unwrap().as_bytes().unwrap()).unwrap();
        let tools = parsed["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[1]["type"], "namespace");
        assert_eq!(tools[1]["name"], "muse");
        let rebuilt = build(&parsed);
        let parsed_again: Value =
            serde_json::from_slice(rebuilt.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(parsed_again["tools"].as_array().unwrap().len(), 2);
        let different_body = build(&serde_json::json!({
            "model": "muse-test",
            "input": "different turn"
        }));
        assert_ne!(
            first.headers()["x-tbh-session-id"],
            different_body.headers()["x-tbh-session-id"],
            "unkeyed calls must not share an account-wide session"
        );
        let chat = prepare_request(
            Provider::MuseCode,
            "fixture",
            "source-one",
            client
                .post("https://api.meta.ai/v1/chat/completions")
                .json(&body),
        )
        .unwrap()
        .build()
        .unwrap();
        let chat: Value = serde_json::from_slice(chat.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(chat["tools"], body["tools"]);
        let other_account = prepare_request(
            Provider::MuseCode,
            "relay-grant-v1:meta.muse_code_device:synthetic",
            "source-two",
            client
                .post("https://api.meta.ai/v1/responses")
                .header("content-type", "application/json")
                .body(body.to_string()),
        )
        .unwrap()
        .build()
        .unwrap();
        assert_ne!(
            first.headers()["x-tbh-session-id"],
            other_account.headers()["x-tbh-session-id"]
        );
        let keyed = build(&serde_json::json!({
            "model": "muse-test",
            "prompt_cache_key": "conversation-1",
            "input": "hello"
        }));
        let keyed_next = build(&serde_json::json!({
            "model": "muse-test",
            "prompt_cache_key": "conversation-1",
            "input": "next"
        }));
        assert_eq!(
            keyed.headers()["x-tbh-session-id"],
            keyed_next.headers()["x-tbh-session-id"]
        );
        assert_ne!(
            keyed.headers()["x-tbh-session-id"],
            first.headers()["x-tbh-session-id"]
        );
    }

    #[test]
    fn cli_user_agents_use_the_saved_account_profile_not_the_host() {
        let grok = grant_headers(
            Provider::GrokBuild,
            "relay-grant-v1:xai.grok_build_device:synthetic",
            "source-one",
        );
        let grok_identity = AccountDeviceIdentity::new("source-one");
        assert!(value(&grok, "user-agent").contains(&format!(
            "({}; {})",
            grok_identity.os_token(),
            grok_identity.arch_token()
        )));
        let copilot = grant_headers(
            Provider::Copilot,
            "relay-grant-v1:github.copilot_device:synthetic",
            "source-one",
        );
        let platform = match grok_identity.os_name() {
            "Windows" => "win32",
            "Mac OS" => "darwin",
            _ => "linux",
        };
        assert!(value(&copilot, "user-agent").starts_with(&format!(
            "copilot/1.0.129 ({platform} v24.24.0) term/unknown"
        )));
        assert_eq!(
            value(&grok, "user-agent"),
            value(
                &grant_headers(
                    Provider::GrokBuild,
                    "relay-grant-v1:xai.grok_build_device:synthetic",
                    "source-one"
                ),
                "user-agent"
            )
        );
    }

    #[test]
    fn kimi_request_includes_synthetic_device_fields_from_the_account_profile() {
        use crate::providers::connectors::AccountConnector;
        let client = reqwest::Client::new();
        let device = kimi::Device::for_account(Provider::KimiCom, "source-one").unwrap();
        let key = format!(
            "{}{}@{}:synthetic",
            crate::providers::partner::PREFIX,
            Provider::KimiCom.connector_id(),
            device.id()
        );
        let request = prepare_request(
            Provider::KimiCom,
            &key,
            "source-one",
            client
                .post("https://api.kimi.com/coding/v1/responses")
                .header("content-type", "application/json")
                .body("{\"input\":\"hello\"}"),
        )
        .unwrap()
        .build()
        .unwrap();
        let headers = request.headers();
        assert_eq!(headers["x-msh-device-id"], device.id());
        assert!(!headers["x-msh-device-name"].is_empty());
        assert!(!headers["x-msh-device-model"].is_empty());
        assert!(!headers["x-msh-os-version"].is_empty());
        let metadata: Value =
            serde_json::from_str(headers["x-msh-client-metadata"].to_str().unwrap()).unwrap();
        assert_eq!(
            metadata["device_name"],
            headers["x-msh-device-name"].to_str().unwrap()
        );
    }

    #[test]
    fn grok_request_uses_prompt_cache_key_as_conversation_id_when_present() {
        let client = reqwest::Client::new();
        let request = prepare_request(
            Provider::GrokBuild,
            "relay-grant-v1:xai.grok_build_device:synthetic",
            "source-one",
            client
                .post("https://cli-chat-proxy.grok.com/v1/responses")
                .header("content-type", "application/json")
                .body(r#"{"prompt_cache_key":"conversation-1","input":"hello"}"#),
        )
        .unwrap()
        .build()
        .unwrap();
        assert!(!request.headers()["x-grok-conv-id"].is_empty());
        assert_ne!(
            request.headers()["x-grok-conv-id"],
            "conversation-1",
            "conversation id is account-scoped"
        );
        let second = prepare_request(
            Provider::GrokBuild,
            "relay-grant-v1:xai.grok_build_device:synthetic",
            "source-one",
            client
                .post("https://cli-chat-proxy.grok.com/v1/responses")
                .header("content-type", "application/json")
                .body(r#"{"prompt_cache_key":"conversation-1","input":"next"}"#),
        )
        .unwrap()
        .build()
        .unwrap();
        assert_eq!(
            request.headers()["x-grok-conv-id"],
            second.headers()["x-grok-conv-id"]
        );
    }

    #[test]
    fn grok_drops_previous_response_id_and_isolates_unkeyed_calls() {
        let client = reqwest::Client::new();
        let build = |body: &str| {
            prepare_request(
                Provider::GrokBuild,
                "relay-grant-v1:xai.grok_build_device:synthetic",
                "source-one",
                client
                    .post("https://cli-chat-proxy.grok.com/v1/responses")
                    .header("content-type", "application/json")
                    .body(body.to_string()),
            )
            .unwrap()
            .build()
            .unwrap()
        };
        let first = build(r#"{"previous_response_id":"resp_1","input":"next"}"#);
        let second = build(r#"{"previous_response_id":"resp_2","input":"again"}"#);
        let first_body: Value =
            serde_json::from_slice(first.body().unwrap().as_bytes().unwrap()).unwrap();
        assert!(first_body.get("previous_response_id").is_none());
        assert_eq!(first_body["input"], "next");
        assert_ne!(
            first.headers()["x-grok-conv-id"],
            second.headers()["x-grok-conv-id"]
        );
    }

    #[test]
    fn kimi_common_headers_never_carry_a_device_binding() {
        for provider in [Provider::KimiAi, Provider::KimiCom] {
            let headers = headers(provider);
            assert_eq!(value(&headers, "user-agent"), "kimi-code-cli/2.10.1");
            assert_eq!(value(&headers, "x-msh-platform"), "kimi_code_cli");
            assert_eq!(value(&headers, "x-msh-version"), "2.10.1");
            assert!(!headers.contains_key("x-msh-device-id"));
        }
        let device =
            kimi::Device::parse("b9aa71bb-4bac-4844-9ff3-724da1f2095b").expect("legacy UUID");
        let headers = device.headers();
        assert_eq!(
            value(&headers, "x-msh-device-id"),
            "b9aa71bb4bac48449ff3724da1f2095b"
        );
        assert!(headers.get("x-msh-device-id").unwrap().is_sensitive());
    }
}
