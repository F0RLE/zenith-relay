//! Client classification for passthrough vs. official-client cloaking.

use super::{ClientProvider, CloakPolicy};
use reqwest::header::HeaderMap;
use serde_json::Value;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClientDetection {
    Native,
    ThirdParty,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ClaudeCodeDetection {
    pub confirmed: bool,
    pub confirmed_shape: bool,
    pub strong_signals: bool,
    pub native_client: bool,
    pub x_app_cli: bool,
    pub user_agent: bool,
    pub betas_present: bool,
    pub metadata_user_id: bool,
    pub helper_profile: bool,
    pub entrypoint: String,
    pub subclient: String,
    pub agent_sdk_version: String,
}

pub struct ClientClassifier;

impl ClientClassifier {
    pub fn detect(provider: ClientProvider, headers: &HeaderMap, body: &Value) -> ClientDetection {
        let native = match provider {
            ClientProvider::ClaudeCode => detect_claude_code(headers, body, false).confirmed,
            ClientProvider::Codex => detect_codex(headers),
            ClientProvider::GrokCli => detect_grok(headers),
            ClientProvider::CopilotCli => detect_copilot(headers),
            ClientProvider::MuseCode => detect_muse(headers),
            ClientProvider::KimiCode => detect_kimi(headers),
            ClientProvider::Antigravity => detect_antigravity(headers),
            ClientProvider::GoogleUltra => detect_google_ultra(headers),
            ClientProvider::Devin => detect_devin(headers),
            ClientProvider::Generic => header_text(headers, "user-agent").is_some(),
        };
        if native {
            ClientDetection::Native
        } else {
            ClientDetection::ThirdParty
        }
    }

    pub fn should_cloak(policy: CloakPolicy, detection: ClientDetection) -> bool {
        policy.should_cloak(detection)
    }
}

pub fn detect_claude_code(
    headers: &HeaderMap,
    body: &Value,
    count_tokens: bool,
) -> ClaudeCodeDetection {
    let user_agent = header_text(headers, "user-agent").unwrap_or_default();
    let parsed = parse_claude_code_user_agent(&user_agent);
    let entrypoint = parsed
        .as_ref()
        .map(|value| value.entrypoint.clone())
        .unwrap_or_default();
    let subclient = claude_subclient_for_entrypoint(&entrypoint).to_string();
    let mut detection = ClaudeCodeDetection {
        x_app_cli: is_native_claude_x_app(header_text(headers, "x-app").as_deref()),
        user_agent: parsed
            .as_ref()
            .is_some_and(|value| plausible_claude_version(&value.version)),
        betas_present: header_contains_claude_code_beta(headers),
        entrypoint,
        subclient,
        agent_sdk_version: parsed
            .as_ref()
            .map(|value| value.agent_sdk_version.clone())
            .unwrap_or_default(),
        ..ClaudeCodeDetection::default()
    };
    detection.metadata_user_id = body
        .pointer("/metadata/user_id")
        .and_then(Value::as_str)
        .is_some_and(is_valid_user_id);
    detection.native_client = is_native_claude_entrypoint(&detection.entrypoint);
    let standard_signals = detection.x_app_cli
        && detection.user_agent
        && detection.betas_present
        && (count_tokens || detection.metadata_user_id);
    detection.helper_profile = detection.native_client
        && matches_measured_claude_code_helper_profile(headers, body, count_tokens, &detection);
    detection.strong_signals = standard_signals || detection.helper_profile;
    detection.confirmed = detection.strong_signals && detection.native_client;
    detection.confirmed_shape = detection.strong_signals
        || (!count_tokens
            && detection.x_app_cli
            && detection.user_agent
            && detection.metadata_user_id
            && !detection.subclient.is_empty()
            && measured_claude_code_haiku55_helper_session_matches(headers, body)
            && measured_claude_code_billing_and_identity_match(body, &detection.entrypoint));
    detection
}

#[derive(Clone, Debug)]
struct ClaudeUserAgent {
    version: String,
    entrypoint: String,
    agent_sdk_version: String,
}

fn parse_claude_code_user_agent(value: &str) -> Option<ClaudeUserAgent> {
    let value = value.trim();
    let rest = value.strip_prefix("claude-cli/")?;
    let (version, tail) = rest.split_once(char::is_whitespace)?;
    if !valid_semver(version) {
        return None;
    }
    let tail = tail.trim();
    let inner = tail.strip_prefix('(')?.strip_suffix(')')?;
    let mut fields = inner.split(',').map(str::trim);
    let first = fields.next()?;
    let entrypoint = fields.next().unwrap_or_default().to_string();
    if !first.eq_ignore_ascii_case("external") || entrypoint.is_empty() {
        return None;
    }
    let agent_sdk_version = fields
        .find_map(|field| field.strip_prefix("agent-sdk/"))
        .unwrap_or_default()
        .to_string();
    Some(ClaudeUserAgent {
        version: version.to_string(),
        entrypoint,
        agent_sdk_version,
    })
}

fn valid_semver(value: &str) -> bool {
    let mut parts = value.split('.');
    let (Some(major), Some(minor), Some(patch), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    [major, minor, patch]
        .iter()
        .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn plausible_claude_version(version: &str) -> bool {
    let mut parts = version.split('.');
    let major = parts.next().and_then(|value| value.parse::<u32>().ok());
    let minor = parts.next().and_then(|value| value.parse::<u32>().ok());
    let patch = parts.next().and_then(|value| value.parse::<u32>().ok());
    matches!((major, minor, patch), (Some(2), Some(minor), Some(_)) if minor >= 1)
}

fn is_native_claude_x_app(value: Option<&str>) -> bool {
    matches!(value, Some("cli" | "cli-bg"))
}

fn is_native_claude_entrypoint(entrypoint: &str) -> bool {
    matches!(
        entrypoint.to_ascii_lowercase().as_str(),
        "cli" | "sdk-cli" | "sdk-ts" | "claude-vscode"
    )
}

fn claude_subclient_for_entrypoint(entrypoint: &str) -> &'static str {
    match entrypoint.to_ascii_lowercase().as_str() {
        "cli" => "claude-code-cli",
        "mcp" => "claude-code-mcp",
        "bench" => "claude-code-bench",
        "sdk-cli" => "claude-code-cli-sdk",
        "sdk-ts" => "claude-code-sdk-ts",
        "sdk-py" => "claude-code-sdk-py",
        "claude-vscode" => "claude-code-vscode",
        "claude-code-github-action" => "claude-code-gh-action",
        "local-agent" | "local_agent" => "claude-local-agent",
        "claude-desktop" => "claude-desktop",
        "claude-desktop-3p" => "claude-desktop-3p",
        "remote" => "claude-remote",
        "remote_baku" => "claude-remote-baku",
        "remote_cowork" => "claude-remote-cowork",
        "remote_trigger" => "claude-remote-trigger",
        "remote_desktop" => "claude-remote-desktop",
        "remote_mobile" => "claude-remote-mobile",
        "claude_in_slack" | "claude-in-slack" => "claude-in-slack",
        "claude-in-teams" => "claude-in-teams",
        "claude-security" => "claude-security",
        "ssh-remote" => "claude-ssh-remote",
        "claude-coworker" => "claude-coworker",
        "claude-coworker-terminal" => "claude-coworker-terminal",
        _ => "",
    }
}

fn header_contains_claude_code_beta(headers: &HeaderMap) -> bool {
    headers
        .get_all("anthropic-beta")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|flag| flag.trim() == "claude-code-20250219")
}

fn normalized_claude_beta_header(headers: &HeaderMap) -> String {
    headers
        .get_all("anthropic-beta")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .filter(|flag| !flag.is_empty())
        .collect::<Vec<_>>()
        .join(",")
}

fn is_valid_user_id(user_id: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(user_id) else {
        return false;
    };
    let Some(object) = value.as_object() else {
        return false;
    };
    let Some(device_id) = object.get("device_id").and_then(Value::as_str) else {
        return false;
    };
    if device_id.len() != 64
        || !device_id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return false;
    }
    let Some(session_id) = object.get("session_id").and_then(Value::as_str) else {
        return false;
    };
    if uuid::Uuid::parse_str(session_id).is_err() {
        return false;
    }
    match object.get("account_uuid").and_then(Value::as_str) {
        Some(account_uuid) if !account_uuid.is_empty() => {
            uuid::Uuid::parse_str(account_uuid).is_ok()
        }
        _ => true,
    }
}

fn helper_beta_profile(redact_thinking: bool, trailing: &[&str]) -> String {
    let mut betas = vec!["oauth-2025-04-20", "interleaved-thinking-2025-05-14"];
    if redact_thinking {
        betas.push("redact-thinking-2026-02-12");
    }
    betas.extend([
        "thinking-token-count-2026-05-13",
        "context-management-2025-06-27",
        "prompt-caching-scope-2026-01-05",
    ]);
    betas.extend_from_slice(trailing);
    betas.join(",")
}

fn measured_helper_beta_profiles() -> Vec<String> {
    vec![
        helper_beta_profile(true, &[]),
        helper_beta_profile(false, &[]),
        helper_beta_profile(
            true,
            &[
                "advisor-tool-2026-03-01",
                "structured-outputs-2025-12-15",
                "cache-diagnosis-2026-04-07",
            ],
        ),
        helper_beta_profile(
            true,
            &[
                "structured-outputs-2025-12-15",
                "fallback-credit-2026-06-01",
            ],
        ),
        helper_beta_profile(true, &["structured-outputs-2025-12-15"]),
        helper_beta_profile(false, &["structured-outputs-2025-12-15"]),
        helper_beta_profile(
            true,
            &[
                "structured-outputs-2025-12-15",
                "server-side-fallback-2026-06-01",
                "fallback-credit-2026-06-01",
                "cache-diagnosis-2026-04-07",
            ],
        ),
    ]
}

fn matches_measured_claude_code_helper_profile(
    headers: &HeaderMap,
    body: &Value,
    count_tokens: bool,
    detection: &ClaudeCodeDetection,
) -> bool {
    if count_tokens
        || detection.betas_present
        || !detection.x_app_cli
        || !detection.user_agent
        || !detection.metadata_user_id
    {
        return false;
    }
    if detection.entrypoint.eq_ignore_ascii_case("cli")
        && measured_helper_beta_profiles().contains(&normalized_claude_beta_header(headers))
        && measured_claude_code_helper_body_shape(body)
        && measured_claude_code_billing_and_identity_match(body, &detection.entrypoint)
        && measured_claude_code_haiku55_helper_session_matches(headers, body)
    {
        return true;
    }
    matches_measured_claude_code_haiku55_helper_profile(headers, body, detection)
}

fn matches_measured_claude_code_haiku55_helper_profile(
    headers: &HeaderMap,
    body: &Value,
    detection: &ClaudeCodeDetection,
) -> bool {
    if !detection.native_client
        || body.get("model").and_then(Value::as_str) != Some("claude-haiku-5-5")
    {
        return false;
    }
    let header_value = |name: &str| header_text(headers, name).unwrap_or_default();
    let expected = [
        ("accept", "application/json"),
        ("content-type", "application/json"),
        ("x-stainless-lang", "js"),
        ("x-stainless-runtime", "node"),
        ("x-stainless-retry-count", "0"),
        ("x-stainless-timeout", "600"),
        ("anthropic-version", "2023-06-01"),
        ("anthropic-dangerous-direct-browser-access", "true"),
        ("accept-encoding", "gzip, deflate, br, zstd"),
    ];
    if expected
        .iter()
        .any(|(name, value)| header_value(name) != *value)
    {
        return false;
    }
    if [
        "x-stainless-package-version",
        "x-stainless-runtime-version",
        "x-stainless-os",
        "x-stainless-arch",
    ]
    .iter()
    .any(|name| header_value(name).is_empty())
    {
        return false;
    }
    if !header_value("x-stainless-async").is_empty() {
        return false;
    }
    let beta = normalized_claude_beta_header(headers);
    beta.contains("interleaved-thinking-2025-05-14")
        && beta.contains("thinking-token-count-2026-05-13")
        && beta.contains("context-management-2025-06-27")
        && measured_claude_code_haiku55_helper_session_matches(headers, body)
        && measured_claude_code_billing_and_identity_match(body, &detection.entrypoint)
}

fn measured_claude_code_haiku55_helper_session_matches(headers: &HeaderMap, body: &Value) -> bool {
    let Some(user_id) = body.pointer("/metadata/user_id").and_then(Value::as_str) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<Value>(user_id) else {
        return false;
    };
    let Some(object) = value.as_object() else {
        return false;
    };
    if !object.contains_key("session_id") || object.len() < 3 {
        return false;
    }
    if object.keys().any(|key| {
        !matches!(
            key.as_str(),
            "device_id" | "account_uuid" | "session_id" | "parent_session_id" | "cc_entrypoint"
        )
    }) {
        return false;
    }
    let Some(session_id) = object.get("session_id").and_then(Value::as_str) else {
        return false;
    };
    header_text(headers, "x-claude-code-session-id").as_deref() == Some(session_id)
}

fn measured_claude_code_helper_body_shape(body: &Value) -> bool {
    if !body.get("max_tokens").is_some_and(Value::is_number) {
        return false;
    }
    let Some(messages) = body.get("messages").and_then(Value::as_array) else {
        return false;
    };
    if messages.len() != 1 || messages[0].get("role").and_then(Value::as_str) != Some("user") {
        return false;
    }
    let Some(tools) = body.get("tools").and_then(Value::as_array) else {
        return false;
    };
    if tools.is_empty() {
        return body
            .pointer("/output_config/format/type")
            .and_then(Value::as_str)
            == Some("json_schema")
            && body
                .pointer("/output_config/format/schema/properties/title")
                .is_some();
    }
    tools.len() == 1
        && tools[0].get("name").and_then(Value::as_str) == Some("web_search")
        && tools[0]
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind.starts_with("web_search_"))
}

fn measured_claude_code_billing_and_identity_match(body: &Value, entrypoint: &str) -> bool {
    let Some(system) = body.get("system").and_then(Value::as_array) else {
        return false;
    };
    if system.len() < 2 {
        return false;
    }
    let billing = system[0]
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !billing.starts_with("x-anthropic-billing-header:") || !billing.contains("cc_version=") {
        return false;
    }
    if !entrypoint.is_empty() && !billing.contains(&format!("cc_entrypoint={entrypoint}")) {
        return false;
    }
    let identity = system[1]
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    matches!(
        identity,
        "You are Claude Code, Anthropic's official CLI for Claude."
            | "You are Claude Code, Anthropic's official CLI for Claude, running within the Claude Agent SDK."
            | "You are a Claude agent, built on Anthropic's Claude Agent SDK."
    )
}

fn detect_codex(headers: &HeaderMap) -> bool {
    if headers
        .keys()
        .any(|name| name.as_str().starts_with("x-codex-"))
        || headers.contains_key("x-openai-internal-codex-responses-lite")
        || headers.contains_key("x-openai-subagent")
    {
        return true;
    }
    if header_text(headers, "originator").is_some_and(|originator| {
        matches!(
            originator.to_ascii_lowercase().as_str(),
            "codex_cli_rs" | "codex-tui" | "codex desktop" | "chatgpt desktop" | "chatgptdesktop"
        )
    }) {
        return true;
    }
    header_text(headers, "user-agent").is_some_and(|user_agent| {
        let user_agent = user_agent.to_ascii_lowercase();
        user_agent == "codex_cli_rs"
            || [
                "codex desktop/",
                "codex-tui/",
                "codex_cli_rs/",
                "chatgptdesktop/",
            ]
            .iter()
            .any(|prefix| user_agent.starts_with(prefix))
    })
}

fn detect_grok(headers: &HeaderMap) -> bool {
    header_text(headers, "user-agent").is_some_and(|user_agent| {
        user_agent.starts_with("grok-pager/") || user_agent.starts_with("grok-shell/")
    }) || headers.contains_key("x-grok-client-identifier")
}

fn detect_copilot(headers: &HeaderMap) -> bool {
    header_text(headers, "user-agent").is_some_and(|user_agent| {
        user_agent.starts_with("copilot/") || user_agent.starts_with("github-copilot/")
    }) || header_text(headers, "editor-version")
        .is_some_and(|version| version.starts_with("copilot-cli/"))
}

fn detect_muse(headers: &HeaderMap) -> bool {
    header_text(headers, "user-agent")
        .is_some_and(|user_agent| user_agent.starts_with("muse-code/"))
}

fn detect_kimi(headers: &HeaderMap) -> bool {
    header_text(headers, "user-agent")
        .is_some_and(|user_agent| user_agent.starts_with("kimi-code-cli/"))
        && header_text(headers, "x-msh-platform").as_deref() == Some("kimi_code_cli")
}

fn detect_antigravity(headers: &HeaderMap) -> bool {
    header_text(headers, "user-agent")
        .is_some_and(|user_agent| user_agent.starts_with("antigravity/hub/"))
}

fn detect_google_ultra(headers: &HeaderMap) -> bool {
    headers.contains_key("x-goog-api-client")
}

fn detect_devin(headers: &HeaderMap) -> bool {
    header_text(headers, "user-agent").is_some_and(|user_agent| {
        let user_agent = user_agent.to_ascii_lowercase();
        user_agent.contains("devin") || user_agent.contains("chisel")
    })
}

fn header_text(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}
