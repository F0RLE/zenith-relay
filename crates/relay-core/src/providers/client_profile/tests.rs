use super::*;
use crate::providers::partner::Provider;
use serde_json::json;

fn native_claude_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        "user-agent",
        HeaderValue::from_static("claude-cli/2.1.353 (external, cli)"),
    );
    headers.insert("x-app", HeaderValue::from_static("cli"));
    headers.insert(
        "anthropic-beta",
        HeaderValue::from_static("claude-code-20250219,oauth-2025-04-20"),
    );
    headers
}

fn native_claude_body() -> Value {
    json!({
        "model": "claude-sonnet-4-5",
        "max_tokens": 1024,
        "messages": [{"role": "user", "content": "hello"}],
        "metadata": {
            "user_id": "{\"device_id\":\"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\"session_id\":\"11111111-1111-4111-8111-111111111111\"}"
        }
    })
}

#[test]
fn profile_is_stable_per_account_and_isolated_between_accounts() {
    let first = ClientProfile::for_partner(
        Provider::Claude,
        "local-account-one",
        CredentialKind::OAuthGrant,
    );
    let again = ClientProfile::for_partner(
        Provider::Claude,
        "local-account-one",
        CredentialKind::OAuthGrant,
    );
    let second = ClientProfile::for_partner(
        Provider::Claude,
        "local-account-two",
        CredentialKind::OAuthGrant,
    );
    assert_eq!(first.stable_ids(), again.stable_ids());
    assert_eq!(first.software(), again.software());
    assert_ne!(
        first.stable_ids().device_id(),
        second.stable_ids().device_id()
    );
    assert_ne!(
        first.stable_ids().machine_id(),
        second.stable_ids().machine_id()
    );
    assert_ne!(
        first.stable_ids().device_name(),
        second.stable_ids().device_name()
    );
    assert_ne!(
        first.claude_session_id("conversation"),
        second.claude_session_id("conversation")
    );
    assert_ne!(
        first.claude_prompt_id("conversation", "hello"),
        second.claude_prompt_id("conversation", "hello")
    );
    assert_eq!(first.stable_ids().device_id().len(), 64);
    assert!(
        first
            .stable_ids()
            .device_id()
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    );
    assert!(uuid::Uuid::parse_str(first.stable_ids().account_uuid()).is_ok());
    assert!(uuid::Uuid::parse_str(&first.claude_session_id("conversation")).is_ok());
    assert_eq!(first.policy(), CloakPolicy::Always);
    assert_eq!(
        ClientProfile::for_partner(Provider::Claude, "api-key", CredentialKind::ApiKey).policy(),
        CloakPolicy::Never
    );
}

#[test]
fn claude_profile_uses_account_platform_and_official_headers() {
    let profile = ClientProfile::for_partner(
        Provider::Claude,
        "local-account-one",
        CredentialKind::OAuthGrant,
    );
    let headers = profile.claude_headers(
        "11111111-1111-4111-8111-111111111111",
        "22222222-2222-4222-8222-222222222222",
        "33333333-3333-4333-8333-333333333333",
        false,
    );
    assert_eq!(headers["user-agent"], "claude-cli/2.1.353 (external, cli)");
    assert_eq!(headers["x-app"], "cli");
    assert_eq!(headers["anthropic-version"], "2023-06-01");
    assert_eq!(headers["accept"], "application/json");
    assert_eq!(headers["accept-encoding"], "gzip, deflate, br, zstd");
    assert_eq!(headers["connection"], "keep-alive");
    assert_eq!(
        headers["x-claude-code-session-id"],
        "11111111-1111-4111-8111-111111111111"
    );
    assert_eq!(
        headers["x-client-request-id"],
        "33333333-3333-4333-8333-333333333333"
    );
    assert_eq!(headers["x-stainless-os"], profile.software().os.as_str());
    assert_eq!(
        headers["x-stainless-arch"],
        profile.software().arch.as_str()
    );
    assert_eq!(headers["x-stainless-package-version"], "0.128.0");
    assert_eq!(headers["x-stainless-runtime-version"], "v26.12.1");
    assert_eq!(profile.transport().http_version, HttpVersion::Http11);
    assert!(!profile.transport().http3);
    assert_eq!(profile.transport().alpn, "http/1.1");
    assert_eq!(profile.transport().tls, TlsProfile::ClaudeCodeBoringSsl);
    assert_eq!(
        profile.transport().compression,
        CompressionProfile::Gzip { min_bytes: 4096 }
    );
}

#[test]
fn classifier_requires_all_claude_code_strong_signals() {
    let headers = native_claude_headers();
    let body = native_claude_body();
    let detected = detect_claude_code(&headers, &body, false);
    assert!(detected.confirmed);
    assert!(detected.strong_signals);
    assert!(detected.native_client);
    assert_eq!(detected.entrypoint, "cli");
    assert_eq!(detected.subclient, "claude-code-cli");
    assert_eq!(
        ClientClassifier::detect(ClientProvider::ClaudeCode, &headers, &body),
        ClientDetection::Native
    );

    let mut missing_metadata = body.clone();
    missing_metadata["metadata"] = json!({});
    let detected = detect_claude_code(&headers, &missing_metadata, false);
    assert!(!detected.confirmed);
    assert_eq!(
        ClientClassifier::detect(ClientProvider::ClaudeCode, &headers, &missing_metadata),
        ClientDetection::ThirdParty
    );

    let mut missing_beta = headers.clone();
    missing_beta.remove("anthropic-beta");
    assert!(!detect_claude_code(&missing_beta, &body, false).confirmed);
    assert!(!detect_claude_code(&missing_beta, &body, true).confirmed);
    assert!(detect_claude_code(&headers, &missing_metadata, true).confirmed);
}

#[test]
fn classifier_recognizes_measured_claude_helper_profile() {
    let mut headers = native_claude_headers();
    headers.insert(
        "anthropic-beta",
        HeaderValue::from_static(
            "oauth-2025-04-20,interleaved-thinking-2025-05-14,redact-thinking-2026-02-12,thinking-token-count-2026-05-13,context-management-2025-06-27,prompt-caching-scope-2026-01-05",
        ),
    );
    headers.insert(
        "x-claude-code-session-id",
        HeaderValue::from_static("11111111-1111-4111-8111-111111111111"),
    );
    let body = json!({
        "model": "claude-haiku-4-5-20251001",
        "max_tokens": 1,
        "messages": [{"role": "user", "content": "quota"}],
        "system": [
            {"type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.353.abc; cc_entrypoint=cli;"},
            {"type": "text", "text": "You are Claude Code, Anthropic's official CLI for Claude."}
        ],
        "tools": [],
        "output_config": {"format": {"type": "json_schema", "schema": {"properties": {"title": {"type": "string"}}}}},
        "metadata": {
            "user_id": "{\"device_id\":\"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\",\"account_uuid\":\"22222222-2222-4222-8222-222222222222\",\"session_id\":\"11111111-1111-4111-8111-111111111111\"}"
        }
    });
    let detected = detect_claude_code(&headers, &body, false);
    assert!(detected.helper_profile);
    assert!(detected.confirmed);
}

#[test]
fn codex_profile_uses_the_same_identity_for_account_requests() {
    let device = AccountDeviceIdentity::new("local-codex-account");
    let profile = ClientProfile::for_codex(
        "chatgpt-account-fixture",
        device.clone(),
        crate::providers::chatgpt::CODEX_CLIENT_VERSION,
    )
    .unwrap();
    assert_eq!(profile.provider(), ClientProvider::Codex);
    assert_eq!(profile.policy(), CloakPolicy::Always);
    assert_eq!(profile.transport().tls, TlsProfile::Chrome);
    assert_eq!(profile.transport().http_version, HttpVersion::Http2);
    assert!(!profile.transport().http3);
    for provider in [
        Provider::GrokBuild,
        Provider::Copilot,
        Provider::MuseCode,
        Provider::KimiAi,
        Provider::KimiCom,
        Provider::GoogleUltra,
        Provider::Devin,
    ] {
        let profile =
            ClientProfile::for_partner(provider, "local-account-one", CredentialKind::OAuthGrant);
        assert!(
            !profile.transport().http3,
            "{provider:?} partner traffic stays on TCP"
        );
    }
    assert_eq!(
        profile.transport().compression,
        CompressionProfile::Zstd {
            min_bytes: 64 * 1024
        }
    );
    let headers = profile.headers().headers();
    assert_eq!(headers["originator"], "codex_cli_rs");
    assert_eq!(
        headers["version"],
        crate::providers::chatgpt::CODEX_CLIENT_VERSION
    );
    assert_eq!(headers["chatgpt-account-id"], "chatgpt-account-fixture");
    assert_eq!(headers["x-codex-installation-id"], device.installation_id());
    assert!(
        headers["user-agent"]
            .to_str()
            .unwrap()
            .starts_with("codex_cli_rs/")
    );
    assert!(
        !headers["user-agent"]
            .to_str()
            .unwrap()
            .contains("Zenith Relay")
    );
}

#[test]
fn policy_auto_cloaks_only_third_party_requests() {
    assert!(CloakPolicy::Auto.should_cloak(ClientDetection::ThirdParty));
    assert!(!CloakPolicy::Auto.should_cloak(ClientDetection::Native));
    assert!(CloakPolicy::Always.should_cloak(ClientDetection::Native));
    assert!(!CloakPolicy::Never.should_cloak(ClientDetection::ThirdParty));
}
