//! A worker is an owner-trusted data processor, not a second admission or
//! execution authority. Supplier TLS always terminates on the primary.
mod balance;
mod coding;
mod cost;
#[cfg(test)]
mod link_tests;
mod upload;

use super::{Ingress, Store};
use axum::{
    body::{Body, Bytes},
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use balance::Node;
pub(crate) use balance::{Lease, Pool};
use http_body_util::{BodyExt, Limited};
use hyper::{Request, body::Incoming, client::conn::http2};
use hyper_util::rt::{TokioExecutor, TokioIo};
use ring::digest::{SHA256, digest};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Semaphore,
    time::{Instant, timeout},
};
use uuid::Uuid;
use zenith_relay_worker::{
    Identity, Introduction, Load, LoadReport, MAX_LINK_FRAME, MAX_SLOTS, Pressure, TIMEOUT,
};
use zeroize::Zeroizing;

type Sender = http2::SendRequest<Body>;
type Error = Box<dyn std::error::Error + Send + Sync>;
const PULSE: Duration = Duration::from_secs(2);

pub(super) struct Workers {
    identity: Identity,
    negotiating: Arc<Semaphore>,
    pub(super) pool: Arc<Pool>,
}

impl Workers {
    pub(super) fn new(capacity: super::admission::Capacity) -> Result<Self, &'static str> {
        Ok(Self {
            identity: Identity::new().map_err(|_| "worker link key unavailable")?,
            negotiating: Arc::new(Semaphore::new(8)),
            pool: Arc::new(Pool::new(capacity)),
        })
    }
}

#[cfg(test)]
pub(crate) fn fixture_pool(sender: Sender, ip: std::net::Ipv4Addr) -> Arc<Pool> {
    let capacity = super::admission::Capacity::default();
    let pool = Arc::new(Pool::new(capacity.clone()));
    let node = Arc::new(Node::new(sender));
    node.refresh(
        &Snapshot::Detailed(LoadReport {
            version: env!("CARGO_PKG_VERSION").into(),
            host: zenith_relay_worker::HostStats {
                cpu: Some(0),
                memory: Some(0),
                ..Default::default()
            },
            pressure: None,
            https: vec![ip],
            slots: 1,
            active: 0,
        }),
        Duration::from_millis(4),
        &Control {
            slots: 1,
            enabled: true,
            updating: false,
            update: None,
        },
    );
    pool.insert(Uuid::new_v4(), &node);
    assert!(pool.https(ip).is_none());
    capacity.sample_cpu(5);
    assert!(pool.https(ip).is_none());
    capacity.sample_cpu(80);
    assert!(pool.https(std::net::Ipv4Addr::LOCALHOST).is_none());
    pool
}

pub(super) async fn upgrade(
    State(ingress): State<Arc<Ingress>>,
    uri: Uri,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if uri.query().is_some()
        || [
            "origin",
            "authorization",
            "cookie",
            "sec-websocket-protocol",
        ]
        .iter()
        .any(|key| headers.contains_key(*key))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Ok(handshake) = ingress.workers.negotiating.clone().try_acquire_owned() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let Some(mut drain) = ingress.drain.upgrade() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    ws.max_message_size(MAX_LINK_FRAME)
        .max_frame_size(MAX_LINK_FRAME)
        .on_upgrade(move |ws| async move {
            let prepared = timeout(
                TIMEOUT,
                enroll(ws, &ingress.workers.identity, &ingress.store),
            )
            .await;
            drop(handshake);
            let Ok(Ok((id, link, tls))) = prepared else {
                return;
            };
            let Ok((sender, driver)) = http2::Builder::new(TokioExecutor::new())
                .initial_stream_window_size(128 * 1024)
                .initial_connection_window_size(2 * 1024 * 1024)
                .max_header_list_size(4096)
                .handshake::<_, Body>(TokioIo::new(tls))
                .await
            else {
                return;
            };
            let node = Arc::new(Node::new(sender));
            ingress.workers.pool.insert(id, &node);
            let stop = async {
                let _ = drain.changed().await;
                node.drain();
                while !node.idle() {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            };
            tokio::select! {
                _ = driver => (),
                _ = monitor(&ingress.store, id, link, &node) => (),
                _ = stop => (),
            }
            ingress.workers.pool.remove(id, &node);
        })
}

async fn enroll(
    mut ws: WebSocket,
    identity: &Identity,
    store: &Store,
) -> Result<
    (
        Uuid,
        Uuid,
        impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + use<>,
    ),
    Error,
> {
    let Some(Ok(Message::Binary(hello))) = ws.recv().await else {
        return Err("introduction".into());
    };
    if hello.len() > 8192 {
        return Err("introduction".into());
    }
    let intro: Introduction = serde_json::from_slice(&hello)?;
    if intro.version != 1 || intro.node.is_nil() || intro.certificate.len() > 2048 {
        return Err("incompatible worker".into());
    }
    ws.send(Message::Binary(identity.certificate.clone().into()))
        .await?;
    let pipe = zenith_relay_worker::tunnel(ws, Message::Binary, |msg| match msg {
        Message::Binary(data) => Some(data),
        Message::Ping(_) | Message::Pong(_) => Some(Bytes::new()),
        _ => None,
    });
    let mut tls = identity.accept(pipe, &intro.certificate).await?;
    let mut secret = Zeroizing::new([0; 32]);
    tls.read_exact(&mut *secret).await?;
    let mut build = [0; 32];
    tls.read_exact(&mut build).await?;
    let link = Uuid::new_v4();
    let slot = store.db.slot().await;
    let accepted =
        sqlx::query_scalar::<_, bool>("SELECT relay_hosted.open_worker_link($1,$2,$3,$4,$5,$6)")
            .bind(&store.origin)
            .bind(intro.node)
            .bind(digest(&SHA256, &intro.certificate).as_ref())
            .bind(digest(&SHA256, &*secret).as_ref())
            .bind(link)
            .bind(build.as_slice())
            .fetch_one(&store.db.pool)
            .await?;
    drop(slot);
    if !accepted {
        return Err("worker not enrolled".into());
    }
    tls.write_u8(1).await?;
    tls.flush().await?;
    Ok((intro.node, link, tls))
}

async fn request(mut sender: Sender, path: &'static str, body: Body) -> Result<Incoming, Error> {
    let mut req = Request::builder()
        .method(if path == "/load" { "GET" } else { "POST" })
        // Older workers route on path alone and still return the compact sample.
        .uri(if path == "/load" {
            "https://relay-worker.invalid/load?details=1".to_owned()
        } else {
            format!("https://relay-worker.invalid{path}")
        })
        .version(hyper::Version::HTTP_2)
        .body(body)?;
    if path == "/load" {
        req.headers_mut().insert("x-relay-load", "3".parse()?);
    }
    sender.ready().await?;
    let response = sender.send_request(req).await?;
    if !response.status().is_success() {
        return Err("worker unavailable".into());
    }
    Ok(response.into_body())
}

#[derive(Deserialize)]
struct Control {
    slots: u8,
    enabled: bool,
    updating: bool,
    update: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Snapshot {
    Detailed(LoadReport),
    Legacy(Load),
}

impl Snapshot {
    fn targets(&self) -> &[std::net::Ipv4Addr] {
        match self {
            Self::Detailed(report) => &report.https,
            Self::Legacy(_) => &[],
        }
    }

    fn pressure(&self) -> Pressure {
        match self {
            Self::Detailed(report) => report.pressure.unwrap_or_default(),
            Self::Legacy(_) => Pressure::default(),
        }
    }

    fn load(&self) -> Load {
        match self {
            Self::Detailed(report) => report.load(),
            Self::Legacy(load) => *load,
        }
    }

    fn measured(&self) -> bool {
        match self {
            Self::Detailed(report) => {
                report.host.cpu.is_some()
                    && report.host.memory.or(self.pressure().memory_pct).is_some()
            }
            Self::Legacy(_) => true, // Both counters are mandatory on the compact wire.
        }
    }

    fn valid(&self) -> bool {
        // Keep an out-of-range host counter from invalidating the owner list.
        const MAX_COUNTER: u64 = (1 << 53) - 1;
        let load = self.load();
        load.cpu <= 100
            && load.memory <= 100
            && self.pressure().valid()
            && self.targets().len() <= 128
            && self
                .targets()
                .iter()
                .copied()
                .all(zenith_relay_worker::public_ipv4)
            && load.active <= load.slots
            && (1..=MAX_SLOTS as u8).contains(&load.slots)
            && load.network_bps <= MAX_COUNTER
            && match self {
                Self::Legacy(_) => true,
                Self::Detailed(report) => {
                    report.host.ram_mib.unwrap_or_default() <= MAX_COUNTER
                        && report.host.uptime_s.unwrap_or_default() <= MAX_COUNTER / 1000
                }
            }
    }

    fn enrich(&self, stats: &mut serde_json::Value) {
        stats["max_slots"] = self.load().slots.into();
        if let Self::Detailed(report) = self
            && let Some(object) = stats.as_object_mut()
        {
            object.insert("version".into(), report.version.clone().into());
            object.remove("cpu");
            object.remove("memory");
            if let serde_json::Value::Object(host) = serde_json::json!(report.host) {
                object.extend(host.into_iter().filter(|(_, value)| !value.is_null()));
            }
        }
    }
}

async fn monitor(store: &Store, id: Uuid, link: Uuid, node: &Node) -> Result<(), Error> {
    loop {
        timeout(TIMEOUT, async {
            let started = Instant::now();
            let reply = request(node.sender.clone(), "/load", Body::empty()).await?;
            let data = Limited::new(reply, 4096).collect().await?.to_bytes();
            let snapshot: Snapshot = serde_json::from_slice(&data)?;
            if !snapshot.valid() {
                return Err("invalid worker load".into());
            }
            let load = snapshot.load();
            let latency = started.elapsed();
            let mut stats = node.metrics(load, latency);
            snapshot.enrich(&mut stats);
            let pulse = sqlx::query_scalar::<_, Option<serde_json::Value>>(
                "SELECT relay_hosted.worker_pulse($1,$2,$3,$4)",
            )
            .bind(&store.origin)
            .bind(id)
            .bind(link)
            .bind(stats)
            .fetch_one(&store.db.pool);
            let state = store.db.limited(pulse).await?.ok_or("expired worker")?;
            let policy: Control = serde_json::from_value(state)?;
            node.refresh(&snapshot, latency, &policy);
            if let Some(digest) = policy.update
                && node.idle()
                && load.active == 0
            {
                let _ = request(
                    node.sender.clone(),
                    "/update",
                    Body::from(hex::decode(digest)?),
                )
                .await?;
                return Err("updating".into());
            }
            Ok::<_, Error>(())
        })
        .await??;
        tokio::time::sleep(PULSE).await;
    }
}

#[test]
fn worker_snapshots_keep_legacy_load_and_distinguish_unknown_from_zero() {
    let compact = serde_json::json!({"cpu":0,"memory":45,"network_bps":10,"slots":2,"active":1});
    let legacy: Snapshot = serde_json::from_value(compact.clone()).unwrap();
    assert!(legacy.valid());
    assert!(legacy.measured());
    let mut stats = compact;
    legacy.enrich(&mut stats);
    assert_eq!(stats["max_slots"], 2);
    assert_eq!(stats["cpu"], 0);
    assert!(stats.get("rx_bps").is_none());
    let mut detailed = serde_json::json!({"host":{"cores":4,"memory":0,"rx_bps":4,"tx_bps":6},
        "slots":8,"active":0,"version":"1.0.0"});
    let sample: Snapshot = serde_json::from_value(detailed.clone()).unwrap();
    assert!(sample.valid());
    assert!(!sample.measured());
    assert_eq!(sample.load().network_bps, 10);
    sample.enrich(&mut stats);
    assert!(stats.get("cpu").is_none());
    assert_eq!(stats["memory"], 0);
    assert_eq!(stats["rx_bps"], 4);
    let mut extended = detailed.clone();
    extended["pressure"] = serde_json::json!({"io_stall_pct":101});
    assert!(
        !serde_json::from_value::<Snapshot>(extended)
            .unwrap()
            .valid()
    );
    for field in ["ram_mib", "uptime_s", "rx_bps", "tx_bps"] {
        let mut invalid = detailed.clone();
        invalid["host"][field] = u64::MAX.into();
        assert!(!serde_json::from_value::<Snapshot>(invalid).unwrap().valid());
    }
    detailed["slots"] = 0.into();
    assert!(
        !serde_json::from_value::<Snapshot>(detailed)
            .unwrap()
            .valid()
    );
}
