//! Private, on-host transport. This is not an outbound API source. A text
//! process has the signing key and the public certificate, never the grant,
//! account-store encryption key or TLS private key.
use crate::{config, vault};
use ring::hmac;
use std::{
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    task::JoinSet,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, crypto::ring as crypto, pki_types::PrivatePkcs8KeyDer},
    server::TlsStream,
};

const INVALID: &str = "invalid private account link credentials";

pub(crate) fn endpoint(port: u16) -> String {
    format!("https://127.0.0.1:{port}/v1")
}

pub(crate) struct Link {
    pub endpoint: String,
    pub key: hmac::Key,
    pub client: reqwest::Client,
}

struct Credentials {
    dir: PathBuf,
    signer: hmac::Key,
    certificate: Vec<u8>,
}

impl Credentials {
    fn read(origin: &str, port: u16) -> Result<Self, &'static str> {
        let path = std::env::var_os("ZENITH_RELAY_HOSTED_ACCOUNT_LINK_DIR").ok_or(INVALID)?;
        Self::read_at(origin, port, Path::new(&path))
    }

    fn read_at(origin: &str, port: u16, path: &Path) -> Result<Self, &'static str> {
        let (url, local) = config::parse_origin(origin)?;
        if local || url.domain().is_none() || port < 1024 {
            return Err("invalid server account link");
        }
        let dir = vault::safe_path(path).map_err(|_| INVALID)?;
        let meta = dir.metadata().map_err(|_| INVALID)?;
        if !meta.is_dir() || !crate::file_mode::owner_only(&meta) {
            return Err(INVALID);
        }
        let secret = vault::read_operator_key(&dir.join("dispatch.key")).map_err(|_| INVALID)?;
        let master = hmac::Key::new(hmac::HMAC_SHA256, secret.as_ref());
        let context = format!("relay-server-account-v1\0{origin}\0{}", endpoint(port));
        let signer = hmac::Key::new(
            hmac::HMAC_SHA256,
            hmac::sign(&master, context.as_bytes()).as_ref(),
        );
        let certificate =
            vault::read_private(&dir.join("server.der"), 16384).map_err(|_| INVALID)?;
        Ok(Self {
            dir,
            signer,
            certificate: certificate.to_vec(),
        })
    }

    fn tls(&self, accounts: &Path) -> Result<ServerConfig, &'static str> {
        if accounts.starts_with(&self.dir) || self.dir.starts_with(accounts) {
            return Err(INVALID);
        }
        let key = vault::read_private(&accounts.join("server.pk8"), 16384).map_err(|_| INVALID)?;
        ServerConfig::builder_with_provider(Arc::new(crypto::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|_| INVALID)?
            .with_no_client_auth()
            .with_single_cert(
                vec![self.certificate.clone().into()],
                PrivatePkcs8KeyDer::from(key.to_vec()).into(),
            )
            .map_err(|_| INVALID)
    }
}

// Bind the offline point to the same dispatch key, endpoint and TLS pair
// without opening a listener or including any of the keys in the backup.
pub(crate) fn recovery_tag(
    origin: &str,
    port: u16,
    link: &Path,
    accounts: &Path,
) -> Result<Vec<u8>, &'static str> {
    let credentials = Credentials::read_at(origin, port, link)?;
    credentials.tls(accounts)?;
    let mut tag = hmac::Context::with_key(&credentials.signer);
    tag.update(b"relay-account-checkpoint-v1\0");
    tag.update(&credentials.certificate);
    Ok(tag.sign().as_ref().to_vec())
}

impl Link {
    pub fn worker(origin: &str, port: u16) -> Result<Self, &'static str> {
        Self::from_credentials(port, Credentials::read(origin, port)?)
    }

    fn from_credentials(port: u16, credentials: Credentials) -> Result<Self, &'static str> {
        let cert = reqwest::Certificate::from_der(&credentials.certificate).map_err(|_| INVALID)?;
        let client = reqwest::Client::builder()
            .https_only(true)
            .tls_certs_only([cert])
            .http1_only()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(3))
            .build()
            .map_err(|_| INVALID)?;
        Ok(Self {
            endpoint: endpoint(port),
            key: credentials.signer,
            client,
        })
    }
}

pub(crate) struct Listener {
    socket: TcpListener,
    acceptor: TlsAcceptor,
    pending: JoinSet<Option<(TlsStream<TcpStream>, SocketAddr)>>,
}

impl Listener {
    pub async fn bind(
        origin: &str,
        port: u16,
        web: &Path,
        accounts: &Path,
    ) -> Result<(Self, hmac::Key), &'static str> {
        let credentials = Credentials::read(origin, port)?;
        let socket = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
            .await
            .map_err(|_| "cannot bind private account link")?;
        Self::from_credentials(socket, credentials, web, accounts)
    }

    fn from_credentials(
        socket: TcpListener,
        credentials: Credentials,
        web: &Path,
        accounts: &Path,
    ) -> Result<(Self, hmac::Key), &'static str> {
        let dir = vault::safe_path(accounts).map_err(|_| INVALID)?;
        let web = web.canonicalize().map_err(|_| INVALID)?;
        let link = &credentials.dir;
        let overlaps = |a: &Path, b: &Path| a.starts_with(b) || b.starts_with(a);
        if overlaps(&dir, &web) || overlaps(link, &web) {
            return Err(INVALID);
        }
        let tls = credentials.tls(&dir)?;
        let listener = Self {
            socket,
            acceptor: TlsAcceptor::from(Arc::new(tls)),
            pending: JoinSet::new(),
        };
        Ok((listener, credentials.signer))
    }
}

impl axum::serve::Listener for Listener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            // A stalled local peer must not block unrelated text workers.
            tokio::select! {
                result = self.pending.join_next(), if !self.pending.is_empty() => {
                    if let Some(Ok(Some(pair))) = result {
                        return pair;
                    }
                }
                (socket, addr) = axum::serve::Listener::accept(&mut self.socket), if self.pending.len() < 32 => {
                    let acceptor = self.acceptor.clone();
                    self.pending.spawn(async move {
                        let tls = tokio::time::timeout(Duration::from_secs(3), acceptor.accept(socket))
                            .await.ok()?.ok()?;
                        Some((tls, addr))
                    });
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.socket.local_addr()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::account_dispatch;
    use atomicwrites::DisallowOverwrite;
    use axum::{
        Router,
        body::Bytes,
        http::{HeaderMap, StatusCode, header},
        routing::post,
    };
    use uuid::Uuid;
    use zenith_relay_core::gateway::hosted::HostedTextRequest;

    #[tokio::test]
    async fn private_link_pins_tls_and_binds_dispatch_to_installation_and_body() {
        let root = tempfile::tempdir().unwrap();
        let dir = |name: &str| {
            let path = root.path().join(name);
            std::fs::create_dir(&path).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
            path
        };
        let web = dir("site");
        let link = dir("link");
        let accounts = dir("accounts");
        let origin = "https://relay.example";
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let port = addr.port();
        let read = || Credentials::read_at(origin, port, &link);
        assert!(read().is_err());
        let pair = || rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        let cert = pair();
        let write = |path: PathBuf, bytes: &[u8]| {
            vault::write_private(&path, bytes, DisallowOverwrite).unwrap();
        };
        write(link.join("dispatch.key"), &[42; 32]);
        write(link.join("server.der"), cert.cert.der());
        write(
            accounts.join("server.pk8"),
            &cert.signing_key.serialize_der(),
        );
        assert!(Credentials::read_at("https://localhost", port, &link).is_err());
        let (listener, signer) =
            Listener::from_credentials(socket, read().unwrap(), &web, &accounts).unwrap();
        let source = Uuid::new_v4();
        let attempt = Uuid::new_v4();
        let handler = move |headers: HeaderMap, raw: Bytes| async move {
            let proof = headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))?;
            account_dispatch::verify(&signer, proof, &raw)
                .filter(|pair| *pair == (source, attempt))
                .map(|_| StatusCode::NO_CONTENT)
        };
        let app = Router::new().route(
            "/v1/responses",
            post(move |headers: HeaderMap, raw: Bytes| async move {
                handler(headers, raw)
                    .await
                    .unwrap_or(StatusCode::UNAUTHORIZED)
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let _stalled = TcpStream::connect(addr).await.unwrap();
        let worker = Link::from_credentials(port, read().unwrap()).unwrap();
        let url = format!("{}/responses", worker.endpoint);
        let body = HostedTextRequest::parse(
            &"/v1/responses".parse().unwrap(),
            br#"{"model":"test","input":"fixture","max_output_tokens":10}"#,
        )
        .unwrap();
        let sign = |key| {
            let secret = account_dispatch::credential(key, source);
            account_dispatch::sign(&secret, source, attempt, body.body()).unwrap()
        };
        let send = async |proof: String, data: &[u8]| {
            worker
                .client
                .post(&url)
                .timeout(Duration::from_secs(2))
                .bearer_auth(proof)
                .body(data.to_vec())
                .send()
                .await
                .unwrap()
                .status()
        };
        assert_eq!(send(sign(&worker.key), body.body()).await, 204);
        assert_eq!(send(sign(&worker.key), b"{}").await, 401);
        let other = Credentials::read_at("https://other.example", port, &link).unwrap();
        assert_eq!(send(sign(&other.signer), body.body()).await, 401);
        let mut wrong = read().unwrap();
        wrong.certificate = pair().cert.der().to_vec();
        let untrusted = Link::from_credentials(port, wrong).unwrap();
        let error = untrusted.client.post(url).send().await.unwrap_err();
        assert!(error.is_connect());
        server.abort();
    }
}
