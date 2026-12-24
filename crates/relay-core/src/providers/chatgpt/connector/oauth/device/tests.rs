use super::*;
use axum::{Json, Router, body::Bytes, http::StatusCode, response::IntoResponse, routing::post};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const VERIFIER: &str = "synthetic-code-verifier-at-least-forty-three-bytes";

async fn fixture(
    valid: bool,
) -> (
    CodexOAuthClient,
    Arc<AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let polls = Arc::new(AtomicUsize::new(0));
    let count = polls.clone();
    let app = Router::new()
        .route("/api/accounts/deviceauth/usercode", post(|Json(body): Json<Value>| async move {
            assert_eq!(body["client_id"], OAuthClientKind::Codex.client_id());
            Json(json!({"device_auth_id":"private-fixture","usercode":"USER-CODE","interval":"1"}))
        }))
        .route("/api/accounts/deviceauth/token", post(move |Json(body): Json<Value>| {
            let count = count.clone();
            async move {
                assert_eq!(body, json!({"device_auth_id":"private-fixture","user_code":"USER-CODE"}));
                match count.fetch_add(1, Ordering::SeqCst) {
                    0 => StatusCode::FORBIDDEN.into_response(),
                    1 => StatusCode::NOT_FOUND.into_response(),
                    _ => Json(json!({
                        "authorization_code":"fixture",
                        "code_verifier":VERIFIER,
                        "code_challenge":if valid {
                            URL_SAFE_NO_PAD.encode(Sha256::digest(VERIFIER.as_bytes()))
                        } else { "wrong".into() }
                    })).into_response(),
                }
            }
        }))
        .route("/oauth/token", post(|body: Bytes| async move {
            let fields: HashMap<_, _> = url::form_urlencoded::parse(&body).into_owned().collect();
            assert_eq!(fields["redirect_uri"], REDIRECT);
            assert_eq!(fields["code_verifier"], VERIFIER);
            assert_eq!(fields["code"], "fixture");
            assert_eq!(fields["client_id"], OAuthClientKind::Codex.client_id());
            Json(json!({"access_token":"synthetic-access","refresh_token":"synthetic-refresh","expires_in":3600}))
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = CodexOAuthClient::with_endpoints(
        format!("{origin}/authorize").parse().unwrap(),
        format!("{origin}/oauth/token").parse().unwrap(),
    )
    .unwrap();
    (client, polls, task)
}

#[tokio::test]
async fn native_device_exchange_checks_pkce_and_never_exposes_private_id() {
    for valid in [true, false] {
        let (client, polls, server) = fixture(valid).await;
        assert!(
            client
                .for_kind(OAuthClientKind::Siwc)
                .begin_device_login()
                .await
                .is_err()
        );
        let (mut login, challenge) = client.begin_device_login().await.unwrap();
        assert_eq!(challenge.poll_after_seconds, 1);
        assert!(
            !serde_json::to_string(&challenge)
                .unwrap()
                .contains("private-fixture")
        );
        login.interval = Duration::from_millis(2);
        let result = login.wait().await;
        assert_eq!(polls.load(Ordering::SeqCst), 3);
        if valid {
            let tokens = result.unwrap();
            assert_eq!(tokens.refresh_token(), Some("synthetic-refresh"));
        } else {
            assert_eq!(result.err().unwrap().code, OAuthErrorCode::InvalidResponse);
        }
        server.abort();
    }
}

#[tokio::test]
async fn expiry_and_cancel_do_not_poll_again() {
    let (client, polls, server) = fixture(true).await;
    let (mut login, _) = client.begin_device_login().await.unwrap();
    login.deadline = Instant::now();
    assert_eq!(
        login.wait().await.err().unwrap().code,
        OAuthErrorCode::ExpiredCallback
    );
    let (login, _) = client.begin_device_login().await.unwrap();
    let task = tokio::spawn(login.wait());
    task.abort();
    assert!(task.await.is_err());
    assert_eq!(polls.load(Ordering::SeqCst), 0);
    server.abort();
}
