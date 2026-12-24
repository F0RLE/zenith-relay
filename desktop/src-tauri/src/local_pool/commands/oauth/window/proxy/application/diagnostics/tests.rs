use super::*;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

fn fixture_tls() -> (TlsConnector, TlsAcceptor) {
    let leaf =
        rcgen::generate_simple_self_signed(vec!["chatgpt.com".into(), "ws.chatgpt.com".into()])
            .unwrap();
    let cert = leaf.cert.der().clone();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(leaf.signing_key.serialize_der());
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key.into())
        .unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert).unwrap();
    let client = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    (
        TlsConnector::from(Arc::new(client)),
        TlsAcceptor::from(Arc::new(server)),
    )
}

async fn fixture() -> (Route, TcpListener) {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://user:pass@{}", server.local_addr().unwrap());
    (Route::new(Application::Chatgpt, &url).unwrap(), server)
}

async fn tunnel(server: &TcpListener, host: &str) -> TcpStream {
    let (mut tcp, _) = server.accept().await.unwrap();
    let (head, rest) = read_http_head(&mut tcp, HEADER_LIMIT).await.unwrap();
    assert!(rest.is_empty());
    assert_eq!(head, format!(
        "CONNECT {host}:443 HTTP/1.1\r\nProxy-Authorization: Basic dXNlcjpwYXNz\r\nHost: {host}:443\r\n\r\n"
    ).as_bytes());
    tcp.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
    tcp
}

#[test]
fn destinations_stay_inside_the_application_policy() {
    for app in Application::ALL {
        for dest in destinations(app) {
            assert!(allowed_authority(app, &format!("{}:443", dest.host)).is_some());
        }
    }
}

#[test]
fn interface_hints_are_conservative() {
    for name in ["utun6", "wg0", "v2rayN", "sing-box", "Ethernet VPN"] {
        assert_eq!(classify(name, false), Interface::Tunnel);
    }
    for name in [
        "Ethernet 2",
        "Wi-Fi",
        "Беспроводная сеть",
        "en0",
        "enp3s0",
        "wlp1s0",
    ] {
        assert_eq!(classify(name, false), Interface::Network);
    }
    assert_eq!(classify("custom", true), Interface::Tunnel);
    assert_eq!(classify("vEthernet", false), Interface::Unknown);
    assert_eq!(classify("custom", false), Interface::Unknown);
}

#[tokio::test]
async fn checks_only_over_connect_without_marking_a_live_tunnel_or_following_redirects() {
    let (route, server) = fixture().await;
    let (tls, accept) = fixture_tls();
    let served = tokio::spawn(async move {
        let mut https = accept
            .accept(tunnel(&server, "chatgpt.com").await)
            .await
            .unwrap();
        let (head, _) = read_http_head(&mut https, HEADER_LIMIT).await.unwrap();
        assert_eq!(
            head,
            b"HEAD / HTTP/1.1\r\nHost: chatgpt.com\r\nConnection: close\r\n\r\n"
        );
        https
            .write_all(b"HTTP/1.1 302 Found\r\nLocation: https://unrelated.test/\r\n\r\n")
            .await
            .unwrap();
        let ws = accept
            .accept(tunnel(&server, "ws.chatgpt.com").await)
            .await
            .unwrap();
        tokio_tungstenite::accept_async(ws).await.unwrap();
    });
    let check = ConnectionCheck::probe(&route, &tls, PROBE_LIMIT).await;
    served.await.unwrap();
    assert_eq!(check.route, Interface::Local);
    assert!(!check.failed);
    assert_eq!(check.https.http, Some(302));
    assert_eq!(check.https.reason, Reason::Ok);
    assert_eq!(check.websocket.unwrap().reason, Reason::Ok);
    assert_eq!(
        route.last_result.load(std::sync::atomic::Ordering::Relaxed),
        0
    );
}

#[tokio::test]
async fn service_rejections_are_not_proxy_auth_or_websocket_success() {
    let (route, server) = fixture().await;
    let (tls, accept) = fixture_tls();
    let served = tokio::spawn(async move {
        for host in ["chatgpt.com", "ws.chatgpt.com"] {
            let mut stream = accept.accept(tunnel(&server, host).await).await.unwrap();
            let (head, _) = read_http_head(&mut stream, HEADER_LIMIT).await.unwrap();
            let request = String::from_utf8(head).unwrap().to_ascii_lowercase();
            assert!(!request.contains("authorization") && !request.contains("cookie"));
            stream
                .write_all(
                    b"HTTP/1.1 403 Forbidden\r\nX-Private: private\r\nContent-Length: 0\r\n\r\n",
                )
                .await
                .unwrap();
        }
    });
    let check = ConnectionCheck::probe(&route, &tls, PROBE_LIMIT).await;
    served.await.unwrap();
    assert_eq!(check.https.reason, Reason::Rejected);
    let ws = check.websocket.as_ref().unwrap();
    assert_eq!(ws.reason, Reason::Unconfirmed);
    assert_eq!(ws.http, Some(403));
    let output = serde_json::to_string(&check).unwrap();
    for hidden in [
        "private",
        "127.0.0.1",
        "chatgpt.com",
        "dXNlcjpwYXNz",
        "pass",
    ] {
        assert!(!output.contains(hidden));
    }
}

#[tokio::test]
async fn invalid_upgrade_and_untrusted_tls_are_distinct_from_success() {
    let (route, server) = fixture().await;
    let (tls, accept) = fixture_tls();
    let served = tokio::spawn(async move {
        let mut ws = accept
            .accept(tunnel(&server, "ws.chatgpt.com").await)
            .await
            .unwrap();
        read_http_head(&mut ws, HEADER_LIMIT).await.unwrap();
        ws.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: wrong\r\n\r\n").await.unwrap();
        assert!(
            accept
                .accept(tunnel(&server, "chatgpt.com").await)
                .await
                .is_err()
        );
    });
    let [site, ws] = destinations(route.application);
    let invalid = Probe::run(&route, ws, &tls, PROBE_LIMIT).await;
    assert_eq!(invalid.reason, Reason::Invalid);
    let wrong_root = fixture_tls().0;
    let denied = Probe::run(&route, site, &wrong_root, PROBE_LIMIT).await;
    assert_eq!(denied.stage, Stage::ServiceTls);
    assert_eq!(denied.reason, Reason::Certificate);
    served.await.unwrap();
}

#[tokio::test]
async fn proxy_denial_redacts_the_challenge_and_does_not_repeat_authentication() {
    let (route, server) = fixture().await;
    let served = tokio::spawn(async move {
        let (mut tcp, _) = server.accept().await.unwrap();
        read_http_head(&mut tcp, HEADER_LIMIT).await.unwrap();
        tcp.write_all(b"HTTP/1.1 407 Denied\r\nProxy-Authenticate: private\r\n\r\n")
            .await
            .unwrap();
    });
    let check = ConnectionCheck::probe(&route, &fixture_tls().0, PROBE_LIMIT).await;
    served.await.unwrap();
    assert_eq!(
        serde_json::to_value(check).unwrap(),
        serde_json::json!({
            "https":{"stage":"connect","reason":"auth","http":407},
            "route":"local","websocket":null,"failed":true
        })
    );
}

#[tokio::test]
async fn a_proxy_certificate_error_precedes_connect_and_does_not_fall_back() {
    let (mut route, server) = fixture().await;
    let (tls, accept) = fixture_tls();
    route.upstream.tls = Some(tls.clone());
    let served = tokio::spawn(async move {
        let (tcp, _) = server.accept().await.unwrap();
        assert!(accept.accept(tcp).await.is_err());
    });
    let check = ConnectionCheck::probe(&route, &tls, PROBE_LIMIT).await;
    served.await.unwrap();
    assert_eq!(check.https.stage, Stage::ProxyTls);
    assert_eq!(check.https.reason, Reason::Certificate);
    assert!(check.websocket.is_none());
}

#[tokio::test]
async fn timeout_identifies_the_pending_stage_and_stops() {
    let (route, _server) = fixture().await;
    let check = ConnectionCheck::probe(&route, &fixture_tls().0, Duration::from_millis(250)).await;
    assert_eq!(check.https.stage, Stage::Connect);
    assert_eq!(check.https.reason, Reason::Timeout);
    assert!(check.websocket.is_none());
    assert!(http_status(b"not-http 200 OK\r\n\r\n").is_err());
}
