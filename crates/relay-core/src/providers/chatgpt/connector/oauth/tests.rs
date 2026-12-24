use super::parse::parse_identity_claims;
use super::*;
use crate::accounts::{TokenRefreshFailureKind, TokenRefreshStage};
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::Value;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use url::Url;

#[test]
fn authorization_url_uses_s256_and_callback_state_is_strict() {
    let client = CodexOAuthClient::new().unwrap();
    let start = client.begin(1455, 10_000).unwrap();
    let query: HashMap<_, _> = start
        .authorization_url()
        .query_pairs()
        .into_owned()
        .collect();

    assert_eq!(
        start.authorization_url().as_str().split('?').next(),
        Some("https://auth.openai.com/oauth/authorize")
    );
    assert_eq!(query.get("response_type").map(String::as_str), Some("code"));
    assert_eq!(
        query.get("client_id").map(String::as_str),
        Some(CODEX_OAUTH_CLIENT_ID)
    );
    assert_eq!(
        query.get("scope").map(String::as_str),
        Some("openid email profile offline_access")
    );
    assert_eq!(
        query.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    assert_eq!(
        query.get("id_token_add_organizations").map(String::as_str),
        Some("true")
    );
    assert_eq!(
        query.get("codex_cli_simplified_flow").map(String::as_str),
        Some("true")
    );
    assert!(!query.contains_key("originator"));
    assert_eq!(query["prompt"], "login");
    let validate =
        |url: &str| validate_authorization_url(OAuthClientKind::Codex, url, &query["redirect_uri"]);
    let url = start.authorization_url().as_str();
    assert!(validate(url).is_ok());
    assert!(validate(&url.replace("prompt=login", "prompt=none")).is_err());
    assert!(
        validate(&url.replace("offline_access", "offline_access+api.connectors.read")).is_err()
    );
    assert!(client.begin(1457, 10_000).is_ok());
    assert_eq!(
        client.begin(1456, 10_000).err().unwrap().code,
        OAuthErrorCode::InvalidCallbackPort
    );
    let expected_challenge =
        URL_SAFE_NO_PAD.encode(Sha256::digest(start.pending.code_verifier.as_bytes()));
    assert_eq!(
        query.get("code_challenge").map(String::as_str),
        Some(expected_challenge.as_str())
    );

    let callback = format!(
        "{}?code=authorization-secret&state={}",
        start.pending.redirect_uri, start.pending.state
    );
    assert!(start.pending().parse_callback(&callback, 10_001).is_ok());
    let error = start
        .pending()
        .parse_callback(
            "http://localhost:1455/auth/callback?code=authorization-secret&state=wrong-secret",
            10_001,
        )
        .unwrap_err();
    assert_eq!(error.code, OAuthErrorCode::StateMismatch);
    let rendered = format!("{error:?} {error}");
    assert!(!rendered.contains("authorization-secret"));
    assert!(!rendered.contains("wrong-secret"));
    assert_eq!(
        start
            .pending()
            .parse_callback(&callback, start.pending().expires_at_ms() + 1)
            .unwrap_err()
            .code,
        OAuthErrorCode::ExpiredCallback
    );
}

#[tokio::test]
async fn code_exchange_uses_form_fields_and_extracts_bounded_claims() {
    let (base_url, server) = spawn(Router::new().route("/oauth/token", post(exchange))).await;
    let client = test_client(&base_url);
    let start = client.begin(1455, 1_000).unwrap();
    let callback = start
        .pending
        .parse_callback(
            &format!(
                "{}?code=authorization-code&state={}",
                start.pending.redirect_uri, start.pending.state
            ),
            1_001,
        )
        .unwrap();
    let tokens = client
        .exchange_code(&start.pending, callback, 2_000)
        .await
        .unwrap();

    assert_eq!(tokens.access_token(), "access-token");
    assert_eq!(tokens.refresh_token(), Some("refresh-token"));
    assert_eq!(tokens.expires_at_ms(), Some(3_602_000));
    let claims = tokens.identity_claims().unwrap().unwrap();
    assert_eq!(claims.email(), Some("user@example.test"));
    assert_eq!(claims.plan_type(), Some("pro"));
    assert_eq!(
        claims.subscription_active_until_ms(),
        Some(1_788_998_400_000)
    );
    assert_eq!(claims.account_id(), Some("account-123"));
    assert_eq!(claims.user_id(), Some("user-123"));
    let rendered = format!("{tokens:?} {claims:?}");
    assert!(!rendered.contains("access-token"));
    assert!(!rendered.contains("refresh-token"));
    assert!(!rendered.contains("user@example.test"));
    assert!(!rendered.contains("account-123"));
    server.abort();
}

#[test]
fn native_callbacks_use_the_pending_redirect_state_and_issuing_client() {
    for (kind, port) in [
        (OAuthClientKind::Codex, 1455),
        (OAuthClientKind::ExcelBps, 0),
    ] {
        let client = CodexOAuthClient::new_with_proxy_for_kind(kind, None).unwrap();
        let start = client.begin(port, 10_000).unwrap();
        let pending = start.pending();
        let callback = format!(
            "{}?code=fixture&state={}",
            pending.redirect_uri, pending.state
        );
        assert!(pending.parse_callback(&callback, 10_001).is_ok());
        assert!(
            pending
                .parse_callback(
                    &format!("{callback}&client_id={}", kind.client_id()),
                    10_001
                )
                .is_ok()
        );
        for altered in [
            format!("{callback}&client_id=other"),
            format!("{callback}&state=duplicate"),
            format!("{callback}&code=duplicate"),
            callback.replace("/auth/callback", "/auth/other"),
        ] {
            assert_eq!(
                pending.parse_callback(&altered, 10_001).unwrap_err().code,
                OAuthErrorCode::InvalidCallback,
            );
        }
    }
}

#[tokio::test]
async fn refresh_uses_form_and_classifies_reauth_without_secret_leaks() {
    let (base_url, server) = spawn(
        Router::new()
            .route("/oauth/token", post(refresh_without_rotation))
            .route("/oauth/fail", post(refresh_failure)),
    )
    .await;
    let client = test_client(&base_url);
    let refreshed = client
        .exchange_refresh_token("refresh-secret", 5_000)
        .await
        .unwrap();
    assert_eq!(refreshed.access_token(), "new-access-token");
    assert_eq!(refreshed.refresh_token(), None);
    assert_eq!(refreshed.id_token(), None);

    let failing = CodexOAuthClient::with_endpoints(
        base_url.join("oauth/authorize").unwrap(),
        base_url.join("oauth/fail").unwrap(),
    )
    .unwrap();
    let failure = failing
        .exchange_refresh_token("refresh-secret", 5_000)
        .await
        .unwrap_err();
    assert_eq!(failure.kind, TokenRefreshFailureKind::Transient);
    assert_eq!(failure.code, "refresh_token_reused");
    assert_eq!(failure.http_status, Some(400));
    assert_eq!(failure.stage, Some(TokenRefreshStage::ResponseStatus));
    assert_eq!(failure.configured_proxy, Some(false));
    let rendered = format!("{failure:?}");
    assert!(!rendered.contains("refresh-secret"));
    assert!(!rendered.contains("provider-body-secret"));
    server.abort();
}

#[tokio::test]
async fn bps_refresh_denial_and_malformed_reply_keep_distinct_evidence() {
    for (status, stage, kind, code) in [
        (
            StatusCode::BAD_REQUEST,
            TokenRefreshStage::ResponseStatus,
            TokenRefreshFailureKind::InvalidatedRefreshToken,
            "refresh_token_invalidated",
        ),
        (
            StatusCode::OK,
            TokenRefreshStage::ResponseDecode,
            TokenRefreshFailureKind::Transient,
            "invalid_response",
        ),
    ] {
        let (base_url, server) = spawn(Router::new().route(
            "/oauth/token",
            post(move || async move {
                (
                    status,
                    [("x-request-id", "req_synthetic-43")],
                    Json(json!({"error": "refresh_token_invalidated", "message": "private"})),
                )
            }),
        ))
        .await;
        let failure = test_client(&base_url)
            .for_kind(OAuthClientKind::ExcelBps)
            .exchange_refresh_token("refresh-secret", 5_000)
            .await
            .unwrap_err();
        server.abort();
        assert_eq!(failure.kind, kind);
        assert_eq!(failure.code, code);
        assert_eq!(failure.stage, Some(stage));
        assert_eq!(failure.http_status, Some(status.as_u16()));
        assert_eq!(failure.request_id.as_deref(), Some("req_synthetic-43"));
        assert_eq!(failure.configured_proxy, Some(false));
        assert_eq!(failure.send_error, None);
        assert!(!format!("{failure:?}").contains("private"));
    }
}

#[tokio::test]
async fn native_refresh_connect_failed_preserves_transport_code_and_route() {
    use crate::scheduler::refresh::http::{HttpSendError, HttpTransportPhase};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = crate::ProxyConfig::parse(&format!(
        "http://user:private@{}",
        listener.local_addr().unwrap()
    ))
    .unwrap();
    drop(listener);
    let client = CodexOAuthClient::new_with_proxy(Some(&proxy)).unwrap();
    for kind in [OAuthClientKind::Codex, OAuthClientKind::ExcelBps] {
        let failure = client
            .for_kind(kind)
            .exchange_refresh_token("refresh-secret", 5_000)
            .await
            .unwrap_err();
        assert_eq!(failure.code, "transport");
        assert_eq!(failure.stage, Some(TokenRefreshStage::Preflight));
        assert_eq!(failure.configured_proxy, Some(true));
        assert_eq!(failure.http_status, None);
        assert!(matches!(
            failure.send_error,
            Some(HttpSendError::Transport {
                phase: HttpTransportPhase::Connect,
                timeout: false
            })
        ));
        let details = format!("{failure:?}");
        assert!(!details.contains("private"));
        assert!(!details.contains("127.0.0.1"));
    }
}

#[test]
fn oversized_jwt_payload_is_rejected() {
    let oversized = json!({ "padding": "x".repeat(16 * 1024 + 1) });
    let token = jwt(oversized);
    let error = parse_identity_claims(&token).unwrap_err();
    assert_eq!(error.code, OAuthErrorCode::InvalidJwt);
    assert!(!format!("{error:?}").contains(&"x".repeat(128)));
}

async fn exchange(headers: HeaderMap, body: Bytes) -> impl IntoResponse {
    assert!(
        headers
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("application/x-www-form-urlencoded"))
    );
    let fields: HashMap<_, _> = url::form_urlencoded::parse(&body).into_owned().collect();
    assert_eq!(
        fields.get("grant_type").map(String::as_str),
        Some("authorization_code")
    );
    assert_eq!(
        fields.get("code").map(String::as_str),
        Some("authorization-code")
    );
    assert_eq!(
        fields.get("redirect_uri").map(String::as_str),
        Some("http://localhost:1455/auth/callback")
    );
    assert_eq!(
        fields.get("client_id").map(String::as_str),
        Some(CODEX_OAUTH_CLIENT_ID)
    );
    assert!(
        fields
            .get("code_verifier")
            .is_some_and(|value| value.len() >= 43)
    );
    Json(json!({
        "access_token": "access-token",
        "refresh_token": "refresh-token",
        "id_token": jwt(json!({
            "email": "user@example.test",
            "exp": 4_000,
            "https://api.openai.com/auth": {
                "chatgpt_plan_type": "pro",
                "chatgpt_subscription_active_until": "2026-09-10T00:00:00Z",
                "chatgpt_user_id": "user-123",
                "chatgpt_account_id": "account-123"
            }
        })),
        "expires_in": 3_600
    }))
}

async fn refresh_without_rotation(headers: HeaderMap, body: Bytes) -> impl IntoResponse {
    assert_eq!(
        headers
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/x-www-form-urlencoded")
    );
    let body: HashMap<_, _> = url::form_urlencoded::parse(&body).into_owned().collect();
    assert_eq!(body.len(), 4);
    assert_eq!(body["scope"], "openid profile email");
    assert_eq!(body["client_id"], CODEX_OAUTH_CLIENT_ID);
    assert_eq!(body["grant_type"], "refresh_token");
    assert_eq!(body["refresh_token"], "refresh-secret");
    Json(json!({ "access_token": "new-access-token", "expires_in": 60 }))
}

async fn refresh_failure() -> impl IntoResponse {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "error": {
                "code": "refresh_token_reused",
                "message": "provider-body-secret"
            }
        })),
    )
}

fn test_client(base_url: &Url) -> CodexOAuthClient {
    CodexOAuthClient::with_endpoints(
        base_url.join("oauth/authorize").unwrap(),
        base_url.join("oauth/token").unwrap(),
    )
    .unwrap()
}

fn jwt(payload: Value) -> String {
    format!(
        "{}.{}.signature",
        URL_SAFE_NO_PAD.encode(br#"{"alg":"none"}"#),
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap())
    )
}

async fn spawn(router: Router) -> (Url, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (Url::parse(&format!("http://{address}/")).unwrap(), server)
}
