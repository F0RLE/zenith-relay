//! Loopback-only TLS peer. CONNECT terminates here: no DNS, forwarding,
//! installed trust roots, application credentials or external accounts.
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio_rustls::rustls;

pub(crate) struct Request {
    pub headers: String,
    pub body: Vec<u8>,
}

impl Request {
    pub fn form(&self) -> BTreeMap<String, String> {
        url::form_urlencoded::parse(&self.body)
            .into_owned()
            .collect()
    }
}

async fn headers(io: &mut (impl AsyncRead + Unpin)) -> String {
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\r\n\r\n") {
        assert!(bytes.len() < 8192);
        bytes.push(io.read_u8().await.unwrap());
    }
    String::from_utf8(bytes).unwrap()
}

type Step = (&'static str, &'static str, u16, Value);
pub(crate) type WireStep = (String, String, u16, &'static str, Vec<u8>);

pub(crate) async fn peer(
    steps: Vec<Step>,
) -> (reqwest::Client, tokio::task::JoinHandle<Vec<Request>>) {
    serve(
        steps
            .into_iter()
            .map(|(host, action, status, body)| {
                (
                    host.to_owned(),
                    action.to_owned(),
                    status,
                    "application/json",
                    body.to_string(),
                )
            })
            .collect(),
    )
    .await
}

pub(crate) async fn serve(
    steps: Vec<(String, String, u16, &'static str, String)>,
) -> (reqwest::Client, tokio::task::JoinHandle<Vec<Request>>) {
    serve_with_headers(steps, "").await
}

pub(crate) async fn serve_with_headers(
    steps: Vec<(String, String, u16, &'static str, String)>,
    response_headers: &'static str,
) -> (reqwest::Client, tokio::task::JoinHandle<Vec<Request>>) {
    serve_bytes(
        steps
            .into_iter()
            .map(|(host, action, status, mime, body)| {
                (host, action, status, mime, body.into_bytes())
            })
            .collect(),
        response_headers,
    )
    .await
}

pub(crate) async fn serve_bytes(
    steps: Vec<WireStep>,
    response_headers: &'static str,
) -> (reqwest::Client, tokio::task::JoinHandle<Vec<Request>>) {
    serve_controlled(steps, response_headers, |_| async {}).await
}

pub(crate) async fn serve_controlled<F: Future<Output = ()> + Send>(
    steps: Vec<WireStep>,
    response_headers: &'static str,
    before_reply: impl FnMut(usize) -> F + Send + 'static,
) -> (reqwest::Client, tokio::task::JoinHandle<Vec<Request>>) {
    let names = steps.iter().map(|s| s.0.to_owned()).collect::<Vec<_>>();
    serve_script(
        names,
        std::future::ready(steps),
        response_headers,
        before_reply,
    )
    .await
}

/// Allow a test issuer to sign the nonce from the actual browser challenge.
/// The certificate and loopback-only client are fixed before the flow starts.
pub(crate) async fn serve_script<F: Future<Output = ()> + Send>(
    names: Vec<String>,
    script: impl Future<Output = Vec<WireStep>> + Send + 'static,
    response_headers: &'static str,
    before_reply: impl FnMut(usize) -> F + Send + 'static,
) -> (reqwest::Client, tokio::task::JoinHandle<Vec<Request>>) {
    serve_gated(names, script, response_headers, before_reply, None).await
}

/// Withhold the rest of one response until the downstream client reads its prefix.
pub(crate) struct ReplyGate {
    pub step: usize,
    pub offset: usize,
    pub resume: tokio::sync::oneshot::Receiver<()>,
}

pub(crate) async fn serve_gated<F: Future<Output = ()> + Send>(
    names: Vec<String>,
    script: impl Future<Output = Vec<WireStep>> + Send + 'static,
    response_headers: &'static str,
    before_reply: impl FnMut(usize) -> F + Send + 'static,
    gate: Option<ReplyGate>,
) -> (reqwest::Client, tokio::task::JoinHandle<Vec<Request>>) {
    let (client, _, _, server) =
        serve_gated_parts(names, script, response_headers, before_reply, gate).await;
    (client, server)
}

pub(crate) async fn serve_gated_parts<F: Future<Output = ()> + Send>(
    names: Vec<String>,
    script: impl Future<Output = Vec<WireStep>> + Send + 'static,
    response_headers: &'static str,
    mut before_reply: impl FnMut(usize) -> F + Send + 'static,
    mut gate: Option<ReplyGate>,
) -> (
    reqwest::Client,
    String,
    Vec<u8>,
    tokio::task::JoinHandle<Vec<Request>>,
) {
    let mut params = rcgen::CertificateParams::new(names.clone()).unwrap();
    params.distinguished_name.push(
        rcgen::DnType::CommonName,
        names
            .first()
            .cloned()
            .unwrap_or_else(|| "fixture".to_string()),
    );
    let signing_key = rcgen::KeyPair::generate().unwrap();
    let cert = params.self_signed(&signing_key).unwrap();
    let cert_der = cert.der().to_vec();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(signing_key.serialize_der());
    let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        super::fixture_crypto::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![cert.der().clone()], key.into())
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = format!("http://{}", listener.local_addr().unwrap());
    let client = reqwest::Client::builder()
        .no_proxy()
        .proxy(reqwest::Proxy::all(proxy.clone()).unwrap())
        .https_only(true)
        .http1_only()
        .tls_certs_only([reqwest::Certificate::from_der(cert.der()).unwrap()])
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        let steps = tokio::time::timeout(Duration::from_secs(15), script)
            .await
            .unwrap();
        for (domain, action, status, content_type, payload) in steps {
            let request = tokio::time::timeout(Duration::from_secs(15), async {
                let (mut io, remote) = listener.accept().await.unwrap();
                assert!(remote.ip().is_loopback());
                let connect = headers(&mut io).await;
                assert!(connect.starts_with(&format!("CONNECT {domain}:443 HTTP/1.1\r\n")));
                assert!(!connect.to_ascii_lowercase().contains("authorization:"));
                io.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await.unwrap();
                let mut io = acceptor.accept(io).await.unwrap();
                let head = headers(&mut io).await;
                assert!(head.starts_with(&format!("{action} HTTP/1.1\r\n")));
                let len = head.lines().find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                }).unwrap_or(0);
                assert!(len < 65536);
                let mut body = vec![0; len];
                io.read_exact(&mut body).await.unwrap();
                before_reply(requests.len()).await;
                let response = format!(
                    "HTTP/1.1 {status} Test\r\nConnection: close\r\n{response_headers}Content-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
                    payload.len()
                );
                io.write_all(response.as_bytes()).await.unwrap();
                let mut rest = payload.as_slice();
                if let Some(gate) = gate.take_if(|g| g.step == requests.len()) {
                    let (prefix, tail) = rest.split_at(gate.offset);
                    io.write_all(prefix).await.unwrap();
                    io.flush().await.unwrap();
                    gate.resume.await.unwrap();
                    rest = tail;
                }
                io.write_all(rest).await.unwrap();
                io.shutdown().await.unwrap();
                Request { headers: head, body }
            }).await.unwrap();
            requests.push(request);
        }
        assert!(gate.is_none(), "reply gate did not match a scripted step");
        requests
    });
    (client, proxy, cert_der, server)
}
