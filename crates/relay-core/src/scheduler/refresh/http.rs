//! Per-provider-HTTP admission, independent of scheduled jobs and inference leases.
//! Only sanitized origins and bounded waiter metadata are retained here.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};
use url::Url;

pub use super::capacity::ManagementClass as HttpClass;
use super::capacity::OriginCapacity;
use crate::{is_http_endpoint, url_has_userinfo};

#[derive(Clone, Copy, Debug)]
pub struct HttpLimits {
    pub concurrent: usize,
    pub per_origin: usize,
    pub reserved_auth: usize,
    pub max_waiters: usize,
    pub max_wait: Duration,
}

impl Default for HttpLimits {
    fn default() -> Self {
        Self {
            concurrent: 8,
            per_origin: 3,
            reserved_auth: 1,
            max_waiters: 128,
            max_wait: Duration::from_secs(30),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HttpAdmissionError {
    InvalidOrigin,
    Full,
    TimedOut,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HttpTransportPhase {
    Build,
    /// Connection setup of the failing attempt. Earlier sends are possible
    /// if the caller's client follows redirects or retries.
    Connect,
    Exchange,
}

/// The transport error is deliberately not retained or rendered: reqwest may
/// include a user-supplied URL (including a secret query) in its error text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HttpSendError {
    Admission(HttpAdmissionError),
    Stale,
    Transport {
        phase: HttpTransportPhase,
        timeout: bool,
    },
}

impl HttpSendError {
    pub fn is_timeout(self) -> bool {
        matches!(self, Self::Transport { timeout: true, .. })
    }
}

/// Supplemental evidence only, never an input to admission or retry policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HttpConnectIssue {
    ProxyAuthRequired,
    ProxyTunnel,
    Refused,
    Reset,
    Unreachable,
}

fn connect_issue(error: &reqwest::Error) -> Option<HttpConnectIssue> {
    use hyper_util::client::legacy::connect::{HttpConnector, proxy::Tunnel};
    use hyper_util::service::TowerToHyperService;
    use std::error::Error;
    use std::io::ErrorKind;
    // A CONNECT rejection is a typed connector error, not an issuer response.
    // Refer to the public service error type rather than parsing error text.
    type TunnelService = TowerToHyperService<Tunnel<HttpConnector>>;
    type TunnelError = <TunnelService as hyper::service::Service<hyper::Uri>>::Error;
    let mut source = error.source();
    for _ in 0..12 {
        let cause = source?;
        if let Some(tunnel) = cause.downcast_ref::<TunnelError>() {
            match tunnel {
                TunnelError::ProxyAuthRequired => return Some(HttpConnectIssue::ProxyAuthRequired),
                TunnelError::TunnelUnsuccessful
                | TunnelError::ProxyHeadersTooLong
                | TunnelError::TunnelUnexpectedEof => return Some(HttpConnectIssue::ProxyTunnel),
                _ => {}
            }
        }
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            match io.kind() {
                ErrorKind::ConnectionRefused => return Some(HttpConnectIssue::Refused),
                ErrorKind::ConnectionReset => return Some(HttpConnectIssue::Reset),
                ErrorKind::NetworkUnreachable | ErrorKind::HostUnreachable => {
                    return Some(HttpConnectIssue::Unreachable);
                }
                _ => {}
            }
        }
        source = cause.source();
    }
    None
}

/// One gate per provider-facing process. Every management path, including
/// login/import paths outside the periodic scheduler, joins the same budget.
pub fn management_http_gate() -> Arc<ManagementHttpGate> {
    static GATE: OnceLock<Arc<ManagementHttpGate>> = OnceLock::new();
    GATE.get_or_init(|| ManagementHttpGate::new(HttpLimits::default()).expect("valid HTTP limits"))
        .clone()
}

/// A revision/ownership fence checked immediately before every physical send.
/// No account ID, credential, URL path or provider payload is retained by the
/// gate itself. Owners use this for requests whose configuration may change
/// while an admission waiter is pending.
#[derive(Clone, Default)]
pub struct ManagementHttpScope {
    freshness_check: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    hosted: Option<Arc<dyn crate::transport::HostedTransport>>,
}

impl ManagementHttpScope {
    pub fn checked(check: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        Self {
            freshness_check: Some(Arc::new(check)),
            hosted: None,
        }
    }

    pub(crate) fn hosted(transport: Arc<dyn crate::transport::HostedTransport>) -> Self {
        Self {
            freshness_check: None,
            hosted: Some(transport),
        }
    }

    pub async fn send(
        &self,
        client: &reqwest::Client,
        request: reqwest::RequestBuilder,
        class: HttpClass,
    ) -> Result<(reqwest::Response, HttpPermit), HttpSendError> {
        if let Some(transport) = &self.hosted {
            let request = request.build().map_err(|_| HttpSendError::Transport {
                phase: HttpTransportPhase::Build,
                timeout: false,
            })?;
            let permit = management_http_gate()
                .acquire(request.url(), class)
                .await
                .map_err(HttpSendError::Admission)?;
            let response =
                transport
                    .exchange(request)
                    .await
                    .map_err(|e| HttpSendError::Transport {
                        phase: HttpTransportPhase::Exchange,
                        timeout: e.kind() == std::io::ErrorKind::TimedOut,
                    })?;
            return Ok((response, permit));
        }
        management_http_gate()
            .send_if_current(client, request, class, || {
                self.freshness_check.as_ref().is_none_or(|check| check())
            })
            .await
    }
}

struct Waiter {
    id: u64,
    origin: String,
    class: HttpClass,
}

struct State {
    next_id: u64,
    capacity: OriginCapacity,
    waiters: VecDeque<Waiter>,
}

/// Each host owns one instance for all its provider management HTTP calls.
pub struct ManagementHttpGate {
    limits: HttpLimits,
    state: Mutex<State>,
    changed: Notify,
}

pub struct HttpPermit {
    gate: Arc<ManagementHttpGate>,
    origin: String,
    class: HttpClass,
}

struct Waiting {
    gate: Arc<ManagementHttpGate>,
    id: u64,
    active: bool,
}

impl ManagementHttpGate {
    pub fn new(limits: HttpLimits) -> Result<Arc<Self>, &'static str> {
        let invalid = "invalid management HTTP limits";
        if limits.per_origin > limits.concurrent
            || limits.concurrent > 1_024
            || limits.max_waiters == 0
            || limits.max_waiters > 1_024
            || limits.max_wait.is_zero()
            || limits.max_wait > Duration::from_secs(120)
        {
            return Err(invalid);
        }
        let capacity =
            OriginCapacity::new(limits.concurrent, limits.per_origin, limits.reserved_auth)
                .ok_or(invalid)?;
        Ok(Arc::new(Self {
            limits,
            state: Mutex::new(State {
                next_id: 0,
                capacity,
                waiters: VecDeque::new(),
            }),
            changed: Notify::new(),
        }))
    }

    pub async fn acquire(
        self: &Arc<Self>,
        url: &Url,
        class: HttpClass,
    ) -> Result<HttpPermit, HttpAdmissionError> {
        if !is_http_endpoint(url) || url_has_userinfo(url) {
            return Err(HttpAdmissionError::InvalidOrigin);
        }
        let origin = url.origin().ascii_serialization();
        if origin.len() > 512 {
            return Err(HttpAdmissionError::InvalidOrigin);
        }
        let deadline = Instant::now() + self.limits.max_wait;
        let mut waiting = None;
        loop {
            // Subscribe before inspecting the state: release/cancel cannot be
            // lost in the gap between checking capacity and sleeping.
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut gate_state = crate::poison::mutex(&self.state);
                if Instant::now() >= deadline {
                    return Err(HttpAdmissionError::TimedOut);
                }
                let turn = gate_state
                    .waiters
                    .iter()
                    .find(|waiter| gate_state.capacity.allows(&waiter.origin, waiter.class));
                if gate_state.capacity.allows(&origin, class)
                    && turn.is_none_or(|waiter| {
                        Some(waiter.id) == waiting.as_ref().map(|waiting: &Waiting| waiting.id)
                    })
                {
                    if let Some(mut waiter) = waiting.take() {
                        gate_state
                            .waiters
                            .retain(|queued_waiter| queued_waiter.id != waiter.id);
                        waiter.active = false;
                    }
                    gate_state.capacity.acquire(&origin, class);
                    drop(gate_state);
                    self.changed.notify_waiters();
                    return Ok(HttpPermit {
                        gate: self.clone(),
                        origin,
                        class,
                    });
                }
                if waiting.is_none() {
                    // An ordinary burst must not consume the last waiter
                    // slot needed by login or token recovery. Reserving only
                    // active permits would still reject Auth at a full queue.
                    if gate_state.waiters.len() >= self.limits.max_waiters
                        || (class == HttpClass::Ordinary
                            && gate_state.waiters.len()
                                >= self
                                    .limits
                                    .max_waiters
                                    .saturating_sub(self.limits.reserved_auth))
                    {
                        return Err(HttpAdmissionError::Full);
                    }
                    gate_state.next_id = gate_state
                        .next_id
                        .checked_add(1)
                        .ok_or(HttpAdmissionError::Full)?;
                    let waiter_id = gate_state.next_id;
                    gate_state.waiters.push_back(Waiter {
                        id: waiter_id,
                        origin: origin.clone(),
                        class,
                    });
                    waiting = Some(Waiting {
                        gate: self.clone(),
                        id: waiter_id,
                        active: true,
                    });
                }
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return Err(HttpAdmissionError::TimedOut);
            }
        }
    }

    /// Acquire for each actual HTTP attempt. The caller must keep the returned
    /// permit until the response body has been fully read or discarded. A 401
    /// retry, auth recovery, or second endpoint gets a separate permit.
    pub async fn send(
        self: &Arc<Self>,
        client: &reqwest::Client,
        request: reqwest::RequestBuilder,
        class: HttpClass,
    ) -> Result<(reqwest::Response, HttpPermit), HttpSendError> {
        self.send_if_current(client, request, class, || true).await
    }

    pub async fn send_if_current(
        self: &Arc<Self>,
        client: &reqwest::Client,
        request: reqwest::RequestBuilder,
        class: HttpClass,
        is_current: impl Fn() -> bool,
    ) -> Result<(reqwest::Response, HttpPermit), HttpSendError> {
        self.send_checked(
            client,
            request,
            class,
            || is_current().then_some(()).ok_or(HttpSendError::Stale),
            || Ok(()),
            |error, _| error,
        )
        .await
    }

    pub(crate) async fn send_checked<E>(
        self: &Arc<Self>,
        client: &reqwest::Client,
        request: reqwest::RequestBuilder,
        class: HttpClass,
        check: impl Fn() -> Result<(), E>,
        before_send: impl FnOnce() -> Result<(), E>,
        map_error: impl Fn(HttpSendError, Option<HttpConnectIssue>) -> E,
    ) -> Result<(reqwest::Response, HttpPermit), E> {
        check()?;
        let built_request = request.build().map_err(|_| {
            map_error(
                HttpSendError::Transport {
                    phase: HttpTransportPhase::Build,
                    timeout: false,
                },
                None,
            )
        })?;
        let permit = self
            .acquire(built_request.url(), class)
            .await
            .map_err(|error| map_error(HttpSendError::Admission(error), None))?;
        check()?;
        before_send()?;
        let response = client.execute(built_request).await.map_err(|error| {
            let (phase, issue) = if error.is_connect() {
                (HttpTransportPhase::Connect, connect_issue(&error))
            } else {
                (HttpTransportPhase::Exchange, None)
            };
            map_error(
                HttpSendError::Transport {
                    phase,
                    timeout: error.is_timeout(),
                },
                issue,
            )
        })?;
        Ok((response, permit))
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut gate_state = crate::poison::mutex(&self.gate.state);
        gate_state
            .waiters
            .retain(|queued_waiter| queued_waiter.id != self.id);
        drop(gate_state);
        self.gate.changed.notify_waiters();
    }
}

impl Drop for HttpPermit {
    fn drop(&mut self) {
        let mut gate_state = crate::poison::mutex(&self.gate.state);
        gate_state.capacity.release(&self.origin, self.class);
        drop(gate_state);
        self.gate.changed.notify_waiters();
    }
}

#[cfg(test)]
mod tests;
