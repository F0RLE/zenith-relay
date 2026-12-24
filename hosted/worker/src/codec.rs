use crate::{LoadReport, MAX_SLOTS, Sampler, TIMEOUT};
use bytes::Bytes;
use flate2::{Compression, bufread::GzDecoder, write::DeflateEncoder};
use http_body_util::{BodyExt, Full, Limited, combinators::UnsyncBoxBody};
use hyper::{
    Request, Response, StatusCode, body::Incoming, server::conn::http2, service::service_fn,
};
use hyper_util::rt::{TokioExecutor, TokioIo};
use std::{
    convert::Infallible,
    io::{self, Read, Write},
    sync::Arc,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    sync::{Mutex, Semaphore},
    time::timeout,
};

pub const BODY_LIMIT: usize = 4 * 1024 * 1024;
pub const BLOCK: usize = 128 * 1024;
type Output = UnsyncBoxBody<Bytes, io::Error>;

pub fn decode(input: &[u8]) -> io::Result<Vec<u8>> {
    if input.len() > BODY_LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut reader = GzDecoder::new(input);
    let mut out = Vec::new();
    reader
        .by_ref()
        .take(BODY_LIMIT as u64 + 1)
        .read_to_end(&mut out)?;
    if out.len() > BODY_LIMIT || !reader.get_ref().is_empty() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(out)
}

fn reply(status: StatusCode, bytes: Vec<u8>) -> Response<Output> {
    let mut r = Response::new(
        Full::new(Bytes::from(bytes))
            .map_err(|never| match never {})
            .boxed_unsync(),
    );
    *r.status_mut() = status;
    r
}

// Independent sync-flushed DEFLATE blocks let the executor take over between
// any two chunks without rerunning a generation or starting a new gzip member.
pub fn deflate(data: &[u8]) -> io::Result<Vec<u8>> {
    if data.is_empty() || data.len() > BLOCK {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(data)?;
    encoder.flush()?;
    Ok(std::mem::take(encoder.get_mut()))
}

struct Node {
    targets: crate::Targets,
    #[cfg(test)]
    fixture: Option<std::net::SocketAddr>,
    slots: usize,
    free: Arc<Semaphore>,
    sampler: Arc<Mutex<Sampler>>,
    update: tokio::sync::mpsc::Sender<[u8; 32]>,
    heartbeat: tokio::sync::watch::Sender<()>,
}

impl Node {
    async fn handle(&self, req: Request<Incoming>) -> Response<Output> {
        if req.method() == hyper::Method::GET && req.uri().path() == "/load" {
            self.heartbeat.send_replace(());
            let extended = req.headers().get("x-relay-load").is_some_and(|v| v == "3");
            let sampler = self.sampler.clone();
            let Ok((host, pressure)) = tokio::task::spawn_blocking(move || {
                let mut sampler = sampler.blocking_lock();
                (sampler.sample(), sampler.pressure())
            })
            .await
            else {
                return reply(StatusCode::SERVICE_UNAVAILABLE, vec![]);
            };
            let report = LoadReport {
                version: env!("CARGO_PKG_VERSION").to_owned(),
                host,
                pressure: req
                    .headers()
                    .get("x-relay-load")
                    .filter(|v| *v == "2" || extended)
                    .map(|_| pressure),
                https: if extended {
                    self.targets.addresses()
                } else {
                    Vec::new()
                },
                slots: self.slots as u8,
                active: (self.slots - self.free.available_permits()) as u8,
            };
            // Old executors reject unknown fields, including on reconnect.
            let bytes = if req.uri().query() == Some("details=1") {
                serde_json::to_vec(&report)
            } else {
                serde_json::to_vec(&report.load())
            };
            return reply(StatusCode::OK, bytes.unwrap());
        }
        if req.method() == hyper::Method::CONNECT {
            let Some(ip) = req
                .uri()
                .authority()
                .and_then(|a| self.targets.approved(a.as_str()))
            else {
                return reply(StatusCode::FORBIDDEN, vec![]);
            };
            let Ok(permit) = self.free.clone().try_acquire_owned() else {
                return reply(StatusCode::TOO_MANY_REQUESTS, vec![]);
            };
            let address = std::net::SocketAddr::from((ip, 443));
            #[cfg(test)]
            let address = self.fixture.unwrap_or(address);
            let Ok(Ok(mut tcp)) = timeout(TIMEOUT, tokio::net::TcpStream::connect(address)).await
            else {
                return reply(StatusCode::BAD_GATEWAY, vec![]);
            };
            let _ = tcp.set_nodelay(true);
            let upgrade = hyper::upgrade::on(req);
            let link_lifetime = self.update.clone();
            tokio::spawn(async move {
                let _permit = permit;
                if let Ok(Ok(link)) = timeout(TIMEOUT, upgrade).await {
                    // Only full-duplex supplier TLS is carried here. Stop on
                    // cancellation even if the other end is silent forever.
                    let (mut from_link, mut to_link) = tokio::io::split(TokioIo::new(link));
                    let (mut read, mut write) = tcp.split();
                    tokio::select! {
                        _ = link_lifetime.closed() => (),
                        _ = tokio::time::sleep(std::time::Duration::from_secs(3600)) => (),
                        _ = tokio::io::copy(&mut from_link, &mut write) => (),
                        _ = tokio::io::copy(&mut read, &mut to_link) => {
                            let _ = timeout(TIMEOUT, to_link.shutdown()).await;
                        }
                    }
                }
            });
            return reply(StatusCode::OK, vec![]);
        }
        if req.method() != hyper::Method::POST {
            return reply(StatusCode::NOT_FOUND, vec![]);
        }
        if req.uri().path() == "/update" && self.free.available_permits() == self.slots {
            let body = Limited::new(req.into_body(), 32).collect();
            if let Ok(Ok(data)) = timeout(TIMEOUT, body).await
                && let Ok(hash) = data.to_bytes().as_ref().try_into()
                && self.update.try_send(hash).is_ok()
            {
                return reply(StatusCode::ACCEPTED, vec![]);
            }
            return reply(StatusCode::BAD_REQUEST, vec![]);
        }
        let Ok(permit) = self.free.clone().try_acquire_owned() else {
            return reply(StatusCode::TOO_MANY_REQUESTS, vec![]);
        };
        let path = req.uri().path();
        let encode = path == "/encode";
        let buffer = path == "/buffer";
        if !encode && !buffer && path != "/decode" {
            return reply(StatusCode::NOT_FOUND, vec![]);
        }
        let limit = if encode { BLOCK } else { BODY_LIMIT };
        let body = Limited::new(req.into_body(), limit).collect();
        if let Ok(Ok(bytes)) = timeout(TIMEOUT, body).await {
            let data = bytes.to_bytes();
            if buffer {
                return Response::new(
                    Full::new(data)
                        .map_err(|never| match never {})
                        .boxed_unsync(),
                );
            }
            if let Ok(Ok(output)) = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                if encode {
                    deflate(&data)
                } else {
                    decode(&data)
                }
            })
            .await
            {
                return reply(StatusCode::OK, output);
            }
        }
        reply(StatusCode::BAD_REQUEST, vec![])
    }
}

pub async fn serve(
    io: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    slots: usize,
) -> io::Result<Option<[u8; 32]>> {
    serve_with_targets(io, slots, crate::Targets::default()).await
}

pub async fn serve_with_targets(
    io: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    slots: usize,
    targets: crate::Targets,
) -> io::Result<Option<[u8; 32]>> {
    serve_inner(
        io,
        slots,
        targets,
        #[cfg(test)]
        None,
    )
    .await
}

async fn serve_inner(
    io: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    slots: usize,
    targets: crate::Targets,
    #[cfg(test)] fixture: Option<std::net::SocketAddr>,
) -> io::Result<Option<[u8; 32]>> {
    let slots = slots.clamp(1, MAX_SLOTS);
    let (update, mut requested) = tokio::sync::mpsc::channel(1);
    let (heartbeat, mut last_seen) = tokio::sync::watch::channel(());
    let node = Arc::new(Node {
        targets,
        #[cfg(test)]
        fixture,
        slots,
        free: Arc::new(Semaphore::new(slots)),
        sampler: Arc::default(),
        update,
        heartbeat,
    });
    let handler = service_fn(move |request| {
        let node = node.clone();
        async move { Ok::<_, Infallible>(node.handle(request).await) }
    });
    let connection = http2::Builder::new(TokioExecutor::new())
        .max_concurrent_streams(slots as u32 + 2)
        .max_header_list_size(4096)
        .serve_connection(TokioIo::new(io), handler);
    tokio::pin!(connection);
    tokio::select! {
        _ = async {
            while matches!(timeout(TIMEOUT * 3, last_seen.changed()).await, Ok(Ok(()))) {}
        } => Err(io::ErrorKind::TimedOut.into()),
        hash = requested.recv() => {
            connection.as_mut().graceful_shutdown();
            let _ = timeout(TIMEOUT, connection).await;
            Ok(hash)
        }
        result = &mut connection => result.map(|_| None).map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;

    #[tokio::test]
    async fn approved_tunnel_holds_one_slot_until_cancellation_and_carries_tls() {
        use crate::Identity;
        use tokio::io::AsyncReadExt;
        use tokio_rustls::{
            TlsAcceptor, TlsConnector,
            rustls::{
                ClientConfig, RootCertStore, ServerConfig, crypto::ring,
                pki_types::PrivatePkcs8KeyDer,
            },
        };
        timeout(TIMEOUT * 2, async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let (a, b) = tokio::io::duplex(65536);
            let (primary, remote) = (Identity::new().unwrap(), Identity::new().unwrap());
            let (primary, remote) = tokio::try_join!(
                primary.accept(a, &remote.certificate),
                remote.connect(b, &primary.certificate),
            )
            .unwrap();
            let worker = tokio::spawn(serve_inner(
                remote,
                1,
                crate::Targets::parse("1.1.1.1").unwrap(),
                Some(listener.local_addr().unwrap()),
            ));
            let (mut send, driver) =
                hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(primary))
                    .await
                    .unwrap();
            let task = tokio::spawn(driver);
            let tunnel = |host: &str| {
                Request::builder()
                    .method("CONNECT")
                    .uri(host)
                    .version(hyper::Version::HTTP_2)
                    .body(Full::new(Bytes::new()))
                    .unwrap()
            };
            let approved = || tunnel("1.1.1.1:443");
            let denied = send.send_request(tunnel("1.0.0.1:443")).await.unwrap();
            assert_eq!(denied.status(), 403);
            let response = send.send_request(approved()).await.unwrap();
            assert_eq!(response.status(), 200);
            let link = hyper::upgrade::on(response).await.unwrap();
            assert_eq!(send.send_request(approved()).await.unwrap().status(), 429);
            let (tcp, _) = listener.accept().await.unwrap();
            let cert = rcgen::generate_simple_self_signed(vec!["supplier.invalid".into()]).unwrap();
            let provider = Arc::new(ring::default_provider());
            let edge = ServerConfig::builder_with_provider(provider.clone())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![cert.cert.der().clone()],
                    PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
                )
                .unwrap();
            let mut store = RootCertStore::empty();
            store.add(cert.cert.der().clone()).unwrap();
            let config = ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(store)
                .with_no_client_auth();
            let tls = TlsConnector::from(Arc::new(config));
            let acceptor = TlsAcceptor::from(Arc::new(edge));
            let (mut client, mut supplier) = tokio::try_join!(
                tls.connect("supplier.invalid".try_into().unwrap(), TokioIo::new(link)),
                acceptor.accept(tcp)
            )
            .unwrap();
            client.write_all(b"fixture").await.unwrap();
            client.flush().await.unwrap();
            let mut buf = [0; 7];
            supplier.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"fixture");
            supplier.write_all(b"partial").await.unwrap();
            supplier.flush().await.unwrap();
            client.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"partial");
            drop(client);
            assert!(!matches!(supplier.read(&mut buf).await, Ok(1..)));
            assert_eq!(send.send_request(approved()).await.unwrap().status(), 200);
            worker.abort();
            task.abort();
        })
        .await
        .unwrap();
    }

    #[test]
    fn decoder_rejects_truncated_trailing_and_over_limit_data() {
        let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
        gzip.write_all(&vec![0; BODY_LIMIT]).unwrap();
        let mut data = gzip.finish().unwrap();
        assert_eq!(decode(&data).unwrap().len(), BODY_LIMIT);
        assert!(decode(&data[..data.len() - 1]).is_err());
        data.push(0);
        assert!(decode(&data).is_err());
        let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
        gzip.write_all(&vec![1; BODY_LIMIT + 1]).unwrap();
        assert!(decode(&gzip.finish().unwrap()).is_err());
    }
}
