use super::*;
use crate::providers::chatgpt::{CODEX_ORIGINATOR, CodexIdentityEnvelope};
use axum::http::header::AUTHORIZATION;

fn authorization(identity: Option<CodexIdentityEnvelope>) -> PreparedAuthorization {
    PreparedAuthorization {
        header_name: AUTHORIZATION,
        authorization: HeaderValue::from_static("Bearer synthetic-upstream"),
        identity,
        token_generation: None,
        token_status: None,
        token_revision: None,
        agent_task_id: None,
        agent_credential_fingerprint: None,
        agent_identity_revision: None,
    }
}

#[test]
fn account_handshake_completes_partial_identity_and_binds_the_selected_account() {
    let mut client = HeaderMap::new();
    client.insert("version", HeaderValue::from_static("1.2.3"));
    client.insert("x-oai-attestation", HeaderValue::from_static("synthetic"));
    client.insert(
        "chatgpt-account-id",
        HeaderValue::from_static("other-account"),
    );
    client.append("openai-beta", HeaderValue::from_static("other_feature=1"));
    let prepared = authorization(Some(
        CodexIdentityEnvelope::new("selected-account", "1.0.0").unwrap(),
    ));
    let headers = upstream_headers(&client, &HeaderMap::new(), &prepared, true, "request");

    assert_eq!(headers[AUTHORIZATION], "Bearer synthetic-upstream");
    assert_eq!(headers["chatgpt-account-id"], "selected-account");
    assert_eq!(headers["version"], "1.2.3");
    assert_eq!(headers["originator"], CODEX_ORIGINATOR);
    assert!(
        headers["user-agent"]
            .to_str()
            .unwrap()
            .starts_with("codex_cli_rs/1.2.3 ")
    );
    assert!(!headers.contains_key("x-oai-attestation"));
    assert_eq!(headers[CODEX_RESPONSES_LITE_HEADER], "true");
    assert_eq!(
        headers
            .get_all("openai-beta")
            .iter()
            .map(|value| value.to_str().unwrap())
            .collect::<Vec<_>>(),
        ["other_feature=1", RESPONSES_WEBSOCKET_BETA]
    );
}

#[test]
fn source_handshake_preserves_explicit_beta_and_uses_prepared_authorization() {
    let mut client = HeaderMap::new();
    client.append(
        "openai-beta",
        HeaderValue::from_static("responses_websockets=synthetic"),
    );
    client.append("openai-beta", HeaderValue::from_static("other_feature=1"));
    client.insert("user-agent", HeaderValue::from_static("synthetic-client"));
    let mut route = HeaderMap::new();
    route.insert(AUTHORIZATION, HeaderValue::from_static("Bearer ignored"));
    route.insert("x-synthetic-protocol", HeaderValue::from_static("native"));

    let headers = upstream_headers(&client, &route, &authorization(None), false, "request");
    assert_eq!(headers[AUTHORIZATION], "Bearer synthetic-upstream");
    assert_eq!(headers["x-synthetic-protocol"], "native");
    assert_eq!(headers["user-agent"], "synthetic-client");
    assert!(!headers.contains_key("chatgpt-account-id"));
    assert!(!headers.contains_key(CODEX_RESPONSES_LITE_HEADER));
    assert_eq!(headers.get_all("openai-beta").iter().count(), 2);
    assert_eq!(headers["openai-beta"], "responses_websockets=synthetic");
}
