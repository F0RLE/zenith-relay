use super::*;
use http_body_util::Empty;
use hyper::{Response, body::Bytes, service::service_fn};
use hyper_util::rt::TokioExecutor;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer},
};

fn fixture() -> (Exchange, TlsAcceptor) {
    let cert = rcgen::generate_simple_self_signed(vec![
        "test-supplier.invalid".into(),
        "test-proxy.invalid".into(),
    ])
    .unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(cert.cert.der().clone()).unwrap();
    let provider = Arc::new(ring::default_provider());
    let server = ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.cert.der().clone()],
            PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
        )
        .unwrap();
    let client = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let path = Exchange {
        client: client_builder()
            .dns_resolver(PinnedDns(None))
            .build()
            .unwrap(),
        host: "test-supplier.invalid".into(),
        pin: Ipv4Addr::new(1, 1, 1, 1),
        tls: TlsConnector::from(Arc::new(client)),
        proxy: None,
        workers: None,
        observe: None,
    };
    (path, TlsAcceptor::from(Arc::new(server)))
}

fn request(path: &Exchange) -> reqwest::Request {
    path.client
        .post("https://test-supplier.invalid/v1/responses?part=1")
        .header(header::AUTHORIZATION, "fixture-supplier")
        .body("fixture")
        .build()
        .unwrap()
}

async fn head(io: &mut (impl AsyncRead + Unpin)) -> String {
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\r\n\r\n") {
        assert!(bytes.len() < 8192);
        bytes.push(io.read_u8().await.unwrap());
    }
    String::from_utf8(bytes).unwrap().to_ascii_lowercase()
}

async fn supplier(tls: TlsAcceptor, pipe: Pipe, partial: bool) {
    let mut io = tls.accept(pipe).await.unwrap();
    assert_eq!(io.get_ref().1.server_name(), Some("test-supplier.invalid"));
    let headers = head(&mut io).await;
    assert!(headers.starts_with("post /v1/responses?part=1 http/1.1"));
    assert!(headers.contains("\r\nhost: test-supplier.invalid\r\n"));
    assert!(headers.contains("\r\nauthorization: fixture-supplier\r\n"));
    assert!(!headers.contains("proxy-authorization"));
    let mut buf = [0; 7];
    io.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"fixture");
    io.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 10\r\n\r\ndata: ",
    )
    .await
    .unwrap();
    io.flush().await.unwrap();
    if !partial {
        io.write_all(b"ok\n\n").await.unwrap();
        io.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn pinned_https_proxy_is_separate_from_supplier_tls_and_never_bypassed() {
    for reject in [false, true] {
        let (mut path, tls) = fixture();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let pin = ProxyPin {
            host: "test-proxy.invalid".into(),
            port: listener.local_addr().unwrap().port(),
            ipv4: Ipv4Addr::LOCALHOST,
            revision: 2,
            ceiling: None,
        };
        let raw = format!("https://fixture:test@test-proxy.invalid:{}/", pin.port);
        path.proxy = Some(Arc::new(Proxy::verified(&pin, &raw, 2).unwrap()));
        let monitor = Arc::new(Monitor::default());
        let tag = [42; 32];
        path.observe = Some(Route::new(
            tag,
            (path.host.as_str().into(), Some(path.pin)),
            None,
            monitor.clone(),
        ));
        let peer = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut io = tls.accept(tcp).await.unwrap();
            assert_eq!(io.get_ref().1.server_name(), Some("test-proxy.invalid"));
            let headers = head(&mut io).await;
            assert!(headers.starts_with("connect 1.1.1.1:443 http/1.1"));
            assert!(headers.contains("\r\nproxy-authorization: basic "));
            assert!(!headers.contains("fixture-supplier"));
            if reject {
                io.write_all(b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\n\r\n")
                    .await
                    .unwrap();
                io.flush().await.unwrap();
            } else {
                io.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await
                    .unwrap();
                io.flush().await.unwrap();
                supplier(tls, Box::new(io), false).await;
            }
            assert!(
                timeout(Duration::from_millis(60), listener.accept())
                    .await
                    .is_err()
            );
        });
        let result = path.send(request(&path)).await;
        let summary = monitor.summary();
        let load = &summary[hex::encode(tag)];
        assert!(load["connect_ms"].is_number());
        assert_eq!(load["tunnel_ms"].is_number(), !reject);
        assert_eq!(load["tls_ms"].is_number(), !reject);
        assert!(load.get("down_bps").is_none());
        if reject {
            assert!(result.is_err());
        } else {
            assert_eq!(result.unwrap().bytes().await.unwrap(), "data: ok\n\n");
        }
        timeout(Duration::from_secs(2), peer)
            .await
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
async fn worker_holds_slot_through_supplier_stream_and_never_replays_partial_output() {
    for partial in [false, true] {
        let (mut path, tls) = fixture();
        let sends = Arc::new(AtomicUsize::new(0));
        let counter = sends.clone();
        let (local, remote) = tokio::io::duplex(65536);
        let server = tokio::spawn(async move {
            let handler = service_fn(move |req: Request<hyper::body::Incoming>| {
                assert_eq!(req.method(), hyper::Method::CONNECT);
                assert_eq!(req.uri().authority().unwrap().as_str(), "1.1.1.1:443");
                assert!(!req.headers().contains_key(header::AUTHORIZATION));
                assert_eq!(counter.fetch_add(1, SeqCst), 0);
                let tls = tls.clone();
                tokio::spawn(async move {
                    let io = hyper::upgrade::on(req).await.unwrap();
                    supplier(tls, Box::new(TokioIo::new(io)), partial).await;
                });
                async { Ok::<_, io::Error>(Response::new(Empty::<Bytes>::new())) }
            });
            let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                .serve_connection(TokioIo::new(remote), handler)
                .await;
        });
        let (tx, driver) =
            hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(local))
                .await
                .unwrap();
        let task = tokio::spawn(driver);
        let pool = crate::inference::workers::fixture_pool(tx, path.pin);
        path.workers = Some(pool.clone());
        let response = path.send(request(&path)).await.unwrap();
        assert!(pool.https(path.pin).is_none());
        let bytes = response.bytes().await;
        if partial {
            assert!(bytes.is_err());
        } else {
            assert_eq!(bytes.unwrap(), "data: ok\n\n");
        }
        assert_eq!(sends.load(SeqCst), 1);
        assert!(pool.https(path.pin).is_some());
        task.abort();
        server.abort();
    }
}
