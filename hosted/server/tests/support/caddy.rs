use super::{Process, bundle, fixture_files};
use fixture_files::{FixturePath, executable};
use reqwest::{Certificate, Client};
use std::{
    fs,
    net::{Ipv4Addr, SocketAddr, TcpListener as PortReservation},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tokio::time::{sleep, timeout};

pub(super) struct Edge {
    _process: Process,
    _root: tempfile::TempDir,
    pub origin: String,
    pub http1: Client,
    pub http2: Client,
    pub log: PathBuf,
    #[cfg(any(feature = "openai-sdk-tests", feature = "native-sdk-tests"))]
    pub certificate: PathBuf,
}

pub(super) fn reserve() -> PortReservation {
    PortReservation::bind((Ipv4Addr::LOCALHOST, 0)).unwrap()
}

pub(super) fn origin(port: &PortReservation) -> String {
    format!("https://localhost:{}", port.local_addr().unwrap().port())
}

impl Edge {
    pub(super) async fn start(
        port: PortReservation,
        control: u16,
        text: Option<u16>,
        transfers: Option<u16>,
    ) -> Self {
        Self::start_with_ws(port, control, text, transfers, false).await
    }

    pub(super) async fn start_with_ws(
        port: PortReservation,
        control: u16,
        text: Option<u16>,
        transfers: Option<u16>,
        websocket: bool,
    ) -> Self {
        Self::start_with_text(port, control, text, None, transfers, websocket).await
    }

    pub(super) async fn start_with_text(
        port: PortReservation,
        control: u16,
        text: Option<u16>,
        second: Option<u16>,
        transfers: Option<u16>,
        websocket: bool,
    ) -> Self {
        let addr = port.local_addr().unwrap();
        let binary = executable(FixturePath::Caddy);
        let config = bundle().map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("../deploy/Caddyfile"),
            |dir| dir.join("deploy/Caddyfile"),
        );
        let root = fixture_files::private_root();
        let state = root.path().join("edge state");
        let mut cmd = Command::new(binary);
        cmd.current_dir(root.path())
            .args(["run", "--adapter", "caddyfile", "--config"])
            .arg(config)
            .env("RELAY_EDGE_STATE", state)
            .env("RELAY_EDGE_PORT", addr.port().to_string())
            .env("RELAY_EDGE_CONTROL_PORT", control.to_string())
            .env_remove("RELAY_EDGE_TEXT_ROUTES")
            .env_remove("RELAY_EDGE_TEXT_WEBSOCKET_ROUTES")
            .env_remove("RELAY_EDGE_TEXT_BALANCING")
            .env_remove("RELAY_EDGE_TRANSFER_ROUTES");
        if let Some(port) = text {
            cmd.env("RELAY_EDGE_TEXT_ROUTES", "relay_text")
                .env("RELAY_EDGE_TEXT_PORT", port.to_string());
            if websocket {
                cmd.env("RELAY_EDGE_TEXT_WEBSOCKET_ROUTES", "relay_text_websocket");
            }
        }
        if let Some(port) = second {
            cmd.env("RELAY_EDGE_TEXT_BALANCING", "relay_text_dual")
                .env("RELAY_EDGE_TEXT_SECOND_PORT", port.to_string());
        }
        if let Some(port) = transfers {
            cmd.env("RELAY_EDGE_TRANSFER_ROUTES", "relay_transfers")
                .env("RELAY_EDGE_TRANSFER_PORT", port.to_string());
        }
        Self::launch(port, "localhost", root, cmd).await
    }

    pub(super) async fn launch(
        port: PortReservation,
        host: &str,
        root: tempfile::TempDir,
        mut cmd: Command,
    ) -> Self {
        let addr = port.local_addr().unwrap();
        let origin = format!("https://{host}:{}", addr.port());
        let ca = root
            .path()
            .join("edge state/pki/authorities/local/root.crt");
        let log = root.path().join("caddy.log");
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(fs::File::create(&log).unwrap());
        drop(port);
        let mut child = Process(cmd.spawn().expect("start the local Caddy edge"));
        let (http1, http2) = timeout(Duration::from_secs(12), async {
            loop {
                if let Some(status) = child.0.try_wait().unwrap() {
                    panic!("Caddy exited before the edge fixture was ready ({status})");
                }
                if let Ok(bytes) = fs::read(&ca)
                    && let Ok(root_pem) = Certificate::from_pem(&bytes)
                {
                    let h1 = client(host, addr, root_pem.clone())
                        .http1_only()
                        .build()
                        .unwrap();
                    if let Ok(response) = h1.get(format!("{origin}/__edge_fixture")).send().await {
                        assert_eq!(response.status(), 404);
                        break (h1, client(host, addr, root_pem).build().unwrap());
                    }
                }
                sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .expect("HTTPS did not become ready");
        Self {
            _process: child,
            _root: root,
            origin,
            http1,
            http2,
            log,
            #[cfg(any(feature = "openai-sdk-tests", feature = "native-sdk-tests"))]
            certificate: ca,
        }
    }

    pub(super) fn get(&self, path: &str) -> reqwest::RequestBuilder {
        self.http1.get(format!("{}{path}", self.origin))
    }

    pub(super) fn pid(&self) -> u32 {
        self._process.0.id()
    }
}

fn client(host: &str, addr: SocketAddr, certificate: Certificate) -> reqwest::ClientBuilder {
    Client::builder()
        .resolve(host, addr)
        .no_proxy()
        .https_only(true)
        .tls_certs_only([certificate])
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(5))
}
