//! Explicit, anonymous checks of the selected proxy, independent of live bridge activity.
use super::super::{ServerName, TlsConnector, platform_tls, rustls};
use super::{
    Application, HEADER_LIMIT, LocalPoolError, Route, TcpStream, allowed_authority, read_http_head,
};
use serde::Serialize;
use std::{io, net::IpAddr, time::Duration};
use tokio::{io::AsyncWriteExt, net::lookup_host, time::timeout};
use tokio_tungstenite::{client_async, tungstenite::Error as WsError};

const PROBE_LIMIT: Duration = Duration::from_secs(10);

#[derive(Serialize)]
pub(crate) struct ConnectionCheck {
    route: Interface,
    https: Probe,
    websocket: Option<Probe>,
    failed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Interface {
    Local,
    Tunnel,
    Network,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Dns,
    Tcp,
    ProxyTls,
    Connect,
    ServiceTls,
    Https,
    Upgrade,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    Ok,
    Timeout,
    Refused,
    Closed,
    Certificate,
    Invalid,
    Unavailable,
    Auth,
    Rejected,
    Unconfirmed,
}

#[derive(Serialize)]
struct Probe {
    stage: Stage,
    reason: Reason,
    http: Option<u16>,
    #[serde(skip)]
    local: Option<IpAddr>,
}

struct Destination {
    host: &'static str,
    websocket_path: Option<&'static str>,
}

fn destinations(application: Application) -> [Destination; 2] {
    let (site, ws, path) = match application {
        Application::Chatgpt => ("chatgpt.com", "ws.chatgpt.com", "/"),
        Application::ClaudeDesktop => ("claude.ai", "bridge.claudeusercontent.com", "/"),
        Application::Opencode => (
            "opencode.ai",
            "opencode.ai",
            "/inference/openai/v1/responses",
        ),
    };
    [
        Destination {
            host: site,
            websocket_path: None,
        },
        Destination {
            host: ws,
            websocket_path: Some(path),
        },
    ]
}

impl ConnectionCheck {
    pub(crate) async fn run(application: Application, url: &str) -> Result<Self, LocalPoolError> {
        let route = Route::new(application, url)?;
        let tls = platform_tls()?;
        Ok(Self::probe(&route, &tls, PROBE_LIMIT).await)
    }

    async fn probe(route: &Route, tls: &TlsConnector, limit: Duration) -> Self {
        let [site, ws] = destinations(route.application);
        let https = Probe::run(route, site, tls, limit).await;
        // Do not retry proxy credentials or a failed connection to the proxy itself.
        let websocket = match https.stage {
            Stage::Dns | Stage::Tcp | Stage::ProxyTls => None,
            Stage::Connect if https.http.is_none() || https.http == Some(407) => None,
            _ => Some(Probe::run(route, ws, tls, limit).await),
        };
        let second = websocket.as_ref().and_then(|probe| probe.local);
        let route = match https.local {
            Some(ip) if second.is_none_or(|other| other == ip) => interface_for(ip).await,
            _ => Interface::Unknown,
        };
        let failed = https.reason != Reason::Ok
            || websocket
                .as_ref()
                .is_some_and(|ws| !matches!(ws.reason, Reason::Ok | Reason::Unconfirmed));
        Self {
            route,
            https,
            websocket,
            failed,
        }
    }
}

impl Probe {
    async fn run(route: &Route, dest: Destination, tls: &TlsConnector, limit: Duration) -> Self {
        let mut probe = Self {
            stage: Stage::Dns,
            reason: Reason::Unavailable,
            http: None,
            local: None,
        };
        probe.reason = match timeout(limit, probe.request(route, dest, tls)).await {
            Ok(Ok(reason)) => reason,
            Ok(Err(error)) => io_reason(&error),
            Err(_) => Reason::Timeout,
        };
        probe
    }

    async fn request(
        &mut self,
        route: &Route,
        dest: Destination,
        tls: &TlsConnector,
    ) -> io::Result<Reason> {
        let host = dest.host;
        let authority = format!("{host}:443");
        let authority =
            allowed_authority(route.application, &authority).ok_or(io::ErrorKind::InvalidInput)?;
        let proxy = &route.upstream;
        let addresses: Vec<_> = lookup_host((proxy.host.as_str(), proxy.port))
            .await?
            .collect();
        if addresses.is_empty() {
            return Ok(Reason::Unavailable);
        }
        self.stage = Stage::Tcp;
        let tcp = TcpStream::connect(addresses.as_slice()).await?;
        self.local = tcp
            .local_addr()
            .ok()
            .map(|address| address.ip().to_canonical());
        self.stage = Stage::ProxyTls;
        let mut stream = proxy.wrap(tcp).await?;
        self.stage = Stage::Connect;
        let (response, extra) = route.negotiate(&mut stream, authority).await?;
        let code = http_status(&response)?;
        if code != 200 {
            self.http = Some(code);
            return Ok(if code == 407 {
                Reason::Auth
            } else {
                Reason::Rejected
            });
        }
        if !extra.is_empty() {
            return Ok(Reason::Invalid);
        }
        self.stage = Stage::ServiceTls;
        let name = ServerName::try_from(host).map_err(|_| io::ErrorKind::InvalidInput)?;
        let mut stream = tls.connect(name, stream).await?;
        if let Some(path) = dest.websocket_path {
            self.stage = Stage::Upgrade;
            // client_async verifies 101, Upgrade, Connection and Sec-WebSocket-Accept.
            // Use only the existing TLS stream. No redirects, cookies or application frames.
            match client_async(format!("wss://{host}{path}"), stream).await {
                Ok(_) => Ok(Reason::Ok),
                Err(WsError::Http(response)) => {
                    self.http = Some(response.status().as_u16());
                    Ok(Reason::Unconfirmed)
                }
                Err(WsError::Io(error)) => Err(error),
                Err(_) => Ok(Reason::Invalid),
            }
        } else {
            self.stage = Stage::Https;
            let request = format!("HEAD / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
            stream.write_all(request.as_bytes()).await?;
            let (head, _) = read_http_head(&mut stream, HEADER_LIMIT).await?;
            let code = http_status(&head)?;
            self.http = Some(code);
            Ok(if code < 400 {
                Reason::Ok
            } else {
                Reason::Rejected
            })
        }
    }
}

fn http_status(head: &[u8]) -> io::Result<u16> {
    let mut headers = [httparse::EMPTY_HEADER; 128];
    let mut response = httparse::Response::new(&mut headers);
    if !matches!(response.parse(head), Ok(httparse::Status::Complete(_))) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    response
        .code
        .filter(|code| (200..600).contains(code))
        .ok_or(io::ErrorKind::InvalidData.into())
}

fn io_reason(error: &io::Error) -> Reason {
    if matches!(
        error
            .get_ref()
            .and_then(|source| source.downcast_ref::<rustls::Error>()),
        Some(rustls::Error::InvalidCertificate(_))
    ) {
        return Reason::Certificate;
    }
    match error.kind() {
        io::ErrorKind::TimedOut => Reason::Timeout,
        io::ErrorKind::ConnectionRefused => Reason::Refused,
        io::ErrorKind::UnexpectedEof
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::BrokenPipe
        | io::ErrorKind::ConnectionAborted => Reason::Closed,
        io::ErrorKind::InvalidData => Reason::Invalid,
        _ => Reason::Unavailable,
    }
}

async fn interface_for(local: IpAddr) -> Interface {
    if local.is_loopback() {
        return Interface::Local;
    }
    // Match the actual socket, not the default route or an inventory of active VPNs.
    // Names are hints only; neither names nor addresses leave the native process.
    let lookup = tokio::task::spawn_blocking(move || {
        let interfaces = if_addrs::get_if_addrs().ok()?;
        let mut matches = interfaces
            .iter()
            .filter(|item| item.ip().to_canonical() == local);
        let item = matches.next()?;
        matches
            .next()
            .is_none()
            .then(|| classify(&item.name, item.is_p2p()))
    });
    match timeout(Duration::from_secs(1), lookup).await {
        Ok(Ok(Some(interface))) => interface,
        _ => Interface::Unknown,
    }
}

fn classify(name: &str, point_to_point: bool) -> Interface {
    const TUNNELS: &[&str] = &[
        "vpn",
        "v2ray",
        "sing-box",
        "singbox",
        "wintun",
        "wireguard",
        "tailscale",
        "clash",
    ];
    const NETWORKS: &[&str] = &[
        "wi-fi",
        "wifi",
        "wlan",
        "eth",
        "enp",
        "ens",
        "eno",
        "wlp",
        "wlx",
        "беспроводная сеть",
    ];
    let name = name.to_lowercase();
    if point_to_point
        || TUNNELS.iter().any(|marker| name.contains(marker))
        || ["tun", "utun", "tap", "wg", "ppp"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
    {
        Interface::Tunnel
    } else if NETWORKS.iter().any(|prefix| name.starts_with(prefix))
        || name
            .strip_prefix("en")
            .is_some_and(|suffix| suffix.parse::<u32>().is_ok())
    {
        Interface::Network
    } else {
        Interface::Unknown
    }
}

#[cfg(test)]
mod tests;
