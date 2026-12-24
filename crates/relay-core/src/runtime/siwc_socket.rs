//! Same-grant Responses continuation behind the existing HTTP/SSE executor.
use super::{AuthorizationDispatch, AuthorizedRequestError, GatewayRuntime, PreparedAuthorization};
use crate::gateway::websocket::transport::{self, UpstreamWebSocket};
use crate::usage::workload::{CodexUsageTask, MEMORY_EXTRACTION};
use crate::usage::{
    ConnectionResetReason, RequestPayloadDiagnostics, SocketRuntimeObservation, SocketRuntimeStart,
    TransportMode, UsageWorkload,
};
use futures_util::{FutureExt, SinkExt, StreamExt};
use reqwest::{Method, Request, Response, StatusCode, header};
use reqwest_websocket::Message;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

mod idle;
mod planner;
mod store;
mod stream;
#[cfg(test)]
mod tests;

pub(crate) use planner::{CatalogReplay, NativeCatalog, SocketCatalogTools};
pub(super) use planner::{PublicInputProof, duplicate_turn};
pub(super) use store::SessionObservations;

const MAX_SESSIONS: usize = 32;
const IDLE_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_AGE: Duration = Duration::from_secs(55 * 60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Only an explicit extraction marker identifies independent memory jobs.
/// Consolidation is a multi-turn conversation and keeps its own checkpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum SocketScope {
    Conversation,
    Memory,
    Extraction,
    Background,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BusyLane {
    Wait,
    IsolateExtraction,
}

impl SocketScope {
    fn for_task(task: Option<&CodexUsageTask>) -> Self {
        match task.map(|task| task.workload) {
            Some(UsageWorkload::Memory) if task == Some(&MEMORY_EXTRACTION) => Self::Extraction,
            Some(UsageWorkload::Memory) => Self::Memory,
            Some(UsageWorkload::Background) => Self::Background,
            _ => Self::Conversation,
        }
    }

    fn on_busy(self, prewarm: bool, has_catalog: bool) -> BusyLane {
        // Warmups and discovery can depend on the retained lane. Only plain
        // extractions with self-contained input can bypass its normal wait.
        if self == Self::Extraction && !prewarm && !has_catalog {
            BusyLane::IsolateExtraction
        } else {
            BusyLane::Wait
        }
    }
}

#[derive(Default)]
pub(super) struct SocketStore {
    lanes: RwLock<HashMap<planner::Fingerprint, Arc<AsyncMutex<Lane>>>>,
    // Only accessed under the exclusive lanes lock, never on the warm path.
    losses: std::sync::Mutex<store::LaneLosses>,
    published: OnceLock<(SocketRuntimeStart, u64, Instant)>,
}

struct Lane {
    idle: Option<idle::IdleSocket>,
    touched: Instant,
    authority: Option<SocketAuthority>,
    reset_reason: Option<ConnectionResetReason>,
    remembered_catalog: Option<(planner::Fingerprint, SocketCatalogTools)>,
    pending_catalog: Option<PendingCatalogMemory>,
}

struct PendingCatalogMemory {
    proof: (planner::Fingerprint, SocketCatalogTools),
    approval: CatalogCheckpointApproval,
}

struct IdleConnection {
    socket: UpstreamWebSocket,
    opened: Instant,
    opened_with_web_search: bool,
    checkpoint: Option<planner::Checkpoint>,
}

impl IdleConnection {
    fn new(socket: UpstreamWebSocket, opened_with_web_search: bool) -> Self {
        Self {
            socket,
            opened: Instant::now(),
            opened_with_web_search,
            checkpoint: None,
        }
    }
}

#[derive(Eq, PartialEq)]
struct SocketAuthority {
    credential: [u8; 32],
    incarnation: super::AuthorizationIncarnation,
}

impl Lane {
    fn new() -> Self {
        Self {
            idle: None,
            touched: Instant::now(),
            authority: None,
            reset_reason: Some(ConnectionResetReason::NewSession),
            remembered_catalog: None,
            pending_catalog: None,
        }
    }

    fn bind(&mut self, authority: SocketAuthority) {
        if self.authority.as_ref() != Some(&authority) {
            self.idle = None;
            self.remembered_catalog = None;
            self.pending_catalog = None;
            if let Some(previous) = &self.authority {
                self.reset_reason = Some(if previous.credential != authority.credential {
                    ConnectionResetReason::CredentialChanged
                } else {
                    ConnectionResetReason::AuthorizationChanged
                });
            }
            self.authority = Some(authority);
        }
    }

    fn recall_catalog(
        &mut self,
        catalog: Option<&dyn NativeCatalog>,
    ) -> Option<SocketCatalogTools> {
        if let Some(pending) = self.pending_catalog.take()
            && pending.approval.is_public()
        {
            self.remembered_catalog = Some(pending.proof);
        }
        let contract = catalog?.replay().contract();
        let (recorded, tools) = self.remembered_catalog.as_ref()?;
        (*recorded == contract).then(|| tools.clone())
    }

    async fn take_reusable(
        &mut self,
        request: &planner::PreparedRequest,
    ) -> Option<IdleConnection> {
        self.idle
            .take()?
            .resume_for(request)
            .await
            .inspect_err(|&reason| self.reset_reason = Some(reason))
            .ok()
    }
}

pub(crate) enum PreparedSocket {
    NotApplicable,
    Rejected(Response),
    HttpFallback {
        rejection: Response,
        diagnostics: SocketHttpFallback,
        restored: Option<(Vec<u8>, SocketCatalogTools)>,
    },
    Ready(Box<PendingSocket>),
}

#[derive(Clone, Copy)]
pub(crate) struct SocketHttpFallback {
    handshake_ms: u64,
    session_wait_ms: u64,
}

impl SocketHttpFallback {
    pub(crate) fn observe(self, transport: &mut crate::usage::TransportDiagnostics) {
        transport.upstream = crate::UsageTransport::Http;
        transport.fallback_reason =
            Some(crate::usage::TransportFallbackReason::WebsocketUnavailable);
        transport.handshake_ms = Some(self.handshake_ms);
        transport.session_wait_ms = Some(self.session_wait_ms);
        transport.connection_reused = None;
        transport.connection_reset_reason = None;
        transport.set_socket_timer(None);
        transport.response_format = None;
    }
}

pub(crate) struct PendingSocket {
    lane: OwnedMutexGuard<Lane>,
    connection: IdleConnection,
    plan: planner::Plan,
    response_id: Option<String>,
    completed_output: crate::gateway::NativeReplayCapture,
    catalog_approval: Option<CatalogCheckpointApproval>,
    url: url::Url,
    diagnostics: SocketDiagnostics,
    pub(super) peer_close: super::attempt::SiwcPeerClose,
    pub(super) payload_diagnostics: Option<RequestPayloadDiagnostics>,
}

/// One physical generation. The socket may become idle before native catalog
/// validation finishes, but its checkpoint is not usable until approved.
#[derive(Clone, Default)]
pub(crate) struct CatalogCheckpointApproval {
    status: Arc<AtomicU8>,
    public_input: Option<Arc<PublicInputProof>>,
}

impl CatalogCheckpointApproval {
    const LOOKUP: u8 = 1;
    const PUBLIC: u8 = 2;
    // Still unusable until discovery independently approves the public output.
    const COMPLETE_CHAIN: u8 = 3;

    fn mark_complete_chain(&self) {
        self.status.store(Self::COMPLETE_CHAIN, Ordering::Release);
    }

    pub(crate) fn approve_public(
        self,
        route: &super::ExecutorRoute,
        catalog: Option<&dyn NativeCatalog>,
    ) {
        if self.status.load(Ordering::Acquire) == Self::COMPLETE_CHAIN
            && catalog.is_some_and(|catalog| catalog.replay().public_receipt_confirmed())
        {
            let _ = route
                .attempt
                .siwc_public_output
                .set(self.public_input.clone());
        }
        self.approve();
    }

    pub(crate) fn approve(self) {
        self.status.store(Self::PUBLIC, Ordering::Release);
    }

    pub(crate) fn approve_lookup(self) {
        self.status.store(Self::LOOKUP, Ordering::Release);
    }

    fn permits_continuation(&self, private_lookup: bool) -> bool {
        match self.status.load(Ordering::Acquire) {
            Self::PUBLIC => true,
            Self::LOOKUP => private_lookup,
            _ => false,
        }
    }

    fn is_public(&self) -> bool {
        self.status.load(Ordering::Acquire) == Self::PUBLIC
    }

    fn is_lookup(&self) -> bool {
        self.status.load(Ordering::Acquire) == Self::LOOKUP
    }
}

#[derive(Clone)]
pub(crate) struct SocketDiagnostics {
    pub(crate) reused: bool,
    pub(crate) handshake_ms: Option<u64>,
    pub(crate) session_wait_ms: Option<u64>,
    pub(crate) reset_reason: Option<ConnectionResetReason>,
    pub(crate) timing: Option<crate::usage::SocketTimer>,
}

impl GatewayRuntime {
    /// Mark the first publication of this graph, not its construction or a policy edit.
    pub fn mark_socket_runtime_start(&self, start: SocketRuntimeStart, generation: u64) {
        self.session_state
            .siwc_sockets
            .published
            .get_or_init(|| (start, generation, Instant::now()));
    }

    pub fn socket_runtime_observation(&self) -> Option<SocketRuntimeObservation> {
        let &(start, generation, published) = self.session_state.siwc_sockets.published.get()?;
        Some(SocketRuntimeObservation {
            start,
            generation,
            age_ms: published.elapsed().as_millis() as u64,
            prior_session_generation: None,
            prior_turn_parked: None,
        })
    }

    pub(super) async fn prepare_siwc_socket(
        &self,
        candidate: &str,
        request: &Request,
        prepared: &PreparedAuthorization,
        dispatch: AuthorizationDispatch<'_>,
        diagnostics_mode: Option<TransportMode>,
    ) -> Result<PreparedSocket, AuthorizedRequestError> {
        if !self.is_siwc_account(candidate)
            || !requires_text_socket(request)
            || dispatch
                .budget
                .is_some_and(|budget| budget.is_image_generation())
        {
            return Ok(PreparedSocket::NotApplicable);
        }
        if dispatch.budget.is_none() || dispatch.lease.is_none() {
            return Err(required(
                StatusCode::SERVICE_UNAVAILABLE,
                "SIWC WebSocket generation requires an active dispatch lease and budget",
            ));
        }
        if !eligible_endpoint(request) {
            return Err(required(
                StatusCode::BAD_REQUEST,
                "SIWC generation requires the public Responses WebSocket endpoint",
            ));
        }
        let parse_started = diagnostics_mode.map(|_| Instant::now());
        let payload = request
            .body()
            .and_then(reqwest::Body::as_bytes)
            .and_then(|bytes| planner::parse_observed(bytes, diagnostics_mode.is_some()))
            .ok_or_else(|| {
                required(
                    StatusCode::BAD_REQUEST,
                    "The prepared SIWC request is incompatible with Responses WebSocket generation",
                )
            })?;
        let parse_ms = parse_started.map(|start| start.elapsed().as_millis() as u64);
        let scope = SocketScope::for_task(
            dispatch
                .usage_event
                .and_then(|usage| self.request_origin(&usage.event.request_id)),
        );
        let key = dispatch.usage_event.and_then(|usage| {
            let event = usage.event;
            let context = usage
                .siwc_socket_context
                .or(event.client_context_id.as_deref())
                .filter(|s| !s.is_empty())?;
            payload.session_key(
                &event.local_key_id,
                candidate,
                context,
                request.url(),
                scope,
            )
        });
        let catalog = dispatch.usage_event.and_then(|usage| usage.siwc_catalog);
        let (mut lane, session_wait_ms) = self
            .session_state
            .siwc_sockets
            .acquire_for(key, scope.on_busy(payload.is_prewarm(), catalog.is_some()))
            .await;
        if !dispatch.budget.expect("checked budget").can_dispatch() {
            return Err(AuthorizedRequestError::DispatchBudgetExhausted);
        }
        let prior_idle_ms = diagnostics_mode
            .filter(|_| lane.idle.is_some())
            .map(|_| lane.touched.elapsed().as_millis() as u64);
        {
            // Waiting must not let a stale preparation discard a newer socket.
            let _guard = prepared
                .dispatch_guard(self, candidate)
                .ok_or(AuthorizedRequestError::NotReplayable)?;
            lane.bind(SocketAuthority {
                credential: prepared.credential_fingerprint(),
                incarnation: prepared.incarnation(),
            });
        }
        let remembered = lane.recall_catalog(catalog);
        let mut connection = lane.take_reusable(&payload).await;
        let reused = connection.is_some();
        let reset_reason = if reused { None } else { lane.reset_reason };
        let mut socket_runtime = diagnostics_mode
            .filter(|_| reset_reason == Some(ConnectionResetReason::NewSession))
            .and_then(|_| self.socket_runtime_observation());
        let mut handshake_ms = None;
        if connection.is_none() {
            let budget = dispatch.budget.expect("checked budget");
            budget.with_budget(|budget| {
                let _guard = prepared
                    .dispatch_guard(self, candidate)
                    .ok_or(AuthorizedRequestError::NotReplayable)?;
                if !budget.can_dispatch() {
                    return Err(AuthorizedRequestError::DispatchBudgetExhausted);
                }
                budget
                    .start_wire_attempt()
                    .ok_or(AuthorizedRequestError::DispatchBudgetExhausted)?;
                Ok::<_, AuthorizedRequestError>(())
            })?;
            let mut headers = request.headers().clone();
            headers.remove(header::CONTENT_LENGTH);
            headers.remove(header::CONTENT_TYPE);
            headers.remove(header::ACCEPT);
            let started = Instant::now();
            let opened = tokio::time::timeout(
                CONNECT_TIMEOUT,
                transport::upgrade_siwc(
                    self.websocket_client(candidate)
                        .get(request.url().clone())
                        .headers(headers),
                ),
            )
            .await;
            handshake_ms = Some(started.elapsed().as_millis() as u64);
            let upgrade = match opened {
                Ok(Ok(upgrade)) => upgrade,
                _ => {
                    return Err(required(
                        StatusCode::BAD_GATEWAY,
                        "SIWC WebSocket connection failed before generation",
                    ));
                }
            };
            if upgrade.status() != StatusCode::SWITCHING_PROTOCOLS {
                let status = upgrade.status();
                // Only an explicit unsupported upgrade permits the original
                // stateless POST. No response.create has been sent yet.
                if !payload.is_prewarm()
                    && matches!(
                        status,
                        StatusCode::METHOD_NOT_ALLOWED
                            | StatusCode::UPGRADE_REQUIRED
                            | StatusCode::NOT_IMPLEMENTED
                    )
                {
                    return Ok(PreparedSocket::HttpFallback {
                        rejection: upgrade.into_inner(),
                        diagnostics: SocketHttpFallback {
                            handshake_ms: handshake_ms.expect("measured upgrade"),
                            session_wait_ms,
                        },
                        restored: payload.restore_http_catalog(catalog, remembered.as_ref()),
                    });
                }
                return if status.is_client_error() || status.is_server_error() {
                    Ok(PreparedSocket::Rejected(upgrade.into_inner()))
                } else {
                    Err(required(
                        StatusCode::BAD_GATEWAY,
                        "SIWC provider did not accept the required WebSocket upgrade",
                    ))
                };
            }
            let Ok(Ok(socket)) =
                tokio::time::timeout(CONNECT_TIMEOUT, upgrade.into_websocket()).await
            else {
                return Err(required(
                    StatusCode::BAD_GATEWAY,
                    "SIWC WebSocket upgrade failed before generation",
                ));
            };
            connection = Some(IdleConnection::new(socket, payload.web_search_enabled()));
        }
        let connection = connection.expect("connected socket");
        let plan_started = diagnostics_mode.map(|_| Instant::now());
        let attempt = dispatch.usage_event.and_then(|usage| usage.siwc_attempt);
        let mut plan = payload
            .with_tool_turn(attempt.map(|a| a.siwc_tool_turn).unwrap_or_default())
            .with_diagnostics(
                diagnostics_mode.is_some(),
                dispatch
                    .usage_event
                    .and_then(|usage| usage.event.client_context_id.as_deref()),
            )
            .plan_with_origin(
                connection.checkpoint.as_ref(),
                catalog,
                remembered.as_ref().filter(|_| !reused),
                attempt.map(|a| &a.siwc_origin),
            );
        let payload_diagnostics = plan_started.map(|start| {
            let mut diagnostics =
                RequestPayloadDiagnostics::planned(plan.payload.len(), plan.full_request_reason);
            diagnostics.socket_age_ms = reused.then(|| {
                start
                    .saturating_duration_since(connection.opened)
                    .as_millis() as u64
            });
            diagnostics.socket_prior_idle_ms = prior_idle_ms;
            diagnostics.socket_parse_ms = parse_ms;
            diagnostics.socket_plan_ms = Some(start.elapsed().as_millis() as u64);
            diagnostics.socket_settings_changes = std::mem::take(&mut plan.settings_changes);
            diagnostics.socket_catalog_disabled = plan.state.catalog_disabled.then_some(true);
            diagnostics.socket_prior_turn_omissions = plan.prior_turn_omissions;
            diagnostics.socket_materialized_turns = plan.materialized_turns;
            diagnostics.socket_restored_tools = plan.restored_tools;
            if !reused {
                diagnostics.socket_preparation_refreshed = prepared
                    .token_status
                    .map(|status| status == crate::accounts::PrepareStatus::Refreshed);
            }
            diagnostics.socket_cache_baseline = plan.cache_baseline.take();
            diagnostics.socket_input_comparison = plan.input_comparison;
            if let (Some(runtime), Some(key)) = (&mut socket_runtime, key)
                && let Some(prior) =
                    crate::poison::mutex(&self.continuation_state.socket_observations)
                        .observe(key, runtime.generation)
            {
                runtime.prior_session_generation = Some(prior.generation);
                if prior.generation < runtime.generation {
                    runtime.prior_turn_parked = prior.turn_parked;
                }
            }
            diagnostics.socket_runtime = socket_runtime;
            diagnostics.socket_output_mismatch = plan.output_mismatch.clone();
            diagnostics.socket_output_reconciled = plan.output_reconciled;
            diagnostics
        });
        lane.touched = Instant::now();
        lane.reset_reason = Some(ConnectionResetReason::ResponseInterrupted);
        let catalog_approval = catalog.map(|_| CatalogCheckpointApproval {
            public_input: plan.public_input.take(),
            ..Default::default()
        });
        Ok(PreparedSocket::Ready(Box::new(PendingSocket {
            lane,
            connection,
            plan,
            response_id: None,
            completed_output: crate::gateway::NativeReplayCapture::default(),
            catalog_approval,
            url: request.url().clone(),
            diagnostics: SocketDiagnostics {
                reused,
                handshake_ms,
                session_wait_ms: diagnostics_mode.map(|_| session_wait_ms),
                reset_reason,
                timing: diagnostics_mode.map(|_| Arc::default()),
            },
            peer_close: Default::default(),
            payload_diagnostics,
        })))
    }
}

fn requires_text_socket(request: &Request) -> bool {
    request.method() == Method::POST && !request.url().path().starts_with("/v1/images/")
}

fn eligible_endpoint(request: &Request) -> bool {
    let url = request.url();
    #[cfg(test)]
    if url.scheme() == "http" && url.host_str() == Some("127.0.0.1") {
        return request.method() == Method::POST
            && matches!(url.path(), "/responses" | "/v1/responses")
            && url.query().is_none()
            && url.username().is_empty()
            && url.password().is_none();
    }
    request.method() == Method::POST
        && url.scheme() == "https"
        && url.host_str() == Some("api.openai.com")
        && url.port_or_known_default() == Some(443)
        && url.path() == "/v1/responses"
        && url.query().is_none()
        && url.username().is_empty()
        && url.password().is_none()
}

fn required(status: StatusCode, message: &'static str) -> AuthorizedRequestError {
    AuthorizedRequestError::WebsocketRequired { status, message }
}

async fn ready_for_reuse(socket: &mut UpstreamWebSocket) -> Result<(), ConnectionResetReason> {
    for _ in 0..8 {
        match socket.next().now_or_never() {
            None => return Ok(()),
            Some(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {
                if tokio::time::timeout(Duration::from_secs(1), socket.flush())
                    .await
                    .map_or(true, |v| v.is_err())
                {
                    return Err(ConnectionResetReason::HeartbeatFailed);
                }
            }
            Some(Some(Ok(Message::Text(_) | Message::Binary(_)))) => {
                return Err(ConnectionResetReason::PendingFrame);
            }
            _ => return Err(ConnectionResetReason::ConnectionClosed),
        }
    }
    Err(ConnectionResetReason::PendingFrame)
}

impl SocketDiagnostics {
    pub(crate) fn observe(&self, transport: &mut crate::usage::TransportDiagnostics) {
        transport.upstream = crate::UsageTransport::Websocket;
        transport.fallback_reason = None;
        transport.http_version = None;
        transport.upstream_http_status = None;
        transport.response_headers_ms = None;
        transport.response_format = Some(crate::usage::TransportResponseFormat::WebsocketFrames);
        transport.connection_reused = Some(self.reused);
        transport.connection_reset_reason = self.reset_reason;
        transport.handshake_ms = self.handshake_ms;
        transport.session_wait_ms = self.session_wait_ms;
        transport.set_socket_timer(self.timing.as_ref());
    }
}

impl PendingSocket {
    pub(super) fn observe_pending(&self, event: &mut crate::UsageEvent) {
        if let Some(transport) = event
            .routing
            .as_mut()
            .and_then(|routing| routing.transport.as_mut())
        {
            self.diagnostics.observe(transport);
            // An interrupted compressed send has no measured encoded size.
            transport.request_payload = self.payload_diagnostics.clone().filter(|_| {
                !self
                    .connection
                    .socket
                    .compression_candidate(self.plan.payload.len())
            });
        }
    }
}
