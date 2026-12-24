//! Long-lived application listeners share the sign-in transport, not its forwarding policy.
use super::{
    HEADER_LIMIT, ProxyBridge, SignInProxyPlan, Tunnel, Upstream, invalid_proxy, read_http_head,
    rewrite_proxy_request, sign_in_proxy_plan, status_code, write_gateway_error,
};
use crate::{launcher::settings::Application, local_pool::error::LocalPoolError};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::{io::AsyncWriteExt, net::TcpStream, sync::oneshot, time::timeout};
use zeroize::Zeroizing;

mod diagnostics;
pub(crate) use diagnostics::ConnectionCheck;

const MAX_CLIENTS: usize = 96;
const ESTABLISHED: u8 = 1;
const FAILED: u8 = 2;

pub(crate) struct ApplicationBridge {
    listener: ProxyBridge,
    last_result: Arc<AtomicU8>,
}

struct Route {
    application: Application,
    upstream: Upstream,
    authorization: Option<Zeroizing<String>>,
    last_result: Arc<AtomicU8>,
}

impl Route {
    fn new(application: Application, url: &str) -> Result<Self, LocalPoolError> {
        let (upstream, authorization) = match sign_in_proxy_plan(Some(url))? {
            SignInProxyPlan::Direct => return Err(invalid_proxy()),
            SignInProxyPlan::Http(url) => {
                let host = url.host().ok_or_else(invalid_proxy)?.to_string();
                let port = url.port_or_known_default().ok_or_else(invalid_proxy)?;
                (
                    Upstream::new(host.trim_matches(['[', ']']), port, false)?,
                    None,
                )
            }
            SignInProxyPlan::Bridge {
                host,
                port,
                tls,
                authorization,
            } => (Upstream::new(&host, port, tls)?, authorization),
        };
        Ok(Self {
            application,
            upstream,
            authorization,
            last_result: Arc::new(AtomicU8::new(0)),
        })
    }
}

impl ApplicationBridge {
    pub(crate) fn start(application: Application, url: &str) -> Result<Self, LocalPoolError> {
        let route = Arc::new(Route::new(application, url)?);
        // Bind before spawning the client, even from a synchronous profile restore.
        let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(LocalPoolError::io)?;
        socket.set_nonblocking(true).map_err(LocalPoolError::io)?;
        let local_address = socket.local_addr().map_err(LocalPoolError::io)?;
        let (shutdown, mut receiver) = oneshot::channel();
        let last_result = route.last_result.clone();
        tauri::async_runtime::spawn(async move {
            let Ok(listener) = tokio::net::TcpListener::from_std(socket) else {
                route.last_result.store(FAILED, Ordering::Relaxed);
                return;
            };
            let mut clients = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    _ = &mut receiver => break,
                    _ = clients.join_next(), if !clients.is_empty() => (),
                    accepted = listener.accept(), if clients.len() < MAX_CLIENTS => {
                        let Ok((stream, _)) = accepted else {
                            route.last_result.store(FAILED, Ordering::Relaxed);
                            break;
                        };
                        let route = route.clone();
                        clients.spawn(async move { route.forward(stream).await });
                    }
                }
            }
            // Dropping the JoinSet aborts established tunnels as well as pending handshakes.
        });
        Ok(Self {
            listener: ProxyBridge {
                shutdown: Some(shutdown),
                local_address,
            },
            last_result,
        })
    }

    pub(crate) fn address(&self) -> String {
        format!("http://{}", self.listener.local_address)
    }

    pub(crate) fn last_tunnel(&self) -> Option<bool> {
        match self.last_result.load(Ordering::Relaxed) {
            ESTABLISHED => Some(true),
            FAILED => Some(false),
            _ => None,
        }
    }
}

// Treat the entire loopback client as untrusted, including inherited tool environments.
// Only send a freshly constructed CONNECT to the authenticated upstream.
fn target(application: Application, head: &[u8]) -> Option<&str> {
    let line = std::str::from_utf8(head).ok()?.split_once("\r\n")?.0;
    let (authority, version) = line.strip_prefix("CONNECT ")?.split_once(' ')?;
    if !matches!(version, "HTTP/1.1" | "HTTP/1.0") {
        return None;
    }
    allowed_authority(application, authority)
}

fn allowed_authority(application: Application, authority: &str) -> Option<&str> {
    let host = authority.strip_suffix(":443")?;
    if host.len() > 253
        || !host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    {
        return None;
    }
    let domains: &[&str] = match application {
        Application::Chatgpt => &[
            "chatgpt.com",
            "openai.com",
            "oaistatic.com",
            "oaiusercontent.com",
        ],
        Application::ClaudeDesktop => &[
            "claude.ai",
            "claude.com",
            "anthropic.com",
            "claudeusercontent.com",
        ],
        Application::Opencode => &[
            "opencode.ai",
            "models.dev",
            "openai.com",
            "anthropic.com",
            "openrouter.ai",
        ],
    };
    let name = host.to_ascii_lowercase();
    if matches!(
        name.as_str(),
        "accounts.google.com"
            | "accounts.gstatic.com"
            | "ssl.gstatic.com"
            | "login.microsoftonline.com"
            | "login.live.com"
            | "appleid.apple.com"
            | "idmsa.apple.com"
            | "challenges.cloudflare.com"
    ) {
        return Some(authority);
    }
    domains
        .iter()
        .any(|domain| {
            name == *domain
                || name
                    .strip_suffix(domain)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
        .then_some(authority)
}

impl Route {
    async fn negotiate(
        &self,
        upstream: &mut Box<dyn Tunnel>,
        authority: &str,
    ) -> io::Result<(Vec<u8>, Vec<u8>)> {
        let clean = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n");
        let request = Zeroizing::new(rewrite_proxy_request(
            clean.as_bytes(),
            self.authorization.as_deref().map(String::as_str),
        )?);
        upstream.write_all(&request).await?;
        read_http_head(upstream, HEADER_LIMIT).await
    }

    async fn tunnel(&self, authority: &str) -> io::Result<(Box<dyn Tunnel>, Vec<u8>)> {
        let mut upstream = self.upstream.connect().await?;
        let (head, extra) = self.negotiate(&mut upstream, authority).await?;
        if status_code(&head) != Some(200) {
            return Err(io::ErrorKind::ConnectionRefused.into());
        }
        Ok((upstream, extra))
    }

    async fn forward(&self, mut client: TcpStream) -> io::Result<()> {
        let (head, rest) = timeout(
            Duration::from_secs(8),
            read_http_head(&mut client, HEADER_LIMIT),
        )
        .await??;
        let Some(authority) = target(self.application, &head) else {
            return client
                .write_all(
                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
        };
        let Ok(Ok((mut upstream, extra))) =
            timeout(Duration::from_secs(20), self.tunnel(authority)).await
        else {
            self.last_result.store(FAILED, Ordering::Relaxed);
            return write_gateway_error(&mut client).await;
        };
        self.last_result.store(ESTABLISHED, Ordering::Relaxed);
        client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await?;
        client.write_all(&extra).await?;
        upstream.write_all(&rest).await?;
        tokio::io::copy_bidirectional(&mut client, &mut upstream).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::AsyncReadExt, net::TcpListener};

    #[test]
    fn clients_have_distinct_scopes_and_only_https_authorities() {
        for text in [
            "GET http://chatgpt.com/ HTTP/1.1",
            "CONNECT chatgpt.com:80 HTTP/1.1",
            "CONNECT chatgpt.com.other.test:443 HTTP/1.1",
            "CONNECT fakechatgpt.com:443 HTTP/1.1",
            "CONNECT user@chatgpt.com:443 HTTP/1.1",
            "CONNECT a..chatgpt.com:443 HTTP/1.1",
            "CONNECT 127.0.0.1:443 HTTP/1.1",
            "CONNECT claude.ai:443 HTTP/1.1",
        ] {
            let head = format!("{text}\r\n\r\n");
            assert_eq!(target(Application::Chatgpt, head.as_bytes()), None);
        }
        let head = b"CONNECT api.anthropic.com:443 HTTP/1.1\r\n\r\n";
        assert_eq!(
            target(Application::ClaudeDesktop, head),
            Some("api.anthropic.com:443")
        );
        assert_eq!(target(Application::Chatgpt, head), None);
        let head = b"CONNECT opencode.ai:443 HTTP/1.1\r\n\r\n";
        assert!(target(Application::Opencode, head).is_some());
        assert!(target(Application::ClaudeDesktop, head).is_none());
    }

    #[tokio::test]
    async fn application_bridge_authenticates_only_an_allowed_tunnel_and_revokes_live_copies() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://user:pass@{}", server.local_addr().unwrap());
        let bridge = ApplicationBridge::start(Application::Chatgpt, &url).unwrap();
        let address = bridge.listener.local_address;
        assert!(address.ip().is_loopback());
        assert!(!bridge.address().contains('@'));
        let mut rejected = TcpStream::connect(address).await.unwrap();
        rejected
            .write_all(b"CONNECT unrelated.test:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let (response, _) = read_http_head(&mut rejected, HEADER_LIMIT).await.unwrap();
        assert_eq!(status_code(&response), Some(403));
        assert_eq!(bridge.last_tunnel(), None);

        let mut client = TcpStream::connect(address).await.unwrap();
        client.write_all(b"CONNECT api.openai.com:443 HTTP/1.1\r\nHost: other.test\r\nProxy-Authorization: Basic spoof\r\nCookie: private\r\n\r\nZ").await.unwrap();
        let (mut upstream, _) = timeout(Duration::from_secs(3), server.accept())
            .await
            .unwrap()
            .unwrap();
        let (request, rest) = read_http_head(&mut upstream, HEADER_LIMIT).await.unwrap();
        assert_eq!(request, b"CONNECT api.openai.com:443 HTTP/1.1\r\nProxy-Authorization: Basic dXNlcjpwYXNz\r\nHost: api.openai.com:443\r\n\r\n");
        assert!(rest.is_empty());
        upstream
            .write_all(b"HTTP/1.1 200 OK\r\n\r\n")
            .await
            .unwrap();
        assert_eq!(
            status_code(&read_http_head(&mut client, HEADER_LIMIT).await.unwrap().0),
            Some(200)
        );
        assert_eq!(upstream.read_u8().await.unwrap(), b'Z');
        assert_eq!(bridge.last_tunnel(), Some(true));
        drop(bridge);
        let eof = timeout(Duration::from_secs(3), upstream.read_u8())
            .await
            .unwrap();
        assert!(eof.is_err());
    }

    #[tokio::test]
    async fn upstream_rejection_never_reaches_client_as_a_challenge_or_success() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let bridge = ApplicationBridge::start(Application::Chatgpt, &url).unwrap();
        let mut client = TcpStream::connect(bridge.listener.local_address)
            .await
            .unwrap();
        client
            .write_all(b"CONNECT chatgpt.com:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let (mut upstream, _) = timeout(Duration::from_secs(3), server.accept())
            .await
            .unwrap()
            .unwrap();
        let _ = read_http_head(&mut upstream, HEADER_LIMIT).await.unwrap();
        upstream
            .write_all(b"HTTP/1.1 407 Denied\r\nProxy-Authenticate: private\r\n\r\n")
            .await
            .unwrap();
        let (response, _) = read_http_head(&mut client, HEADER_LIMIT).await.unwrap();
        assert_eq!(status_code(&response), Some(502));
        assert!(!String::from_utf8(response).unwrap().contains("private"));
        assert_eq!(bridge.last_tunnel(), Some(false));
    }
}
