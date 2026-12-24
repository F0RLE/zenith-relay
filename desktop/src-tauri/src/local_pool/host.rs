use crate::local_pool::error::{ErrorCode, LocalPoolError, Result};
use crate::local_pool::models::BindScope;
use axum::response::IntoResponse;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{io::ErrorKind, net::SocketAddr, sync::Arc};
use tokio::{
    net::TcpListener,
    sync::{Mutex, oneshot, watch},
    time::{Duration, sleep, timeout},
};
use tower::ServiceExt;
use zenith_relay_core::GatewayRuntime;
use zenith_relay_core::protocol::{GatewayIssue, GatewayLifecycle};
use zenith_relay_core::usage::SocketRuntimeStart;
mod voice;

#[cfg(not(test))]
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(test)]
const SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(100);

// Windows can report an address as still in use for a moment after a clean
// listener shutdown. Retrying this narrow, local condition prevents a normal
// account/source import from being rolled back merely because the previous
// gateway listener is finishing its release.
const BIND_RETRY_DELAY: Duration = Duration::from_millis(50);
const BIND_RETRY_ATTEMPTS: usize = 5;

struct RunningGateway {
    address: SocketAddr,
    scope: BindScope,
    routes: watch::Sender<Option<GatewayRoutes>>,
    shutdown: oneshot::Sender<()>,
    task: tauri::async_runtime::JoinHandle<()>,
}

impl RunningGateway {
    fn runtime(&self) -> Arc<GatewayRuntime> {
        // Only detached listeners have their routes cleared.
        self.routes
            .borrow()
            .as_ref()
            .expect("published listener has routes")
            .runtime
            .clone()
    }

    fn close_routes(&self) {
        if let Some(routes) = self.routes.send_replace(None)
            && let Some(listener) = routes.voice
        {
            listener.stop();
        }
    }

    fn retire_runtime(&self) {
        if let Some(routes) = self.routes.borrow().as_ref() {
            routes.runtime.retire_for_replacement();
        }
    }
}

struct GatewayRoutes {
    voice: Option<voice::Listener>,
    runtime: Arc<GatewayRuntime>,
    router: axum::Router,
    network_router: Option<axum::Router>,
}

impl GatewayRoutes {
    fn new(runtime: Arc<GatewayRuntime>, scope: BindScope, voice: Option<voice::Listener>) -> Self {
        let mut router = zenith_relay_core::gateway::router(runtime.clone());
        if let Some(listener) = &voice {
            router = router.merge(listener.router(runtime.clone()));
        }
        Self {
            router,
            voice,
            network_router: (scope == BindScope::Lan).then(|| {
                zenith_relay_core::gateway::network_router(
                    runtime.clone(),
                    crate::local_pool::store::gateway_keys::LAN_GATEWAY_KEY_ID,
                )
            }),
            runtime,
        }
    }
}

#[derive(Default)]
enum GatewayHost {
    #[default]
    Stopped,
    Starting,
    Failed(GatewayIssue),
    Live(RunningGateway, Option<GatewayIssue>),
}

pub(crate) struct GatewaySnapshot {
    pub lifecycle: GatewayLifecycle,
    pub runtime: Option<Arc<GatewayRuntime>>,
}

#[derive(Clone, Default)]
pub struct GatewayManager {
    voice: Option<voice::Profile>,
    host: Arc<Mutex<GatewayHost>>,
    publications: Arc<AtomicU64>,
}

impl GatewayManager {
    pub(super) fn for_desktop(
        backups: std::path::PathBuf,
        store: Arc<std::sync::Mutex<super::store::LocalPoolStore>>,
        auto_start: bool,
    ) -> Self {
        Self {
            voice: Some(voice::Profile { backups, store }),
            host: Arc::new(Mutex::new(if auto_start {
                GatewayHost::Starting
            } else {
                GatewayHost::Stopped
            })),
            ..Self::default()
        }
    }

    async fn current(&self) -> tokio::sync::MutexGuard<'_, GatewayHost> {
        let mut host = self.host.lock().await;
        if let GatewayHost::Live(listener, _) = &*host
            && listener.task.inner().is_finished()
        {
            listener.close_routes();
            *host = GatewayHost::Failed(GatewayIssue::ListenerExited);
        }
        host
    }

    pub(super) async fn begin_start(&self) {
        let mut host = self.current().await;
        if !matches!(*host, GatewayHost::Live(..)) {
            *host = GatewayHost::Starting;
        }
    }

    pub(super) async fn finish_start(&self, problem: Option<GatewayIssue>) {
        let mut host = self.current().await;
        match (&mut *host, problem) {
            (GatewayHost::Live(_, issue), _) => *issue = problem,
            (GatewayHost::Starting, Some(reason)) => *host = GatewayHost::Failed(reason),
            (GatewayHost::Starting, None) => *host = GatewayHost::Stopped,
            _ => {}
        }
    }

    pub(super) async fn snapshot(&self) -> GatewaySnapshot {
        let host = self.current().await;
        let (lifecycle, runtime) = match &*host {
            GatewayHost::Stopped => (GatewayLifecycle::Stopped, None),
            GatewayHost::Starting => (GatewayLifecycle::Starting, None),
            GatewayHost::Failed(reason) => (GatewayLifecycle::Failed { reason: *reason }, None),
            GatewayHost::Live(listener, issue) => (
                match issue {
                    Some(reason) => GatewayLifecycle::Degraded { reason: *reason },
                    None => GatewayLifecycle::Running,
                },
                Some(listener.runtime()),
            ),
        };
        GatewaySnapshot { lifecycle, runtime }
    }

    // Called under `host` only after bind or replacement checks have succeeded.
    fn mark_publication(&self, runtime: &GatewayRuntime, replacement: bool) {
        let generation = self.publications.fetch_add(1, Ordering::Relaxed) + 1;
        let start = if replacement {
            SocketRuntimeStart::RuntimeReplacement
        } else if generation == 1 {
            SocketRuntimeStart::FirstListener
        } else {
            SocketRuntimeStart::ListenerRestart
        };
        runtime.mark_socket_runtime_start(start, generation);
    }

    #[cfg(test)]
    pub async fn start(&self, runtime: Arc<GatewayRuntime>, port: u16) -> Result<SocketAddr> {
        self.start_with_scope(runtime, port, BindScope::Localhost)
            .await
    }

    pub async fn start_with_scope(
        &self,
        runtime: Arc<GatewayRuntime>,
        port: u16,
        scope: BindScope,
    ) -> Result<SocketAddr> {
        let mut host = self.current().await;
        if let GatewayHost::Live(running_host, _) = &*host {
            return Ok(running_host.address);
        }
        let listener = bind_listener(port, scope).await.map_err(|error| {
            *host = GatewayHost::Failed(if error.kind() == ErrorKind::AddrInUse {
                GatewayIssue::PortInUse
            } else {
                GatewayIssue::Bind
            });
            LocalPoolError::new(
                ErrorCode::GatewayUnavailable,
                format!("failed to bind local gateway on port {port}: {error}"),
            )
        })?;
        let bound_address = listener.local_addr().map_err(|error| {
            *host = GatewayHost::Failed(GatewayIssue::Bind);
            LocalPoolError::new(ErrorCode::GatewayUnavailable, error.to_string())
        })?;
        let address = SocketAddr::from(([127, 0, 0, 1], bound_address.port()));
        let (shutdown, receiver) = oneshot::channel();
        self.mark_publication(&runtime, false);
        let voice = self
            .voice
            .clone()
            .map(|profile| voice::Listener::new(profile, address));
        let (routes, current_routes) =
            watch::channel(Some(GatewayRoutes::new(runtime, scope, voice)));
        // Resolve the current router for every request, not every connection:
        // keep-alive clients must observe changed credentials and membership.
        let service = tower::service_fn(move |request: axum::extract::Request| {
            let routes = current_routes.borrow();
            let stopping = routes.is_none();
            let peer = request
                .extensions()
                .get::<axum::extract::ConnectInfo<SocketAddr>>()
                .map(|peer| peer.0);
            let router = routes.as_ref().and_then(|routes| {
                if peer.is_some_and(|peer| peer.ip().is_loopback()) {
                    Some(routes.router.clone())
                } else if lan_request_allowed(peer, request.headers()) {
                    routes.network_router.clone()
                } else {
                    None
                }
            });
            async move {
                match router {
                    Some(router) => router.oneshot(request).await,
                    None if stopping => Ok((
                        axum::http::StatusCode::SERVICE_UNAVAILABLE,
                        "local gateway is stopping",
                    )
                        .into_response()),
                    None => Ok::<_, std::convert::Infallible>(
                        (
                            axum::http::StatusCode::FORBIDDEN,
                            "LAN access is not permitted",
                        )
                            .into_response(),
                    ),
                }
            }
        });
        let task = tauri::async_runtime::spawn(async move {
            let _ = axum::serve(
                listener,
                axum::Router::new()
                    .fallback_service(service)
                    .into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                let _ = receiver.await;
            })
            .await;
        });
        let listener = RunningGateway {
            address,
            scope,
            routes,
            shutdown,
            task,
        };
        *host = GatewayHost::Live(listener, None);
        Ok(address)
    }

    /// Publish a prepared runtime while keeping the listener active. Already
    /// dispatched streams keep their router; delayed old dispatches are fenced.
    /// A port change still needs the regular bind/rollback path.
    #[cfg(test)]
    pub async fn replace_runtime(&self, runtime: Arc<GatewayRuntime>, port: u16) -> bool {
        self.replace_runtime_with_scope(runtime, port, BindScope::Localhost)
            .await
    }

    pub async fn replace_runtime_with_scope(
        &self,
        runtime: Arc<GatewayRuntime>,
        port: u16,
        scope: BindScope,
    ) -> bool {
        let mut host = self.current().await;
        let GatewayHost::Live(gateway, issue) = &mut *host else {
            return false;
        };
        if gateway.address.port() != port || gateway.scope != scope {
            return false;
        }
        // Idempotent republication preserves the listener's active runtime.
        if gateway
            .routes
            .borrow()
            .as_ref()
            .is_some_and(|previous| Arc::ptr_eq(&previous.runtime, &runtime))
        {
            return true;
        }
        self.mark_publication(&runtime, true);
        let voice = gateway
            .routes
            .borrow()
            .as_ref()
            .and_then(|routes| routes.voice.clone());
        let next = GatewayRoutes::new(runtime, scope, voice);
        if let Some(previous) = gateway.routes.borrow().as_ref() {
            previous.runtime.retire_into_replacement(&next.runtime);
        }
        drop(gateway.routes.send_replace(Some(next)));
        *issue = None;
        true
    }

    pub async fn stop(&self) {
        self.stop_inner(GatewayHost::Stopped, false).await;
    }

    pub(super) async fn retire_for_restart(&self) {
        self.stop_inner(GatewayHost::Starting, true).await;
    }

    pub(super) async fn stop_after_settings_failure(&self) {
        self.stop_inner(GatewayHost::Failed(GatewayIssue::Settings), true)
            .await;
    }

    async fn stop_inner(&self, next: GatewayHost, retire: bool) {
        let running = {
            let mut host = self.host.lock().await;
            if retire && let GatewayHost::Live(gateway, _) = &*host {
                gateway.retire_runtime();
            }
            std::mem::replace(&mut *host, next)
        };
        if let GatewayHost::Live(running, _) = running {
            // Idle connection receivers must not retain the stopped runtime and its storage.
            running.close_routes();
            let _ = running.shutdown.send(());
            let mut task = running.task;
            if timeout(SHUTDOWN_TIMEOUT, &mut task).await.is_err() {
                task.abort();
                let _ = task.await;
            }
        }
    }

    pub async fn address(&self) -> Option<SocketAddr> {
        match &*self.current().await {
            GatewayHost::Live(listener, _) => Some(listener.address),
            _ => None,
        }
    }

    pub async fn runtime(&self) -> Option<Arc<GatewayRuntime>> {
        self.connection().await.map(|(_, runtime)| runtime)
    }

    pub(super) async fn connection(&self) -> Option<(SocketAddr, Arc<GatewayRuntime>)> {
        match &*self.current().await {
            GatewayHost::Live(listener, _) => Some((listener.address, listener.runtime())),
            _ => None,
        }
    }
}

fn lan_request_allowed(peer: Option<SocketAddr>, headers: &axum::http::HeaderMap) -> bool {
    peer.is_some_and(|peer| matches!(peer.ip(), std::net::IpAddr::V4(ip) if ip.is_private()))
        && !headers.contains_key(axum::http::header::ORIGIN)
        && headers
            .get(axum::http::header::HOST)
            .and_then(|host| host.to_str().ok())
            .and_then(|host| host.parse::<axum::http::uri::Authority>().ok())
            .and_then(|host| host.host().parse::<std::net::Ipv4Addr>().ok())
            .is_some_and(|host| host.is_private())
}

async fn bind_listener(port: u16, scope: BindScope) -> std::io::Result<TcpListener> {
    let mut retries = 0;
    loop {
        match TcpListener::bind((
            if scope == BindScope::Lan {
                "0.0.0.0"
            } else {
                "127.0.0.1"
            },
            port,
        ))
        .await
        {
            Ok(listener) => return Ok(listener),
            Err(error) if error.kind() == ErrorKind::AddrInUse && retries < BIND_RETRY_ATTEMPTS => {
                retries += 1;
                sleep(BIND_RETRY_DELAY).await;
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
#[path = "host/policy_tests.rs"]
mod policy_tests;

#[cfg(test)]
mod tests;
