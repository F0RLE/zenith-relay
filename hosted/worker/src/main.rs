use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::{sleep, timeout},
};
use tokio_rustls::{
    TlsConnector,
    rustls::{ClientConfig, RootCertStore},
};
use tokio_tungstenite::{
    client_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};
use uuid::Uuid;
#[cfg(test)]
use zenith_relay_worker::serve;
use zenith_relay_worker::{
    Identity, Introduction, LINK, MAX_LINK_FRAME, TIMEOUT, Targets, serve_with_targets, tunnel,
};
use zeroize::Zeroizing;

#[derive(Serialize, Deserialize)]
struct Config {
    origin: String,
    node: Uuid,
    identity: Identity,
}

type Error = Box<dyn std::error::Error + Send + Sync>;
const CONFIG: &str = "identity.json";

fn write_new(path: &str, bytes: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn endpoint(origin: &str) -> Result<String, Error> {
    let mut url = url::Url::parse(origin)?;
    if url.scheme() != "https" || url.origin().ascii_serialization() != origin {
        return Err("expected an HTTPS origin".into());
    }
    url.set_scheme("wss").map_err(|_| "invalid origin")?;
    url.set_path(LINK);
    Ok(url.into())
}

async fn connect(
    config: &Config,
    token: &[u8; 32],
    build: &[u8],
    roots: RootCertStore,
) -> Result<impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static + use<>, Error>
{
    let limits = WebSocketConfig::default()
        .max_message_size(Some(MAX_LINK_FRAME))
        .max_frame_size(Some(MAX_LINK_FRAME));
    let url = url::Url::parse(&config.origin)?;
    let host = url.host_str().ok_or("missing host")?;
    let tcp =
        tokio::net::TcpStream::connect((host, url.port_or_known_default().ok_or("port")?)).await?;
    tcp.set_nodelay(true)?;
    let provider = tokio_rustls::rustls::crypto::ring::default_provider();
    let config_tls = ClientConfig::builder_with_provider(std::sync::Arc::new(provider))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let https = TlsConnector::from(std::sync::Arc::new(config_tls))
        .connect(host.to_owned().try_into()?, tcp)
        .await?;
    let (mut ws, _) =
        client_async_with_config(endpoint(&config.origin)?, https, Some(limits)).await?;
    let hello = Introduction {
        node: config.node,
        certificate: config.identity.certificate.clone(),
        version: 1,
    };
    ws.send(Message::Binary(serde_json::to_vec(&hello)?.into()))
        .await?;
    let Some(Ok(Message::Binary(cert))) = ws.next().await else {
        return Err("no peer".into());
    };
    let pipe = tunnel(ws, Message::Binary, |msg| match msg {
        Message::Binary(data) => Some(data),
        Message::Ping(_) | Message::Pong(_) => Some(Default::default()),
        _ => None,
    });
    let mut tls = config.identity.connect(pipe, &cert).await?;
    tls.write_all(token).await?;
    tls.write_all(build).await?;
    tls.flush().await?;
    if tls.read_u8().await? != 1 {
        return Err("not enrolled".into());
    }
    Ok(tls)
}

async fn run() -> Result<(), Error> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--help") => {
            println!(
                "zenith-relay-worker enroll HTTPS_ORIGIN NODE_ID [HTTPS_IPV4_LIST] < token\nzenith-relay-worker serve"
            );
            return Ok(());
        }
        Some("enroll") => {
            let origin = args.next().ok_or("origin")?;
            endpoint(&origin)?;
            let node = args.next().ok_or("node")?.parse()?;
            let targets = args.next().map(|csv| csv.replace(',', "\n"));
            let mut input = Zeroizing::new(String::new());
            io::stdin().take(66).read_to_string(&mut input)?;
            let mut token = Zeroizing::new([0; 32]);
            hex::decode_to_slice(input.trim(), &mut *token)?;
            if args.next().is_some()
                || Path::new(CONFIG).exists()
                || Path::new("https-targets").try_exists()?
            {
                return Err("already configured".into());
            }
            if let Some(ref pins) = targets {
                Targets::parse(pins)?;
                write_new("https-targets", pins.as_bytes())?;
            }
            let config = Config {
                origin,
                node,
                identity: Identity::new()?,
            };
            write_new("enrollment", &*token)?;
            write_new(CONFIG, &Zeroizing::new(serde_json::to_vec(&config)?))?;
            return Ok(());
        }
        Some("serve") if args.next().is_none() => (),
        _ => return Err("invalid arguments".into()),
    }
    let config: Config = serde_json::from_slice(&Zeroizing::new(fs::read(CONFIG)?))?;
    endpoint(&config.origin)?;
    let build = ring::digest::digest(&ring::digest::SHA256, &fs::read(std::env::current_exe()?)?);
    let slots = std::thread::available_parallelism().map_or(2, |c| c.get() * 2);
    let targets = match fs::read_to_string("https-targets") {
        Ok(text) => Targets::parse(&text)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Targets::default(),
        Err(e) => return Err(e.into()),
    };
    let mut delay = 1;
    loop {
        let mut token = Zeroizing::new([0u8; 32]);
        if Path::new("enrollment").try_exists()? {
            fs::File::open("enrollment")?.read_exact(&mut *token)?;
        }
        let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        if let Ok(Ok(link)) =
            timeout(TIMEOUT * 3, connect(&config, &token, build.as_ref(), roots)).await
        {
            if *token != [0; 32] {
                fs::remove_file("enrollment")?;
            }
            drop(token);
            delay = 1;
            if let Ok(Some(hash)) = serve_with_targets(link, slots, targets.clone()).await
                && std::env::var("RELAY_WORKER_ORIGIN").as_ref().ok() == Some(&config.origin)
                && hash.as_slice() != build.as_ref()
            {
                write_new("update", hex::encode(hash).as_bytes())?;
                return Ok(());
            }
        }
        let jitter = u64::from(config.node.as_bytes()[15]) * 3;
        sleep(Duration::from_secs(delay) + Duration::from_millis(jitter)).await;
        delay = (delay * 2).min(30);
    }
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    if run().await.is_err() {
        eprintln!("Relay Worker could not start. Check the command and private state directory.");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests;
