use crate::local_pool::error::{ErrorCode, LocalPoolError};
use base64::{Engine, engine::general_purpose::STANDARD};
use rustls_platform_verifier::BuilderVerifierExt;
use std::{fmt, io, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    sync::oneshot,
};
use tokio_rustls::{
    TlsConnector,
    rustls::{self, pki_types::ServerName},
};
use url::{Host, Url};
use zenith_relay_core::proxy::parse_proxy_url;
use zeroize::Zeroizing;

const HEADER_LIMIT: usize = 16 * 1024;

pub(crate) mod application;

enum SignInProxyPlan {
    Direct,
    Http(Url),
    Bridge {
        host: String,
        port: u16,
        tls: bool,
        authorization: Option<Zeroizing<String>>,
    },
}

impl fmt::Debug for SignInProxyPlan {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Direct => formatter.write_str("Direct"),
            Self::Http(url) => formatter.debug_tuple("Http").field(&url.as_str()).finish(),
            Self::Bridge { host, port, .. } => formatter
                .debug_struct("Bridge")
                .field("host", host)
                .field("port", port)
                .field("credentials", &"[redacted]")
                .finish(),
        }
    }
}

pub(super) struct ProxyBridge {
    shutdown: Option<oneshot::Sender<()>>,
    local_address: SocketAddr,
}

impl fmt::Debug for ProxyBridge {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ProxyBridge([redacted])")
    }
}

impl Drop for ProxyBridge {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
    }
}

pub(super) async fn webview_proxy(
    proxy_url: Option<&str>,
) -> Result<(Option<Url>, Option<ProxyBridge>), LocalPoolError> {
    match sign_in_proxy_plan(proxy_url)? {
        SignInProxyPlan::Direct => Ok((None, None)),
        SignInProxyPlan::Http(url) => {
            let host = url.host().ok_or_else(invalid_proxy)?.to_string();
            let port = url.port_or_known_default().ok_or_else(invalid_proxy)?;
            Upstream::new(host.trim_matches(['[', ']']), port, false)?
                .probe()
                .await?;
            Ok((Some(url), None))
        }
        SignInProxyPlan::Bridge {
            host,
            port,
            tls,
            authorization,
        } => {
            let upstream = Upstream::new(&host, port, tls)?;
            upstream.probe().await?;
            let bridge = ProxyBridge::start(upstream, authorization).await?;
            let url = Url::parse(&format!("http://{}/", bridge.local_address))
                .map_err(|_| invalid_proxy())?;
            Ok((Some(url), Some(bridge)))
        }
    }
}

trait Tunnel: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Tunnel for T {}

struct Upstream {
    host: String,
    port: u16,
    tls: Option<TlsConnector>,
}

fn platform_tls() -> Result<TlsConnector, LocalPoolError> {
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|_| invalid_proxy())?
    .with_platform_verifier()
    .map_err(|_| invalid_proxy())?
    .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

impl Upstream {
    fn new(host: &str, port: u16, tls: bool) -> Result<Self, LocalPoolError> {
        let tls = tls.then(platform_tls).transpose()?;
        Ok(Self {
            host: host.to_owned(),
            port,
            tls,
        })
    }

    async fn connect(&self) -> io::Result<Box<dyn Tunnel>> {
        let tcp = TcpStream::connect((self.host.as_str(), self.port)).await?;
        self.wrap(tcp).await
    }

    async fn wrap(&self, tcp: TcpStream) -> io::Result<Box<dyn Tunnel>> {
        if let Some(tls) = &self.tls {
            let name = ServerName::try_from(self.host.clone())
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
            return Ok(Box::new(tls.connect(name, tcp).await?));
        }
        Ok(Box::new(tcp))
    }

    // Validate the endpoint before opening a view and again on every connection.
    // Never send proxy credentials in the probe or fall back to plaintext.
    async fn probe(&self) -> Result<(), LocalPoolError> {
        match tokio::time::timeout(Duration::from_secs(5), self.connect()).await {
            Ok(Ok(_)) => Ok(()),
            _ => Err(LocalPoolError::invalid_state(
                "The sign-in proxy is unavailable. Check the connection and certificate.",
            )),
        }
    }
}

fn sign_in_proxy_plan(proxy_url: Option<&str>) -> Result<SignInProxyPlan, LocalPoolError> {
    let Some(proxy_url) = proxy_url
        .map(str::trim)
        .filter(|proxy_url_text| !proxy_url_text.is_empty())
    else {
        return Ok(SignInProxyPlan::Direct);
    };
    let url = parse_proxy_url(proxy_url).map_err(|_| invalid_proxy())?;
    let tls = url.scheme() == "https";
    let username = url.username();
    let password = url.password();
    let authorization = if username.is_empty() && password.is_none() {
        if !tls {
            return Ok(SignInProxyPlan::Http(url));
        }
        None
    } else {
        let decode = |s: &str| -> Result<Zeroizing<String>, LocalPoolError> {
            let value = percent_encoding::percent_decode_str(s)
                .decode_utf8()
                .map_err(|_| invalid_proxy())?;
            if value.is_empty() || value.chars().any(char::is_control) {
                return Err(invalid_proxy());
            }
            Ok(Zeroizing::new(value.into_owned()))
        };
        let username = decode(username)?;
        let password = decode(password.ok_or_else(invalid_proxy)?)?;
        if username.contains(':') {
            return Err(invalid_proxy());
        }
        let pair = Zeroizing::new(format!("{}:{}", username.as_str(), password.as_str()));
        Some(Zeroizing::new(STANDARD.encode(pair.as_bytes())))
    };
    let host = match url.host().ok_or_else(invalid_proxy)? {
        Host::Domain(domain) => domain.to_owned(),
        Host::Ipv4(address) => address.to_string(),
        Host::Ipv6(address) => address.to_string(),
    };
    Ok(SignInProxyPlan::Bridge {
        host,
        port: url.port().ok_or_else(invalid_proxy)?,
        tls,
        authorization,
    })
}

fn invalid_proxy() -> LocalPoolError {
    LocalPoolError::new(ErrorCode::InvalidState, "stored proxy URL is invalid")
}

impl ProxyBridge {
    async fn start(
        upstream: Upstream,
        authorization: Option<Zeroizing<String>>,
    ) -> Result<Self, LocalPoolError> {
        let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .map_err(|_| super::window_prepare_error())?;
        let local_address = listener
            .local_addr()
            .map_err(|_| super::window_prepare_error())?;
        let (shutdown, receiver) = oneshot::channel();
        tokio::spawn(async move {
            run_proxy_bridge(listener, receiver, Arc::new(upstream), authorization).await;
        });
        Ok(Self {
            shutdown: Some(shutdown),
            local_address,
        })
    }
}

async fn run_proxy_bridge(
    listener: tokio::net::TcpListener,
    mut shutdown: oneshot::Receiver<()>,
    upstream: Arc<Upstream>,
    authorization: Option<Zeroizing<String>>,
) {
    let mut clients = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            _ = clients.join_next(), if !clients.is_empty() => (),
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { break };
                let upstream = upstream.clone();
                let authorization = authorization.clone();
                clients.spawn(async move {
                    let _ = handle_proxy_client(stream, &upstream, authorization.as_deref().map(String::as_str)).await;
                });
            }
        }
    }
}

async fn handle_proxy_client(
    mut client: TcpStream,
    endpoint: &Upstream,
    authorization: Option<&str>,
) -> io::Result<()> {
    let (head, rest) = read_http_head(&mut client, HEADER_LIMIT).await?;
    let request = Zeroizing::new(rewrite_proxy_request(&head, authorization)?);
    let connect = is_connect_request(&head);
    let mut upstream = match tokio::time::timeout(Duration::from_secs(20), endpoint.connect()).await
    {
        Ok(Ok(stream)) => stream,
        _ => {
            write_gateway_error(&mut client).await?;
            return Ok(());
        }
    };
    upstream.write_all(&request).await?;
    if !rest.is_empty() {
        upstream.write_all(&rest).await?;
    }
    if connect {
        let (status, extra) = read_http_head(&mut upstream, HEADER_LIMIT).await?;
        if status_code(&status) != Some(200) {
            write_gateway_error(&mut client).await?;
            return Ok(());
        }
        client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await?;
        if !extra.is_empty() {
            client.write_all(&extra).await?;
        }
    }
    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    Ok(())
}

fn rewrite_proxy_request(head: &[u8], authorization: Option<&str>) -> io::Result<Vec<u8>> {
    let text = std::str::from_utf8(head)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "proxy header is invalid"))?;
    let mut lines = text.split("\r\n");
    let request = lines
        .next()
        .filter(|line| !line.is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "proxy request is empty"))?;
    let mut rewritten_request =
        Vec::with_capacity(head.len() + authorization.map_or(0, str::len) + 32);
    rewritten_request.extend_from_slice(request.as_bytes());
    if let Some(authorization) = authorization {
        rewritten_request.extend_from_slice(b"\r\nProxy-Authorization: Basic ");
        rewritten_request.extend_from_slice(authorization.as_bytes());
    }
    rewritten_request.extend_from_slice(b"\r\n");
    for line in lines {
        if line.is_empty() {
            break;
        }
        if !line
            .to_ascii_lowercase()
            .starts_with("proxy-authorization:")
        {
            rewritten_request.extend_from_slice(line.as_bytes());
            rewritten_request.extend_from_slice(b"\r\n");
        }
    }
    rewritten_request.extend_from_slice(b"\r\n");
    Ok(rewritten_request)
}

fn is_connect_request(head: &[u8]) -> bool {
    head.len() >= 8 && head[..8].eq_ignore_ascii_case(b"CONNECT ")
}

fn status_code(head: &[u8]) -> Option<u16> {
    let text = std::str::from_utf8(head).ok()?;
    let line = text.split("\r\n").next()?;
    line.split_whitespace().nth(1)?.parse().ok()
}

async fn write_gateway_error(stream: &mut TcpStream) -> io::Result<()> {
    stream
        .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await
}

async fn read_http_head(
    stream: &mut (impl AsyncRead + Unpin),
    limit: usize,
) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 1024];
    loop {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "proxy header ended",
            ));
        }
        if buffer.len().saturating_add(read) > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "proxy header is too large",
            ));
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(end) = header_end(&buffer) {
            let rest = buffer.split_off(end);
            return Ok((buffer, rest));
        }
    }
}

fn header_end(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_plan_keeps_credentials_out_of_the_webview_url_and_errors() {
        assert!(matches!(
            sign_in_proxy_plan(None).unwrap(),
            SignInProxyPlan::Direct
        ));

        let direct = sign_in_proxy_plan(Some("http://proxy.example:8080")).unwrap();
        assert!(matches!(direct, SignInProxyPlan::Http(_)));
        let SignInProxyPlan::Http(url) = direct else {
            return;
        };
        assert_eq!(url.as_str(), "http://proxy.example:8080/");
        assert!(url.username().is_empty());
        assert!(url.password().is_none());

        let bridged =
            sign_in_proxy_plan(Some("proxy.example:8080:login-name:secret-value")).unwrap();
        let rendered = format!("{bridged:?}");
        assert!(!rendered.contains("login-name"));
        assert!(!rendered.contains("secret-value"));
        assert!(matches!(
            bridged,
            SignInProxyPlan::Bridge {
                host,
                port: 8080,
                tls: false,
                authorization: Some(header),
            } if host == "proxy.example" && *header == STANDARD.encode("login-name:secret-value")
        ));

        let secured = sign_in_proxy_plan(Some(
            "https://login-name:secret-value%23@proxy.example:8443",
        ))
        .unwrap();
        let rendered = format!("{secured:?}");
        assert!(!rendered.contains("login-name"));
        assert!(!rendered.contains("secret-value"));
        assert!(
            matches!(secured, SignInProxyPlan::Bridge { tls: true, authorization: Some(value), .. }
            if *value == STANDARD.encode("login-name:secret-value#"))
        );
        assert!(matches!(
            sign_in_proxy_plan(Some("https://proxy.example:8443")).unwrap(),
            SignInProxyPlan::Bridge {
                tls: true,
                authorization: None,
                ..
            }
        ));
        let head = rewrite_proxy_request(
            b"CONNECT example.test:443 HTTP/1.1\r\nProxy-Authorization: Basic unwanted\r\n\r\n",
            None,
        )
        .unwrap();
        assert_eq!(head, b"CONNECT example.test:443 HTTP/1.1\r\n\r\n");
        assert!(sign_in_proxy_plan(Some("http://login-name@proxy.example:8080")).is_err());
    }

    #[test]
    fn ipv6_has_brackets_in_the_webview_url_but_not_the_bridge_host() {
        assert!(matches!(
            sign_in_proxy_plan(Some("http://[2001:db8::1]:8080")).unwrap(),
            SignInProxyPlan::Http(url) if url.as_str() == "http://[2001:db8::1]:8080/"
        ));
        assert!(matches!(
            sign_in_proxy_plan(Some("http://user:pass@[2001:db8::1]:8080")).unwrap(),
            SignInProxyPlan::Bridge { host, port: 8080, .. } if host == "2001:db8::1"
        ));
    }

    #[tokio::test]
    async fn unreachable_required_proxy_never_opens_a_direct_window_or_a_local_bridge() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let url = format!("http://{address}");
        assert!(webview_proxy(Some(&url)).await.unwrap().0.is_some());
        drop(listener);
        for auth in ["", "fixture:synthetic@"] {
            let url = format!("http://{auth}{address}");
            let error = webview_proxy(Some(&url)).await.unwrap_err();
            assert!(!error.to_string().contains("synthetic"));
        }
        assert!(webview_proxy(None).await.unwrap().0.is_none());
    }

    #[tokio::test]
    async fn tls_checks_trust_and_hostname_before_authorizing_the_proxy() {
        let leaf = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
        let der = leaf.cert.der().clone();
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(leaf.signing_key.serialize_der());
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let server = rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![der.clone()], key.into())
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let served = tokio::spawn(async move {
            for _ in 0..2 {
                let (tcp, _) = listener.accept().await.unwrap();
                assert!(acceptor.accept(tcp).await.is_err());
            }
            let (tcp, _) = listener.accept().await.unwrap();
            let mut tls = acceptor.accept(tcp).await.unwrap();
            let (head, _) = read_http_head(&mut tls, HEADER_LIMIT).await.unwrap();
            tls.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
            String::from_utf8(head).unwrap()
        });
        let url = format!("https://fixture:synthetic@{addr}");
        assert!(webview_proxy(Some(&url)).await.is_err());
        let mut roots = rustls::RootCertStore::empty();
        roots.add(der).unwrap();
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(config));
        let tcp = TcpStream::connect(addr).await.unwrap();
        assert!(
            connector
                .connect(ServerName::try_from("wrong.test").unwrap(), tcp)
                .await
                .is_err()
        );
        let upstream = Upstream {
            host: addr.ip().to_string(),
            port: addr.port(),
            tls: Some(connector),
        };
        let bridge = ProxyBridge::start(
            upstream,
            Some(Zeroizing::new(STANDARD.encode("fixture:synthetic"))),
        )
        .await
        .unwrap();
        let mut client = TcpStream::connect(bridge.local_address).await.unwrap();
        client
            .write_all(b"CONNECT example.test:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let (head, _) = read_http_head(&mut client, HEADER_LIMIT).await.unwrap();
        assert_eq!(status_code(&head), Some(200));
        assert!(served.await.unwrap().contains(&format!(
            "Proxy-Authorization: Basic {}",
            STANDARD.encode("fixture:synthetic")
        )));
    }

    #[tokio::test]
    async fn authenticated_bridge_adds_proxy_authorization_and_hides_upstream_failures() {
        let (sender, receiver) = oneshot::channel();
        let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (head, rest) = read_http_head(&mut socket, HEADER_LIMIT).await.unwrap();
            let _ = sender.send(String::from_utf8(head).unwrap());
            socket
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .unwrap();
            if rest.is_empty() {
                let mut byte = [0_u8; 1];
                socket.read_exact(&mut byte).await.unwrap();
                socket.write_all(&byte).await.unwrap();
            } else {
                socket.write_all(&rest).await.unwrap();
            }
        });

        let bridge = ProxyBridge::start(
            Upstream::new("127.0.0.1", address.port(), false).unwrap(),
            Some(Zeroizing::new(STANDARD.encode("user:pass"))),
        )
        .await
        .unwrap();
        assert!(!format!("{bridge:?}").contains("pass"));
        let mut client = TcpStream::connect(bridge.local_address).await.unwrap();
        client
            .write_all(b"CONNECT example.test:443 HTTP/1.1\r\nHost: example.test:443\r\n\r\nZ")
            .await
            .unwrap();
        let (response, extra) = read_http_head(&mut client, HEADER_LIMIT).await.unwrap();
        assert_eq!(status_code(&response), Some(200));
        let echoed = if extra.is_empty() {
            let mut byte = [0_u8; 1];
            client.read_exact(&mut byte).await.unwrap();
            byte[0]
        } else {
            extra[0]
        };
        assert_eq!(echoed, b'Z');
        let seen = receiver.await.unwrap();
        let expected = STANDARD.encode("user:pass");
        assert!(seen.starts_with("CONNECT example.test:443 "));
        assert!(seen.contains(&format!("Proxy-Authorization: Basic {expected}\r\n")));
        drop(bridge);

        let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = read_http_head(&mut socket, HEADER_LIMIT).await.unwrap();
            socket
                .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 12\r\n\r\nsecret-realm")
                .await
                .unwrap();
        });
        let bridge = ProxyBridge::start(
            Upstream::new("127.0.0.1", address.port(), false).unwrap(),
            Some(Zeroizing::new(STANDARD.encode("user:pass"))),
        )
        .await
        .unwrap();
        let mut client = TcpStream::connect(bridge.local_address).await.unwrap();
        client
            .write_all(b"CONNECT example.test:443 HTTP/1.1\r\nHost: example.test:443\r\n\r\n")
            .await
            .unwrap();
        let (response, extra) = read_http_head(&mut client, HEADER_LIMIT).await.unwrap();
        let rendered = String::from_utf8_lossy(&response);
        assert!(rendered.contains("502"));
        assert!(!rendered.contains("secret-realm"));
        assert!(!String::from_utf8_lossy(&extra).contains("secret-realm"));
    }
}
