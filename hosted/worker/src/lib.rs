//! Reverse link. Only the installation can open HTTP/2 streams on this link.
//! No destination URL, upstream headers, provider or database code on a node.
use bytes::Bytes;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use serde::{Deserialize, Serialize};
use std::{io, sync::Arc, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio_rustls::{
    TlsAcceptor, TlsConnector,
    rustls::{
        ClientConfig, RootCertStore, ServerConfig, crypto::ring, pki_types::PrivatePkcs8KeyDer,
        server::WebPkiClientVerifier, version::TLS13,
    },
};
use uuid::Uuid;
use zeroize::ZeroizeOnDrop;

mod codec;
mod egress;
mod load;
mod pressure;
pub use codec::{BLOCK, BODY_LIMIT, decode, deflate, serve, serve_with_targets};
pub use egress::{Targets, public_ipv4};
pub use load::{HostStats, Load, LoadReport, Sampler};
pub use pressure::{Pressure, Severity};

pub const LINK: &str = "/api/hosted/v1/worker/link";
pub const MAX_LINK_FRAME: usize = 64 * 1024;
pub const TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_SLOTS: usize = 32;
const NAME: &str = "relay-worker.invalid";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Introduction {
    pub node: Uuid,
    pub certificate: Vec<u8>,
    pub version: u8,
}

#[derive(Serialize, Deserialize, ZeroizeOnDrop)]
pub struct Identity {
    pub certificate: Vec<u8>,
    key: Vec<u8>,
}

fn trust(der: &[u8]) -> io::Result<Arc<RootCertStore>> {
    let mut roots = RootCertStore::empty();
    roots
        .add(der.to_vec().into())
        .map_err(|_| io::ErrorKind::InvalidData)?;
    Ok(Arc::new(roots))
}

impl Identity {
    pub fn new() -> io::Result<Self> {
        let cert = rcgen::generate_simple_self_signed(vec![NAME.to_owned()])
            .map_err(|_| io::ErrorKind::Other)?;
        Ok(Self {
            certificate: cert.cert.der().to_vec(),
            key: cert.signing_key.serialize_der(),
        })
    }

    // The outer WSS handshake authenticates the public origin. A separate
    // TLS 1.3 handshake proves possession of the node's exact enrolled key
    // across the terminating reverse proxy. Never trust a forwarded header.
    pub async fn accept(
        &self,
        pipe: DuplexStream,
        peer: &[u8],
    ) -> io::Result<tokio_rustls::server::TlsStream<DuplexStream>> {
        let provider = Arc::new(ring::default_provider());
        let verifier = WebPkiClientVerifier::builder_with_provider(trust(peer)?, provider.clone())
            .build()
            .map_err(|_| io::ErrorKind::InvalidData)?;
        let server = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&TLS13])
            .map_err(|_| io::ErrorKind::InvalidData)?
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                vec![self.certificate.clone().into()],
                PrivatePkcs8KeyDer::from(self.key.clone()).into(),
            )
            .map_err(|_| io::ErrorKind::InvalidData)?;
        let link = TlsAcceptor::from(Arc::new(server)).accept(pipe).await?;
        if !matches!(link.get_ref().1.peer_certificates(), Some([leaf]) if leaf.as_ref() == peer) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(link)
    }

    pub async fn connect(
        &self,
        pipe: DuplexStream,
        peer: &[u8],
    ) -> io::Result<tokio_rustls::client::TlsStream<DuplexStream>> {
        let client = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_protocol_versions(&[&TLS13])
            .map_err(|_| io::ErrorKind::InvalidData)?
            .with_root_certificates(trust(peer)?)
            .with_client_auth_cert(
                vec![self.certificate.clone().into()],
                PrivatePkcs8KeyDer::from(self.key.clone()).into(),
            )
            .map_err(|_| io::ErrorKind::InvalidData)?;
        let link = TlsConnector::from(Arc::new(client))
            .connect(NAME.try_into().unwrap(), pipe)
            .await?;
        if !matches!(link.get_ref().1.peer_certificates(), Some([leaf]) if leaf.as_ref() == peer) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(link)
    }
}

// Limit both directions independently. A slow receiver must not block WINDOW_UPDATE
// or keep a connection alive indefinitely after its HTTP/2 driver has exited.
pub fn tunnel<W, M, E>(ws: W, binary: fn(Bytes) -> M, data: fn(M) -> Option<Bytes>) -> DuplexStream
where
    W: Sink<M, Error = E> + Stream<Item = Result<M, E>> + Unpin + Send + 'static,
    M: Send + 'static,
    E: Send + 'static,
{
    let (client, pipe) = tokio::io::duplex(MAX_LINK_FRAME);
    let (mut reader, mut writer) = tokio::io::split(pipe);
    let (mut sink, mut source) = ws.split();
    tokio::spawn(async move {
        let outbound = async {
            let mut buf = vec![0; 16 * 1024];
            while let Ok(n @ 1..) = reader.read(&mut buf).await {
                let packet = binary(Bytes::copy_from_slice(&buf[..n]));
                if !matches!(
                    tokio::time::timeout(TIMEOUT, sink.send(packet)).await,
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
        };
        let inbound = async {
            while let Some(Ok(message)) = source.next().await {
                let Some(bytes) = data(message) else { break };
                if !matches!(
                    tokio::time::timeout(TIMEOUT, writer.write_all(&bytes)).await,
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
        };
        tokio::select! { _ = inbound => (), _ = outbound => () }
    });
    client
}
