use super::{
    HostedTextRequest, Ingress,
    cache_affinity::{Hint, Key},
    dispatch_queue::Turn,
    source,
    store::{Claim, Route},
};
use axum::http::Uri;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::time::Instant;
use uuid::Uuid;
use zenith_relay_core::{
    gateway::hosted::{
        ClaimError, HostedAttempt, HostedBodyBinding, HostedExecutionError,
        HostedResponsesConnection, HostedTextReply, HostedTextRuntime, HostedTextStream,
    },
    scheduler::rotation::{
        AdmissionError, LeaseId, RequestId, RotationCandidate, RotationEngine, RotationMode,
        RotationRequest,
    },
};

#[derive(Default)]
pub(super) struct Selection {
    current: Mutex<Option<(Uuid, Arc<Mutex<RotationEngine>>)>>,
    sequence: AtomicU64,
}

impl Selection {
    fn for_scope(&self, scope: Uuid) -> Option<Arc<Mutex<RotationEngine>>> {
        let mut current = self.current.lock().ok()?;
        if let Some((_, engine)) = current.as_ref().filter(|(id, _)| *id == scope) {
            return Some(engine.clone());
        }
        let engine = Arc::new(Mutex::new(RotationEngine::default()));
        *current = Some((scope, engine.clone()));
        Some(engine)
    }
}

// A process-local reservation only. PostgreSQL authorizes the physical slot
// across scopes and processes; neither mutex is held while awaiting I/O.
struct Slot {
    engine: Arc<Mutex<RotationEngine>>,
    lease: LeaseId,
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Ok(mut engine) = self.engine.lock() {
            engine.release_unstarted(self.lease);
        }
    }
}

pub(super) struct RunningStream {
    pub upstream: HostedTextStream,
    pub deadline: Instant,
    pub affinity: Option<Hint>,
    _slot: Slot,
}

pub(super) enum Output {
    Json(Box<HostedTextReply>, Option<Hint>),
    Stream(Box<RunningStream>),
}

pub(super) struct Admission {
    pub rid: Uuid,
    pub aid: Uuid,
    pub space: Uuid,
    pub kid: Uuid,
    pub epoch: i64,
    pub held: i64,
    pub tariff: i64,
    pub binding: HostedBodyBinding,
    pub gemini_cache: Option<String>,
    pub gemini_resume: bool,
    pub cache_affinity: Option<Key>,
}

pub(super) async fn dispatch(
    ingress: &Ingress,
    a: Admission,
    text: &HostedTextRequest,
    uri: Uri,
    socket: Option<&HostedResponsesConnection>,
) -> Result<Output, HostedExecutionError> {
    use HostedExecutionError::{GeminiContinuationUnavailable, Unavailable};
    let store = &ingress.store;
    let seal = a.binding.commitment(&store.sealing);
    let mut request = RotationRequest::new(
        RequestId(ingress.selection.sequence.fetch_add(1, Ordering::Relaxed)),
        &text.model,
        &text.model,
    );
    let mut refused = BTreeSet::new();
    let waiter = store
        .dispatch_queue
        .register(a.rid, a.space)
        .ok_or(Unavailable)?;
    let mut stream_deadline: Option<Instant> = None;
    loop {
        let turn = waiter.turn().await.ok_or(Unavailable)?;
        let (candidates, deadline) = store
            .candidates(a.rid, a.aid, a.kid, seal.as_ref(), text.stream)
            .await
            .map_err(|_| Unavailable)?;
        if text.stream && deadline.is_none_or(|end| end <= Instant::now()) {
            return Err(Unavailable);
        }
        stream_deadline = match (stream_deadline, deadline) {
            (Some(prior), Some(end)) => Some(prior.min(end)),
            (_, end) => end,
        };
        request.preferred = a
            .cache_affinity
            .filter(|_| candidates.mode == RotationMode::Automatic)
            .and_then(|key| store.cache_affinity.preferred(key, a.epoch, Instant::now()))
            .map(|item| item.to_string());
        let engine = ingress
            .selection
            .for_scope(candidates.scope)
            .ok_or(Unavailable)?;
        let mut wait = false;
        let mut routes = BTreeMap::new();
        let mut costs = BTreeMap::new();
        for route in candidates.items {
            if refused.contains(&route.item) {
                continue;
            }
            if candidates.workspace_busy || route.busy {
                wait = true;
                continue;
            }
            let id = route.item.to_string();
            costs.insert(id.clone(), route.cost);
            routes.insert(id, route);
        }
        while !costs.is_empty() {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_millis() as u64);
            let selected = {
                // Other holds can carry a different policy. Install this hold's
                // mode and ranks atomically with selection, preserving leases.
                let mut engine = engine.lock().map_err(|_| Unavailable)?;
                engine.set_mode(candidates.mode);
                for id in costs.keys() {
                    let route = &routes[id];
                    if !engine
                        .candidate(id)
                        .is_some_and(|c| c.priority == route.priority)
                    {
                        let mut candidate = RotationCandidate::new(id, &route.model, &route.model)
                            .with_capacity(route.source.to_string(), 1);
                        candidate.priority = route.priority;
                        engine.upsert(candidate).map_err(|_| Unavailable)?;
                    }
                }
                engine.reserve_priced(&request, &costs, now)
            };
            let selected = match selected {
                Ok(selected) => selected,
                Err(AdmissionError::NoEligibleCandidate) => {
                    wait = true;
                    break;
                }
                Err(_) => return Err(Unavailable),
            };
            let slot = Slot {
                engine: engine.clone(),
                lease: selected.lease_id,
            };
            costs.remove(&selected.candidate_id);
            let route = &routes[&selected.candidate_id];
            match execute_route(
                ingress,
                &a,
                route,
                text,
                &uri,
                slot,
                &turn,
                socket,
                stream_deadline,
            )
            .await
            {
                // Only a definitive pre-claim rejection can switch supply.
                Err(Unavailable | HostedExecutionError::Claim(ClaimError::Denied)) => {
                    refused.insert(route.item);
                }
                Err(HostedExecutionError::Claim(ClaimError::Busy)) => wait = true,
                result => return result,
            }
        }
        if !wait {
            return Err(if a.gemini_resume {
                GeminiContinuationUnavailable
            } else {
                Unavailable
            });
        }
        // The next turn rereads the original reservation and its database deadline.
        turn.park();
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_route(
    ingress: &Ingress,
    a: &Admission,
    route: &Route,
    text: &HostedTextRequest,
    uri: &Uri,
    slot: Slot,
    turn: &Turn<'_>,
    socket: Option<&HostedResponsesConnection>,
    deadline: Option<Instant>,
) -> Result<Output, HostedExecutionError> {
    if crate::outbound::text_wire(&route.endpoint) != text.wire {
        return Err(HostedExecutionError::Unavailable);
    }
    let runtime = runtime(ingress, route)
        .await
        .map_err(|_| HostedExecutionError::Unavailable)?;
    let attempt = HostedAttempt {
        workspace_id: a.space.to_string(),
        key_id: a.kid.to_string(),
        request_id: a.rid.to_string(),
        attempt_id: a.aid.to_string(),
        source_id: route.source.to_string(),
        model_id: route.model.clone(),
        wire_api: text.wire,
        authority_revision: a.epoch as u64,
        tariff_revision: a.tariff as u64,
        bound_micro_usd: a.held,
        body_binding: a.binding,
        max_input_bytes: route.input_bytes,
        max_output_tokens: text.max_output_tokens,
        gemini_cache: a.gemini_cache.clone(),
    };
    let incoming = axum::http::Request::post(uri).body(text.body()).unwrap();
    let authority = Claim {
        store: &ingress.store,
        route,
        turn,
    };
    let affinity = a.cache_affinity.map(|key| Hint {
        key,
        item: route.item,
        epoch: a.epoch,
    });
    if text.stream {
        let deadline = deadline
            .filter(|end| *end > Instant::now())
            .ok_or(HostedExecutionError::Unavailable)?;
        let upstream = if let Some(socket) = socket {
            runtime
                .start_socket_stream(&attempt, text.body(), &authority, socket)
                .await?
        } else {
            runtime
                .start_stream(&attempt, incoming, &authority, deadline)
                .await?
        };
        Ok(Output::Stream(Box::new(RunningStream {
            upstream,
            deadline,
            affinity,
            _slot: slot,
        })))
    } else {
        runtime
            .execute(&attempt, incoming, &authority)
            .await
            .map(|reply| Output::Json(Box::new(reply), affinity))
    }
}

pub(super) async fn runtime(
    s: &Ingress,
    route: &Route,
) -> Result<Arc<HostedTextRuntime>, &'static str> {
    let outbound = s
        .outbound_policy
        .text_route(route.source, &route.endpoint, route.uses_proxy)?;
    if route.direct_ipv4 != outbound.direct_ipv4() {
        return Err("outbound approval changed since qualification");
    }
    if let Some(runtime) = s.runtimes.lock().await.get(&route.item).cloned() {
        return Ok(runtime);
    }
    let (src, client) = source(
        &s.vault,
        route.source,
        route.provider_revision,
        route.uses_proxy.then_some(route.proxy_revision),
        Some(&route.model),
        &outbound,
    )
    .await?;
    let runtime =
        Arc::new(HostedTextRuntime::new(src, client).map_err(|_| "invalid qualified route")?);
    let mut cache = s.runtimes.lock().await;
    if cache.len() >= 128 {
        cache.retain(|_, v| Arc::strong_count(v) > 1);
    }
    Ok(cache.entry(route.item).or_insert(runtime).clone())
}
