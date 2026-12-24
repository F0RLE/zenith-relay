use super::*;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Request, client::conn::http2};
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, crypto::ring, pki_types::PrivatePkcs8KeyDer},
};

#[test]
fn endpoint_is_a_single_secure_origin() {
    for invalid in [
        "http://localhost",
        "https://test.invalid/path",
        "https://user@test.invalid",
        "https://test.invalid?q=1",
        "https://test.invalid#fragment",
    ] {
        assert!(endpoint(invalid).is_err());
    }
    assert_eq!(
        endpoint("https://test.invalid:8443").unwrap(),
        format!("wss://test.invalid:8443{LINK}")
    );
}

#[tokio::test]
async fn real_wss_client_proves_identity_and_accepts_only_internal_jobs() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("https://{}", listener.local_addr().unwrap());
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(cert.cert.der().clone()).unwrap();
    let edge = ServerConfig::builder_with_provider(std::sync::Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.cert.der().clone()],
            PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
        )
        .unwrap();
    let node = Config {
        origin,
        node: Uuid::from_u128(123),
        identity: Identity::new().unwrap(),
    };
    let public = node.identity.certificate.clone();
    let worker = tokio::spawn(async move {
        let io = connect(&node, &[7; 32], &[9; 32], roots).await.unwrap();
        serve(io, 3).await.unwrap()
    });
    timeout(Duration::from_secs(10), async {
        let (socket, _) = listener.accept().await.unwrap();
        let tls = TlsAcceptor::from(std::sync::Arc::new(edge))
            .accept(socket)
            .await
            .unwrap();
        let mut ws = tokio_tungstenite::accept_async(tls).await.unwrap();
        let Message::Binary(data) = ws.next().await.unwrap().unwrap() else {
            panic!()
        };
        let intro: Introduction = serde_json::from_slice(&data).unwrap();
        assert_eq!(intro.certificate, public);
        let center = Identity::new().unwrap();
        ws.send(Message::Binary(center.certificate.clone().into()))
            .await
            .unwrap();
        let pipe = tunnel(ws, Message::Binary, |m| match m {
            Message::Binary(data) => Some(data),
            _ => None,
        });
        let mut tls = center.accept(pipe, &public).await.unwrap();
        let mut proof = [0; 64];
        tls.read_exact(&mut proof).await.unwrap();
        assert_eq!(&proof[..32], &[7; 32]);
        assert_eq!(&proof[32..], &[9; 32]);
        tls.write_u8(1).await.unwrap();
        tls.flush().await.unwrap();
        let (mut send, driver) = http2::handshake(TokioExecutor::new(), TokioIo::new(tls))
            .await
            .unwrap();
        let task = tokio::spawn(driver);
        let req = |path: &str, data: Bytes| {
            Request::builder()
                .method(if path.starts_with("load") {
                    "GET"
                } else {
                    "POST"
                })
                .uri(format!("https://relay-worker.invalid/{path}"))
                .body(Full::new(data))
                .unwrap()
        };
        let response = send.send_request(req("load", Bytes::new())).await.unwrap();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let load: zenith_relay_worker::Load = serde_json::from_slice(&body).unwrap();
        assert_eq!(load.slots, 3);
        let response = send
            .send_request(req("load?details=1", Bytes::new()))
            .await
            .unwrap();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let report: zenith_relay_worker::LoadReport = serde_json::from_slice(&body).unwrap();
        assert_eq!(report.load().slots, 3);
        assert_eq!(report.version, env!("CARGO_PKG_VERSION"));
        assert!(!String::from_utf8_lossy(&body).contains("pressure"));
        let mut upgraded = req("load?details=1", Bytes::new());
        upgraded
            .headers_mut()
            .insert("x-relay-load", "2".parse().unwrap());
        let response = send.send_request(upgraded).await.unwrap();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let report: zenith_relay_worker::LoadReport = serde_json::from_slice(&body).unwrap();
        assert!(report.pressure.unwrap().valid());
        let unknown = send
            .send_request(req("v1/responses", Bytes::new()))
            .await
            .unwrap();
        assert_eq!(unknown.status(), 404);
        let update = send
            .send_request(req("update", Bytes::from(vec![4; 32])))
            .await
            .unwrap();
        assert_eq!(update.status(), 202);
        drop(send);
        assert_eq!(worker.await.unwrap(), Some([4; 32]));
        task.abort();
    })
    .await
    .unwrap();
}
