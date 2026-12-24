//! Exactly one exchange. The primary retains supplier TLS, authentication,
//! response validation and accounting regardless of which link carries bytes.
use super::{
    PinnedDns, ProxyPin, TextRoute, client_builder,
    pressure::{Measurement, Monitor, Route},
};
use crate::inference::workers::{Lease, Pool};
use futures_util::{StreamExt, future::BoxFuture};
use http_body_util::BodyExt;
use hyper::{Request, client::conn::http1, header};
use hyper_util::rt::TokioIo;
use std::{
    io,
    net::Ipv4Addr,
    sync::{Arc, LazyLock},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{Instant, timeout, timeout_at},
};
use tokio_rustls::{
    TlsConnector,
    rustls::{ClientConfig, RootCertStore, crypto::ring},
};
use url::Url;
use uuid::Uuid;
use zenith_relay_core::{
    ProviderSource, WireApi,
    gateway::hosted::{HostedTextRuntime, HostedTransport},
};

mod peer;
#[cfg(test)]
mod tests;
use peer::{Meter, Proxy};

trait Stream: AsyncRead + AsyncWrite + Send + Unpin + 'static {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin + 'static> Stream for T {}
type Pipe = Box<dyn Stream>;

static TLS: LazyLock<TlsConnector> = LazyLock::new(|| {
    let config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("TLS versions")
        .with_root_certificates(RootCertStore::from_iter(
            webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
        ))
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
});

#[derive(Clone)]
pub(crate) struct Transport {
    pub client: reqwest::Client,
    pub(crate) catalog_client: Option<reqwest::Client>,
    pub(crate) plan: Option<zenith_relay_core::providers::keys::SubscriptionKey>,
    pub proxy: Option<Route>,
    path: Option<Exchange>,
    source: Uuid,
}

pub(crate) struct AuxiliaryTurn(sqlx::PgPool, Uuid);

impl Drop for AuxiliaryTurn {
    fn drop(&mut self) {
        let pool = self.0.clone();
        let lease = self.1;
        // On process loss the bounded lease expires without a background job.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let query = sqlx::query("SELECT relay_hosted.finish_proxy_io($1)")
                    .bind(lease)
                    .execute(&pool);
                let _ = timeout(Duration::from_secs(2), query).await;
            });
        }
    }
}

impl Transport {
    pub(crate) async fn auxiliary(
        &self,
        pool: &sqlx::PgPool,
        origin: &str,
        item: Option<Uuid>,
        probe: Option<Uuid>,
    ) -> Result<Option<AuxiliaryTurn>, &'static str> {
        let Some(proxy) = &self.proxy else {
            return Ok(None);
        };
        let (shared, path) = proxy.limits();
        let claim = sqlx::query_scalar::<_, Option<Uuid>>(
            "SELECT relay_hosted.begin_proxy_io($1,$2,$3,$4,$5,$6::text::inet,$7,$8)",
        )
        .bind(origin)
        .bind(self.source)
        .bind(item)
        .bind(probe)
        .bind(proxy.tag.as_slice())
        .bind(proxy.pin.map(|ip| ip.to_string()))
        .bind(i32::from(shared))
        .bind(i32::from(path))
        .fetch_one(pool);
        let lease = timeout(Duration::from_secs(2), claim)
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
            .ok_or("proxy route unavailable")?;
        Ok(Some(AuxiliaryTurn(pool.clone(), lease)))
    }

    pub fn for_execution(&mut self, workers: Arc<Pool>, monitor: Arc<Monitor>) {
        if let Some(route) = &mut self.proxy {
            route.bind(monitor);
        }
        if let Some(path) = &mut self.path {
            if path.proxy.is_none() {
                path.workers = Some(workers);
            }
            path.observe = self.proxy.clone();
        }
    }

    pub(crate) fn runtime_for(
        &self,
        source: ProviderSource,
        client_wire: WireApi,
    ) -> zenith_relay_core::Result<HostedTextRuntime> {
        let runtime = HostedTextRuntime::for_client(source, self.client.clone(), client_wire)?;
        Ok(match &self.path {
            Some(path) if path.workers.is_some() || path.proxy.is_some() => {
                runtime.with_transport(Arc::new(path.clone()))
            }
            _ => runtime,
        })
    }

    fn management_path(&self) -> Option<Arc<dyn HostedTransport>> {
        self.path
            .as_ref()
            .filter(|p| p.proxy.is_some())
            .map(|p| Arc::new(p.clone()) as Arc<dyn HostedTransport>)
    }

    pub async fn catalog(
        &self,
        source: &ProviderSource,
    ) -> zenith_relay_core::Result<zenith_relay_core::SourceDiscovery> {
        let mut catalog = zenith_relay_core::observed_hosted_catalog_via(
            self.catalog_client.as_ref().unwrap_or(&self.client),
            source,
            self.management_path(),
        )
        .await?;
        if let Some(plan) = self.plan {
            catalog
                .models
                .retain(|id| plan.connector().allows_model(id));
        }
        Ok(catalog)
    }

    pub async fn balance(
        &self,
        source: &ProviderSource,
    ) -> Option<zenith_relay_core::SourceProviderStats> {
        if let Some(plan) = self.plan {
            return plan.hosted_quota(&self.client, source).await;
        }
        zenith_relay_core::observed_hosted_balance_via(&self.client, source, self.management_path())
            .await
    }

    pub async fn execute(&self, request: reqwest::Request) -> io::Result<reqwest::Response> {
        if let Some(path) = &self.path
            && path.proxy.is_some()
        {
            return path.exchange(request).await;
        }
        self.client.execute(request).await.map_err(io::Error::other)
    }
}

impl TextRoute<'_> {
    pub(crate) fn transport(
        &self,
        raw: Option<&str>,
        revision: Option<i64>,
        tag: Option<[u8; 32]>,
    ) -> Result<Transport, &'static str> {
        let invalid = "proxy differs from approved route";
        if self.proxied != raw.is_some() || self.proxied != tag.is_some() {
            return Err(invalid);
        }
        let proxy = match &self.proxy {
            Some(pin) => Some(Arc::new(
                Proxy::verified(pin, raw.ok_or(invalid)?, revision.ok_or(invalid)?)
                    .ok_or(invalid)?,
            )),
            None => None,
        };
        // A proxied source never has a direct DNS route, even when a
        // consumer accidentally uses the request builder as a transport.
        let client = if proxy.is_some() {
            client_builder()
                .https_only(true)
                .dns_resolver(PinnedDns(None))
                .build()
                .map_err(|_| invalid)?
        } else {
            self.client(raw)?
        };
        let catalog_client = if let Some(ip) = self.grok_catalog_ipv4 {
            let url = Url::parse(self.endpoint).map_err(|_| invalid)?;
            let domain = url.domain().ok_or(invalid)?;
            Some(
                super::https_client(domain, (ip, 443).into())
                    .build()
                    .map_err(|_| invalid)?,
            )
        } else {
            None
        };
        let path = if proxy.is_some() || self.worker_egress {
            let url = Url::parse(self.inference_endpoint()).map_err(|_| invalid)?;
            Some(Exchange {
                client: client.clone(),
                host: url.domain().ok_or(invalid)?.to_owned(),
                pin: self.direct_ipv4.ok_or(invalid)?,
                proxy,
                workers: None,
                observe: None,
                tls: TLS.clone(),
            })
        } else {
            None
        };
        let proxy = tag.map(|tag| {
            let mut route = Route::new(
                tag,
                (self.endpoint.into(), self.direct_ipv4),
                self.proxy.as_ref().and_then(|p| p.ceiling),
                Arc::default(),
            );
            route.pin = self.proxy_ipv4();
            route
        });
        Ok(Transport {
            client,
            catalog_client,
            plan: None,
            proxy,
            path,
            source: self.source,
        })
    }
}

#[derive(Clone)]
struct Exchange {
    client: reqwest::Client,
    host: String,
    pin: Ipv4Addr,
    proxy: Option<Arc<Proxy>>,
    workers: Option<Arc<Pool>>,
    observe: Option<Route>,
    tls: TlsConnector,
}

impl HostedTransport for Exchange {
    fn exchange(&self, request: reqwest::Request) -> BoxFuture<'_, io::Result<reqwest::Response>> {
        Box::pin(self.send(request))
    }
}

struct Driver(tokio::task::JoinHandle<()>);
impl Drop for Driver {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Exchange {
    async fn secure(&self, host: &str, io: Pipe) -> io::Result<Pipe> {
        let name = host
            .to_owned()
            .try_into()
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        Ok(Box::new(self.tls.connect(name, io).await?))
    }

    async fn open(&self, lease: &mut Option<Lease>) -> io::Result<Pipe> {
        let mut phases = Measurement::default();
        let pipe = if let Some(proxy) = &self.proxy {
            match timeout(
                Duration::from_secs(4),
                self.through_proxy(proxy, &mut phases),
            )
            .await
            {
                Ok(Ok(pipe)) => pipe,
                _ => {
                    phases.failed = true;
                    if let Some(route) = &self.observe {
                        route.record(phases);
                    }
                    return Err(io::ErrorKind::NotConnected.into());
                }
            }
        } else {
            let node = lease.as_ref().ok_or(io::ErrorKind::NotConnected)?;
            match timeout(Duration::from_secs(4), node.connect(self.pin)).await {
                Ok(Ok(pipe)) => Box::new(pipe) as Pipe,
                _ => {
                    if let Some(node) = lease.take() {
                        node.fault();
                    }
                    return Err(io::ErrorKind::NotConnected.into());
                }
            }
        };
        let start = Instant::now();
        let tls = self.secure(&self.host, pipe).await?;
        phases.tls = Some(start.elapsed());
        if let Some(route) = &self.observe {
            route.record(phases);
            return Ok(Box::new(Meter::new(tls, route.clone())));
        }
        Ok(tls)
    }

    async fn send(&self, request: reqwest::Request) -> io::Result<reqwest::Response> {
        let url = request.url();
        if url.scheme() != "https"
            || url.domain() != Some(&self.host)
            || url.port().is_some()
            || zenith_relay_core::url_has_userinfo(url)
            || request.headers().contains_key(header::PROXY_AUTHORIZATION)
            || request.method() == hyper::Method::CONNECT
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut lease = self.workers.as_ref().and_then(|p| p.https(self.pin));
        if lease.is_none() && self.proxy.is_none() {
            // Only before any wire attempt, and only for a direct route.
            return self.client.execute(request).await.map_err(io::Error::other);
        }
        let deadline =
            Instant::now() + request.timeout().copied().unwrap_or(Duration::from_secs(8));
        let pipe = timeout_at(
            deadline.min(Instant::now() + Duration::from_secs(5)),
            self.open(&mut lease),
        )
        .await??;
        let mut http: Request<reqwest::Body> = request.try_into().map_err(io::Error::other)?;
        *http.uri_mut() = http
            .uri()
            .path_and_query()
            .ok_or(io::ErrorKind::InvalidInput)?
            .as_str()
            .parse()
            .map_err(io::Error::other)?;
        *http.version_mut() = hyper::Version::HTTP_11;
        http.headers_mut()
            .insert(header::HOST, self.host.parse().map_err(io::Error::other)?);
        http.headers_mut().insert(
            header::CONNECTION,
            header::HeaderValue::from_static("close"),
        );
        let (mut tx, driver) = http1::handshake(TokioIo::new(pipe))
            .await
            .map_err(io::Error::other)?;
        let guard = Driver(tokio::spawn(async move {
            let _ = timeout_at(deadline, driver).await;
        }));
        let response = timeout_at(deadline, tx.send_request(http))
            .await?
            .map_err(io::Error::other)?;
        Ok(response
            .map(|body| {
                let held = futures_util::stream::unfold(
                    (body.into_data_stream(), guard, lease),
                    |(mut stream, guard, lease)| async move {
                        if let Some(chunk) = stream.next().await {
                            let lease = if chunk.is_err() { None } else { lease };
                            Some((chunk, (stream, guard, lease)))
                        } else {
                            if let Some(node) = lease {
                                node.complete();
                            }
                            None
                        }
                    },
                );
                reqwest::Body::wrap_stream(held)
            })
            .into())
    }
}
