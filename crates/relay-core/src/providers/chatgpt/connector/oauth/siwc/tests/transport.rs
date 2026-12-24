use super::{CodexOAuthClient, Failure, SiwcRefreshGrant, registration};
use crate::{
    ProxyConfig,
    accounts::{TokenRefreshFailureKind, TokenRefreshStage},
    providers::chatgpt::connector::oauth::client::oauth_http_builder,
    scheduler::refresh::http::{HttpConnectIssue, HttpSendError, HttpTransportPhase},
};
use std::{future::pending, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::TcpListener,
    sync::oneshot,
};

fn grant() -> SiwcRefreshGrant<'static> {
    SiwcRefreshGrant::new("synthetic-refresh", || Ok(()))
}

#[tokio::test]
async fn refused_connection_leaves_the_siwc_grant_unsent() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/", listener.local_addr().unwrap());
    drop(listener);
    let client = local_oauth_client(&endpoint, Duration::from_secs(20));

    let failure = client
        .exchange_siwc_refresh(&registration(), grant(), 1_000)
        .await
        .unwrap_err();
    assert_eq!(failure.kind, TokenRefreshFailureKind::Transient);
    assert_eq!(failure.stage, Some(TokenRefreshStage::Preflight));
    assert_eq!(failure.code, "siwc_refresh_connect_failed");
    assert_eq!(failure.configured_proxy, Some(false));
    assert_eq!(failure.connect_issue, Some(HttpConnectIssue::Refused));
    assert_eq!(
        failure.send_error,
        Some(HttpSendError::Transport {
            phase: HttpTransportPhase::Connect,
            timeout: false,
        })
    );
    assert_eq!(failure.http_status, None);
    assert!(failure.request_id.is_none());
}

#[tokio::test]
async fn explicit_siwc_denial_keeps_status_but_not_the_provider_message() {
    use axum::{Json, Router, http::StatusCode, routing::post};

    let app = Router::new().route(
        "/api/accounts/oauth/token",
        post(|| async {
            (
                StatusCode::BAD_REQUEST,
                [("x-request-id", "req_synthetic-42")],
                Json(serde_json::json!({
                    "error":"invalid_grant", "error_description":"private explanation"
                })),
            )
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let failure = local_oauth_client(&endpoint, Duration::from_secs(5))
        .exchange_siwc_refresh(&registration(), grant(), 1_000)
        .await
        .unwrap_err();
    server.abort();
    assert_eq!(failure.kind, TokenRefreshFailureKind::InvalidGrant);
    assert_eq!(failure.stage, Some(TokenRefreshStage::ResponseStatus));
    assert_eq!(failure.http_status, Some(400));
    assert_eq!(failure.configured_proxy, Some(false));
    assert_eq!(failure.send_error, None);
    assert_eq!(failure.request_id.as_deref(), Some("req_synthetic-42"));
    assert!(!format!("{failure:?}").contains("private explanation"));
}

#[tokio::test]
async fn connect_denial_is_not_an_oauth_response_or_evidence_of_a_sent_grant() {
    use tokio::io::AsyncWriteExt;
    for (status, issue) in [
        (407, HttpConnectIssue::ProxyAuthRequired),
        (502, HttpConnectIssue::ProxyTunnel),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy =
            ProxyConfig::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut request = String::new();
            while !request.ends_with("\r\n\r\n") {
                assert_ne!(stream.read_line(&mut request).await.unwrap(), 0);
            }
            assert!(request.starts_with("CONNECT auth.openai.com:443 "));
            assert!(!request.contains("synthetic-refresh"));
            let refusal = format!(
                "HTTP/1.1 {status} Denied\r\nX-Request-Id: private\r\nContent-Length: 0\r\n\r\n"
            );
            stream.write_all(refusal.as_bytes()).await.unwrap();
        });
        let failure = CodexOAuthClient::new_with_proxy(Some(&proxy))
            .unwrap()
            .exchange_siwc_refresh(&registration(), grant(), 1_000)
            .await
            .unwrap_err();
        peer.await.unwrap();
        assert_eq!(failure.connect_issue, Some(issue));
        assert_eq!(failure.stage, Some(TokenRefreshStage::Preflight));
        assert_eq!(failure.code, "siwc_refresh_connect_failed");
        assert_eq!(failure.configured_proxy, Some(true));
        assert_eq!(failure.http_status, None);
        assert_eq!(failure.request_id, None);
        assert!(!format!("{failure:?}").contains("private"));
    }
}

#[tokio::test]
async fn proxy_connect_timeout_does_not_send_the_refresh_grant() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = ProxyConfig::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let (request_line, received) = oneshot::channel();
    let peer = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        request_line.send(line).unwrap();
        // Accept the tunnel request but never establish a tunnel to the issuer.
        pending::<()>().await;
    });
    let mut client = CodexOAuthClient::new_with_proxy(Some(&proxy)).unwrap();
    client.http = proxy
        .apply(oauth_http_builder().connect_timeout(Duration::from_secs(1)))
        .build()
        .unwrap();
    let failure = client
        .exchange_siwc_refresh(&registration(), grant(), 1_000)
        .await
        .unwrap_err();

    assert!(
        received
            .await
            .unwrap()
            .starts_with("CONNECT auth.openai.com:443 ")
    );
    assert_eq!(failure.stage, Some(TokenRefreshStage::Preflight));
    assert_eq!(failure.code, "siwc_refresh_connect_failed");
    assert_eq!(failure.configured_proxy, Some(true));
    assert_eq!(
        failure.send_error,
        Some(HttpSendError::Transport {
            phase: HttpTransportPhase::Connect,
            timeout: true,
        })
    );
    assert!(!format!("{failure:?}").contains("127.0.0.1"));
    peer.abort();
}

#[tokio::test]
async fn timeout_after_the_refresh_post_is_not_proof_of_non_delivery() {
    use axum::{Router, body::Bytes, http::StatusCode, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let requests = Arc::new(AtomicUsize::new(0));
    let counted = requests.clone();
    let app = Router::new().route(
        "/api/accounts/oauth/token",
        post(move |body: Bytes| async move {
            assert!(
                url::form_urlencoded::parse(&body)
                    .any(|(key, value)| key == "refresh_token" && value == "synthetic-refresh")
            );
            counted.fetch_add(1, Ordering::SeqCst);
            pending::<StatusCode>().await
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = local_oauth_client(&endpoint, Duration::from_secs(1));
    let failure = client
        .exchange_siwc_refresh(&registration(), grant(), 1_000)
        .await
        .unwrap_err();

    assert_eq!(requests.load(Ordering::SeqCst), 1);
    assert_eq!(failure.stage, Some(TokenRefreshStage::Transport));
    assert_eq!(failure.code, "transport");
    assert_eq!(
        failure.send_error,
        Some(HttpSendError::Transport {
            phase: HttpTransportPhase::Exchange,
            timeout: true,
        })
    );
    server.abort();
}

#[tokio::test]
async fn siwc_refresh_defers_if_the_host_suspends_while_waiting_for_http() {
    use crate::scheduler::refresh::http::{HttpClass, HttpLimits, ManagementHttpGate};
    use axum::{Json, Router, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let posts = Arc::new(AtomicUsize::new(0));
    let counted = posts.clone();
    let app = Router::new().route(
        "/api/accounts/oauth/token",
        post(move || async move {
            counted.fetch_add(1, Ordering::SeqCst);
            Json(serde_json::json!({
                "access_token":"synthetic-new-access","refresh_token":"synthetic-new-refresh",
                "expires_in":3600,"token_type":"Bearer"
            }))
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = local_oauth_client(&endpoint, Duration::from_secs(1));
    let gate = ManagementHttpGate::new(HttpLimits {
        concurrent: 1,
        per_origin: 1,
        reserved_auth: 0,
        ..HttpLimits::default()
    })
    .unwrap();
    let permit = gate
        .acquire(&endpoint.parse().unwrap(), HttpClass::Auth)
        .await
        .unwrap();
    let registration = registration();
    let held = std::cell::Cell::new(false);
    let delay = || held.get().then_some(Duration::from_secs(15));
    let claims = AtomicUsize::new(0);
    let counted_grant = || {
        SiwcRefreshGrant::new("synthetic-refresh", || {
            claims.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    };
    let (now, failure) = {
        let waiting = client.exchange_siwc_refresh_with_gate(
            &registration,
            counted_grant(),
            1_000,
            &gate,
            delay,
        );
        tokio::pin!(waiting);
        assert!(futures_util::poll!(&mut waiting).is_pending());
        assert_eq!(claims.load(Ordering::SeqCst), 0);
        held.set(true);
        drop(permit);
        let now = crate::unix_time_ms();
        (now, waiting.await.unwrap_err())
    };
    assert_eq!(failure.kind, TokenRefreshFailureKind::Deferred);
    assert_eq!(failure.stage, Some(TokenRefreshStage::Preflight));
    assert_eq!(failure.code, "siwc_refresh_host_not_ready");
    assert!(failure.retry_at_ms.unwrap() >= now + 15_000);
    assert_eq!(claims.load(Ordering::SeqCst), 0);
    assert_eq!(posts.load(Ordering::SeqCst), 0);

    held.set(false);
    let unavailable = SiwcRefreshGrant::new("synthetic-refresh", || {
        Err(Failure::before_send("credential_persist_failed"))
    });
    let failure = client
        .exchange_siwc_refresh_with_gate(&registration, unavailable, 2_000, &gate, delay)
        .await
        .unwrap_err();
    assert_eq!(failure.code, "credential_persist_failed");
    assert_eq!(posts.load(Ordering::SeqCst), 0);
    let next = client
        .exchange_siwc_refresh_with_gate(&registration, counted_grant(), 2_000, &gate, delay)
        .await
        .unwrap();
    assert_eq!(claims.load(Ordering::SeqCst), 1);
    assert_eq!(posts.load(Ordering::SeqCst), 1);
    // A received replacement is verified even if the host state changes again.
    let client = client.with_siwc_refresh_delay(|| Some(Duration::from_secs(60)));
    let verified = client
        .verify_pending_siwc_refresh(next, 2_000)
        .await
        .unwrap();
    assert_eq!(verified.refresh_token(), Some("synthetic-new-refresh"));
    server.abort();
}

fn local_oauth_client(endpoint: &str, timeout: Duration) -> CodexOAuthClient {
    let endpoint: url::Url = endpoint.parse().unwrap();
    let mut client = CodexOAuthClient::with_endpoints(endpoint.clone(), endpoint).unwrap();
    client.http = oauth_http_builder()
        .no_proxy()
        .timeout(timeout)
        .build()
        .unwrap();
    client
}
