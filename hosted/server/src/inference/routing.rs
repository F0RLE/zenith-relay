use super::{
    HostedTextRequest, Ingress,
    cache_affinity::{Hint, Key},
    diagnostics::TurnObservation,
    dispatch_queue::{Resource, Turn, WARM_GRACE},
    store::{Candidates, Claim, Route},
};
use axum::http::Uri;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::Instant;
use uuid::Uuid;
use zenith_relay_core::{
    ProtocolFeature, WireApi,
    gateway::hosted::{
        ClaimError, HostedAttempt, HostedBodyBinding, HostedConversionHistory,
        HostedExecutionError, HostedResponsesConnection, HostedTextReply, HostedTextRuntime,
        HostedTextStream,
    },
    scheduler::rotation::{
        AdmissionError, RequestId, RotationCandidate, RotationEngine, RotationLease, RotationMode,
        RotationRequest,
    },
};

mod feedback;
mod metrics;
pub(super) use metrics::{Histogram, Metrics};
#[cfg(test)]
mod tests;
pub(super) use feedback::{Slot, transient_status};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

#[derive(Default)]
pub(super) struct Selection {
    current: Mutex<Option<(Uuid, Engines)>>,
    sequence: AtomicU64,
    conversions: HostedConversionHistory,
}

#[derive(Default)]
struct Engines {
    api: Arc<Mutex<RotationEngine>>,
    accounts: Arc<Mutex<RotationEngine>>,
}

impl Selection {
    fn for_scope(&self, scope: Uuid, included: bool) -> Option<Arc<Mutex<RotationEngine>>> {
        let mut current = self.current.lock().ok()?;
        if current.as_ref().is_none_or(|(id, _)| *id != scope) {
            *current = Some((scope, Engines::default()));
        }
        let (_, engines) = current.as_ref()?;
        Some(
            if included {
                &engines.accounts
            } else {
                &engines.api
            }
            .clone(),
        )
    }
}

// The scoped database quote is the allowlist on EVERY attempt. In particular
// a candidate remembered from another key/hold must never enter this contest.
struct Contest {
    included: bool,
    mode: RotationMode,
    routes: BTreeMap<String, Route>,
    costs: BTreeMap<String, u64>,
    busy: bool,
    spillover_for: Option<Uuid>,
    grace: Option<Duration>,
}

// PostgreSQL pins this boundary at reservation and rechecks it at claim.
// Keep the same monotonic rule in the worker across partial/busy re-quotes:
// an account disappearing during a wait isn't consent to buy API capacity.
#[derive(Default)]
struct SupplyScope<'a> {
    accounts_only: bool,
    extensions: Option<(WireApi, &'a BTreeSet<ProtocolFeature>)>,
    stream: bool,
    stored_interaction: bool,
}

impl Route {
    fn api_width(&self) -> u32 {
        if self.account.is_none() && !self.included_grant && !self.supplier.source_grant {
            self.api_slots
                .filter(|n| (1..=super::API_WINDOW_MAX).contains(n))
                .unwrap_or(1)
        } else {
            1
        }
    }

    fn resource(&self) -> Resource {
        match &self.account {
            Some(account) => Resource::Account(account.physical, account.policy.slots),
            None if self.api_width() > 1 => Resource::Api(self.supplier.source, self.api_width()),
            None => Resource::Source(self.supplier.source),
        }
    }

    fn included(&self) -> bool {
        self.account.is_some() || self.included_grant
    }
}

impl SupplyScope<'_> {
    fn narrow(&mut self, quote: &mut Candidates) {
        self.accounts_only |=
            quote.mode == RotationMode::Automatic && quote.items.iter().any(Route::included);
        if self.accounts_only {
            quote.items.retain(Route::included);
        }
        if let Some((wire, features)) = self.extensions {
            quote.items.retain(|route| {
                if route.account.is_some() {
                    return wire == WireApi::Responses;
                }
                (route.included_grant && route.supplier.supports_conversion(wire, features))
                    || (wire == WireApi::GeminiInteractions
                        && route.included_grant
                        && route
                            .supplier
                            .supports_interaction(self.stored_interaction, features))
                    || (wire == WireApi::Messages
                        && route.supplier.supports_messages(features)
                        && (!self.stream
                            || features.is_subset(&route.supplier.message_stream_features)))
            });
        }
    }
}

impl Contest {
    fn new(
        candidates: Candidates,
        refused: &BTreeSet<Uuid>,
        request: &mut RotationRequest,
        input_bytes: usize,
    ) -> Self {
        let included = candidates.mode == RotationMode::Automatic
            && !candidates.items.is_empty()
            && candidates.items.iter().all(|r| r.included() && r.cost == 0);
        let mode = if included {
            candidates
                .items
                .iter()
                .find_map(|r| r.account.as_ref().map(|account| account.policy.mode))
                .unwrap_or(candidates.mode)
        } else {
            candidates.mode
        };
        request.preferred = None;
        request.warm_fallbacks.clear();
        request.set_cached_input(0, 0);
        request.set_shared_load(candidates.items.iter().filter_map(|route| {
            let account = route.account.as_ref()?;
            (included && mode.is_adaptive() && !route.busy && account.occupied > 0)
                .then(|| (account.physical.to_string(), account.occupied))
        }));
        request.set_shared_affinity_work(candidates.items.iter().filter_map(|route| {
            let account = route.account.as_ref()?;
            (included && mode == RotationMode::Automatic && account.policy.affinity_work > 0)
                .then(|| (account.physical.to_string(), account.policy.affinity_work))
        }));
        let mut contest = Self {
            included,
            mode,
            routes: BTreeMap::new(),
            costs: BTreeMap::new(),
            busy: false,
            spillover_for: None,
            grace: None,
        };
        let hint = candidates.warm;
        let mut warm_cost = None;
        for route in candidates.items {
            if refused.contains(&route.item) {
                continue;
            }
            let owner = hint.filter(|h| {
                mode.is_adaptive() && h.item == route.item && h.rate_revision == route.rate_revision
            });
            let verified =
                owner.is_some_and(|h| h.measured(input_bytes)) && route.rank_cost.is_some();
            let rank_cost = route
                .rank_cost
                .filter(|&cost| verified && cost < route.cost);
            if let Some(h) = owner {
                request.preferred = Some(route.item.to_string());
                let saved = if verified {
                    request.set_cached_input(h.input_tokens, h.reads)
                } else {
                    0
                };
                if route.busy {
                    contest.spillover_for = Some(route.item);
                    warm_cost = rank_cost;
                    if included && saved > 0 {
                        // Included capacity costs zero. Measure work avoided, not
                        // dollars; never hold a turn for a tiny or unproven hit.
                        contest.grace = Some(match saved {
                            1 => Duration::from_millis(8),
                            2 => Duration::from_millis(16),
                            _ => WARM_GRACE,
                        });
                    }
                }
            }
            if candidates.workspace_busy || route.busy {
                contest.busy = true;
                continue;
            }
            let id = route.item.to_string();
            contest
                .costs
                .insert(id.clone(), rank_cost.unwrap_or(route.cost));
            contest.routes.insert(id, route);
        }
        if request.preferred.is_some()
            && let Some((spare, revision)) = hint.and_then(|h| h.spare.zip(h.spare_revision))
        {
            let id = spare.to_string();
            if contest
                .routes
                .get(&id)
                .is_some_and(|r| r.rate_revision == revision)
            {
                request.warm_fallbacks.push(id);
            }
        }
        if contest.costs.is_empty() {
            contest.grace = None;
        } else if warm_cost
            .zip(contest.costs.values().min())
            .is_some_and(|(warm, ready)| warm < *ready)
        {
            contest.grace = Some(WARM_GRACE);
        }
        request.allowed_candidates = included.then(|| contest.costs.keys().cloned().collect());
        contest
    }

    fn reserve(
        &self,
        engine: &mut RotationEngine,
        request: &mut RotationRequest,
        now: u64,
    ) -> Result<RotationLease, AdmissionError> {
        use AdmissionError::InvalidCandidate;
        engine.set_mode(self.mode);
        for id in self.costs.keys() {
            let route = &self.routes[id];
            if self.included
                && let Some(account) = &route.account
            {
                if account.policy.mode != self.mode {
                    return Err(InvalidCandidate);
                }
                account
                    .install(engine, id, &route.model)
                    .map_err(|_| InvalidCandidate)?;
            } else {
                let key = route.supplier.source.to_string();
                let slots = route.api_width();
                if let Some(current) = engine.candidate(id)
                    && current.priority == route.priority
                    && current.capacity_key == key
                {
                    if current.capacity_limit != slots {
                        engine.sync_physical_limit(&key, slots);
                    }
                    continue;
                }
                let mut candidate = RotationCandidate::new(id, &route.model, &route.model)
                    .with_capacity(&key, slots);
                candidate.priority = route.priority;
                if let Some(load) = route.supplier.load_profile() {
                    candidate.max_concurrency = u32::from(load.max_concurrency);
                    // PostgreSQL owns the rolling minute across all workers
                    // at the same locked claim as the physical permit.
                    candidate.jitter_ms = load.jitter_ms;
                    candidate.cooldown_ms = load.cooldown_ms;
                    candidate.session_affinity = load.session_affinity;
                }
                engine.upsert(candidate).map_err(|_| InvalidCandidate)?;
                engine.sync_physical_limit(&key, slots);
            }
        }
        if self.included {
            engine.reserve(request, now)
        } else {
            engine.reserve_priced(request, &self.costs, now)
        }
    }
}

pub(super) struct RunningStream {
    pub upstream: HostedTextStream,
    pub deadline: Instant,
    pub affinity: Option<Hint>,
    pub(super) slot: Slot,
    pub(super) observation: Option<TurnObservation>,
}

pub(super) enum Output {
    Json(Box<HostedTextReply>, Option<Hint>),
    Stream(Box<RunningStream>),
}

pub(super) struct Admission {
    pub http_received: Option<Instant>,
    pub rid: Uuid,
    pub aid: Uuid,
    pub space: Uuid,
    pub kid: Uuid,
    pub epoch: i64,
    pub held: i64,
    pub tariff: i64,
    pub binding: HostedBodyBinding,
    pub observation: Option<[u8; 32]>,
    pub bridge_replay: bool,
    pub gemini_cache: Option<String>,
    pub gemini_resume: bool,
    pub cache_affinity: Option<Key>,
}

pub(super) async fn dispatch(
    ingress: &Ingress,
    permit: &mut super::admission::Permit,
    pending: super::dispatch_queue::Pending<'_>,
    a: Admission,
    text: &HostedTextRequest,
    uri: Uri,
    socket: Option<&HostedResponsesConnection>,
) -> Result<Output, HostedExecutionError> {
    use super::admission::Refusal;
    use HostedExecutionError::{
        GeminiContinuationUnavailable, ResponseContinuationUnavailable, Unavailable,
    };
    let store = &ingress.store;
    let seal = a.binding.commitment(&store.sealing);
    let mut request = RotationRequest::new(
        RequestId(ingress.selection.sequence.fetch_add(1, Ordering::Relaxed)),
        &text.model,
        &text.model,
    );
    request.reasoning = text.reasoning;
    request.set_work_estimate(text.input_bytes, text.max_output_tokens);
    let mut refused = BTreeSet::new();
    let target = if a.http_received.is_some() && text.supports_http_conversion() {
        ingress.selection.conversions.target(
            text,
            &a.space.to_string(),
            &a.kid.to_string(),
            a.epoch as u64,
        )
    } else {
        None
    };
    let mut supply = SupplyScope {
        extensions: (!text.http_features().is_empty() || text.stored_interaction())
            .then_some((text.wire, text.http_features())),
        stream: text.stream,
        stored_interaction: text.stored_interaction(),
        ..SupplyScope::default()
    };
    let waiter = pending.register(a.rid, a.space).map_err(|reason| {
        ingress.capacity.refused(reason);
        Unavailable
    })?;
    let mut waited_for_warm = false;
    let mut stream_deadline: Option<Instant> = None;
    'recheck: loop {
        permit.park();
        let mut turn = waiter.turn().await.ok_or_else(|| {
            ingress.capacity.refused(Refusal::Deadline);
            Unavailable
        })?;
        if !matches!(
            tokio::time::timeout_at(turn.deadline(), permit.resume()).await,
            Ok(Some(()))
        ) || Instant::now() >= turn.deadline()
        {
            ingress.capacity.refused(Refusal::Deadline);
            return Err(Unavailable);
        }
        turn.resumed();
        let (mut candidates, deadline) = {
            let _timer = store.metrics.quote.start();
            store
                .candidates(
                    a.rid,
                    a.aid,
                    a.kid,
                    seal.as_ref(),
                    text.stream,
                    a.cache_affinity,
                )
                .await
                .map_err(|_| {
                    ingress.capacity.refused(Refusal::Quote);
                    Unavailable
                })?
        };
        candidates
            .items
            .retain(|route| route.supplier.enabled(&ingress.vault));
        supply.narrow(&mut candidates);
        // Narrow only after the subscription boundary is pinned. A request
        // unsupported by a subscription is not consent to buy an API call.
        candidates.items.retain(|route| {
            route.supplier.conversion.is_none()
                || (a.http_received.is_some()
                    && route.account.is_none()
                    && route.included_grant
                    && route
                        .supplier
                        .supports_conversion(text.wire, text.http_features())
                    && text.supports_http_conversion())
        });
        // An exact tool transcript may only narrow this live, funded quote.
        // A native account can use its own portable history, never a hit
        // belonging to the converted supplier.
        if let Some(target) = &target {
            let replay_route = |r: &Route| {
                r.supplier.conversion.is_some()
                    || (text.wire == WireApi::GeminiInteractions
                        && r.supplier.interaction.is_some())
            };
            let converted = candidates.items.iter().any(replay_route);
            candidates.items.retain(|route| {
                if replay_route(route) {
                    route.supplier.matches_conversion(target)
                } else {
                    !target.found()
                }
            });
            if candidates.items.is_empty() && !candidates.deferred && (converted || target.found())
            {
                return Err(ResponseContinuationUnavailable);
            }
        }
        if text.stream && deadline.is_none_or(|end| end <= Instant::now()) {
            return Err(Unavailable);
        }
        stream_deadline = match (stream_deadline, deadline) {
            (Some(prior), Some(end)) => Some(prior.min(end)),
            (_, end) => end,
        };
        if !candidates.workspace_busy {
            turn.resources(candidates.items.iter().map(Route::resource));
        }
        // A shared wakeup budget alone does not imply a busy slot. Only
        // defer followers when the quote actually established contention.
        let may_defer = candidates.workspace_busy
            || candidates.preceded
            || candidates.items.iter().all(|route| route.busy);
        store
            .metrics
            .occupied(candidates.workspace_busy, &candidates.items);
        turn.ranked_quote(
            candidates.started_us,
            candidates.rank_us,
            candidates.live_ms,
            may_defer,
        );
        if candidates.deferred {
            // This was a heartbeat, not a quote. Never reuse earlier routes.
            store.metrics.deferred();
            turn.park();
            continue;
        }
        if candidates.preceded {
            // A live, earlier request needs the sole free source. Don't take
            // its local permit while waiting for PostgreSQL to reject ours.
            store.metrics.preceded();
            store.dispatch_queue.watch_releases(&store.db.pool);
            turn.park();
            continue;
        }
        let scope = candidates.scope;
        let mut contest = Contest::new(candidates, &refused, &mut request, text.input_bytes);
        let engine = ingress
            .selection
            .for_scope(scope, contest.included)
            .ok_or(Unavailable)?;
        let mut claim_busy = false;
        if !waited_for_warm
            && refused.is_empty()
            && let Some(grace) = contest.grace
            && stream_deadline.is_none_or(|deadline| deadline > Instant::now() + grace)
            && turn.can_wait_for_warm()
        {
            // Yield the workspace turn, not a database permit. One recheck
            // only, and only for a verified saving on this rate revision.
            waited_for_warm = true;
            turn.park_for(grace);
            continue;
        }
        let Some(turn) = turn.selecting(contest.routes.values().map(Route::resource)) else {
            store.metrics.local_yield();
            store.dispatch_queue.watch_releases(&store.db.pool);
            continue;
        };
        while !contest.costs.is_empty() {
            let now = now_ms();
            let selected = {
                let _timer = store.metrics.selection.start();
                // Other holds can carry a different policy. Install this hold's
                // mode and ranks atomically with selection, preserving leases.
                let mut engine = {
                    let _waiting = store.metrics.selection_wait.start();
                    engine.lock().map_err(|_| Unavailable)?
                };
                let _locked = store.metrics.selection_locked.start();
                let before = engine.rotation_comparison();
                let result = contest.reserve(&mut engine, &mut request, now);
                let after = engine.rotation_comparison();
                if after.sampled > before.sampled {
                    store.metrics.compared(after.changed > before.changed);
                }
                if matches!(result, Err(AdmissionError::NoEligibleCandidate)) {
                    // Register before unlocking the engine: otherwise an
                    // unstarted lease can disappear between the miss and park.
                    turn.park_local(contest.costs.keys().map(|id| contest.routes[id].resource()));
                    drop(engine);
                    store.metrics.local_miss();
                    store.dispatch_queue.watch_releases(&store.db.pool);
                    continue 'recheck;
                }
                result
            };
            let selected = selected.map_err(|_| Unavailable)?;
            contest.costs.remove(&selected.candidate_id);
            if let Some(allowed) = &mut request.allowed_candidates {
                allowed.remove(&selected.candidate_id);
            }
            let route = &contest.routes[&selected.candidate_id];
            let slot = Slot::new(
                engine.clone(),
                selected.lease_id,
                store.metrics.clone(),
                store.dispatch_queue.clone(),
                route.resource(),
            );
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
                contest.spillover_for,
                request
                    .preferred
                    .as_ref()
                    .map(|id| id == &selected.candidate_id),
            )
            .await
            {
                // Only a definitive pre-claim rejection can switch supply.
                Err(Unavailable | HostedExecutionError::Claim(ClaimError::Denied)) => {
                    refused.insert(route.item);
                }
                Err(HostedExecutionError::Claim(ClaimError::Busy)) => {
                    store.metrics.claim_busy();
                    if request.preferred.as_ref() == Some(&selected.candidate_id) {
                        contest.spillover_for = Some(route.item);
                    }
                    claim_busy = true;
                }
                result => return result,
            }
        }
        if !claim_busy && !contest.busy {
            return Err(if a.gemini_resume {
                GeminiContinuationUnavailable
            } else {
                Unavailable
            });
        }
        // The next turn rereads the original reservation and its database deadline.
        store.dispatch_queue.watch_releases(&store.db.pool);
        if claim_busy {
            turn.park_busy();
        } else {
            turn.park();
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_route(
    ingress: &Ingress,
    a: &Admission,
    route: &Route,
    text: &HostedTextRequest,
    uri: &Uri,
    mut slot: Slot,
    turn: &Turn<'_>,
    socket: Option<&HostedResponsesConnection>,
    deadline: Option<Instant>,
    spillover_for: Option<Uuid>,
    retained: Option<bool>,
) -> Result<Output, HostedExecutionError> {
    let runtime = runtime(ingress, route, text.wire, Some((a.aid, text.body())))
        .await
        .map_err(|_| HostedExecutionError::Unavailable)?;
    if socket.is_some() && runtime.proxy.as_ref().is_some_and(|p| p.pin.is_some()) {
        return Err(HostedExecutionError::Unavailable);
    }
    let attempt = HostedAttempt {
        workspace_id: a.space.to_string(),
        key_id: a.kid.to_string(),
        request_id: a.rid.to_string(),
        attempt_id: a.aid.to_string(),
        source_id: route.supplier.source.to_string(),
        model_id: route.model.clone(),
        wire_api: text.wire,
        provider_revision: route.supplier.authorization_revision(),
        authority_revision: a.epoch as u64,
        tariff_revision: a.tariff as u64,
        bound_micro_usd: a.held,
        body_binding: a.binding,
        max_input_bytes: route.input_bytes,
        max_output_tokens: text.max_output_tokens,
        gemini_cache: a.gemini_cache.clone(),
    };
    let incoming = axum::http::Request::post(uri).body(text.body()).unwrap();
    let mut observation = TurnObservation::new(
        &ingress.store.diagnostics,
        a,
        route.supplier.conversion_wire().unwrap_or(text.wire),
    );
    let authority = Claim {
        observation: observation.as_ref(),
        http_received: a.http_received,
        store: &ingress.store,
        proxy: runtime.proxy.as_ref(),
        route,
        turn,
        slot: &slot,
        retained,
    };
    let affinity = a.cache_affinity.map(|key| Hint { key, spillover_for });
    if text.stream {
        let deadline = deadline
            .filter(|end| *end > Instant::now())
            .ok_or(HostedExecutionError::Unavailable)?;
        let result = if let Some(socket) = socket {
            runtime
                .engine
                .start_socket_stream(&attempt, text.body(), &authority, socket)
                .await
        } else {
            runtime
                .engine
                .start_stream(&attempt, incoming, &authority, deadline)
                .await
        };
        let upstream = runtime.observe(result, ingress, route, &mut slot).await?;
        if route.account.is_none() {
            ingress
                .store
                .metrics
                .rate_headers(upstream.reported_rate_zero(), upstream.reported_windows());
        }
        Ok(Output::Stream(Box::new(RunningStream {
            upstream,
            observation,
            deadline,
            affinity,
            slot,
        })))
    } else {
        let result = runtime.engine.execute(&attempt, incoming, &authority).await;
        let reply = runtime.observe(result, ingress, route, &mut slot).await?;
        if let Some(turn) = &mut observation {
            turn.terminal(reply.usage);
        }
        if route.account.is_none() {
            ingress
                .store
                .metrics
                .rate_headers(reply.reported_rate_zero, reply.reported_windows);
        }
        slot.terminal(reply.kind, None);
        Ok(Output::Json(Box::new(reply), affinity))
    }
}

pub(super) struct Runtime {
    engine: HostedTextRuntime,
    proxy: Option<crate::outbound::pressure::Route>,
    muse: Option<zenith_relay_core::providers::partner::MuseRejection>,
}

impl Runtime {
    async fn observe<T>(
        &self,
        result: Result<T, HostedExecutionError>,
        ingress: &Ingress,
        route: &Route,
        slot: &mut Slot,
    ) -> Result<T, HostedExecutionError> {
        if let Err(error) = &result {
            slot.error(*error);
            if let Some(child) = self.muse
                && matches!(error, HostedExecutionError::UpstreamStatus(401 | 403))
            {
                // Invalidate only. Never lease a second dispatch or replace
                // the terminal HTTP rejection with a retryable local error.
                let _ = route.supplier.reject_muse(&ingress.vault, child).await;
            }
        }
        result
    }
}

pub(super) async fn runtime(
    s: &Ingress,
    route: &Route,
    wire: WireApi,
    send: Option<(Uuid, &[u8])>,
) -> Result<Runtime, &'static str> {
    if route.account.is_some() {
        let (attempt, body) = send.ok_or("account dispatch requires a bound attempt")?;
        if wire != WireApi::Responses || route.cost != 0 {
            return Err("unsupported account execution");
        }
        if let Some(link) = &s.account_link {
            let engine = route
                .supplier
                .account_runtime(link, &route.model, attempt, body)?;
            return Ok(Runtime {
                engine,
                proxy: None,
                muse: None,
            });
        }
        if !cfg!(feature = "local-account-workspace") || !super::local_origin(&s.store.origin) {
            return Err("account supply is not enabled for this execution");
        }
    }
    let physical = if route.supplier.conversion.is_some() {
        if route.account.is_some()
            || !route.included_grant
            || !route.supplier.supports_conversion(wire, &BTreeSet::new())
        {
            return Err("unqualified conversion");
        }
        route
            .supplier
            .conversion_wire()
            .ok_or("unknown conversion")?
    } else {
        wire
    };
    let supplier = route.supplier.qualify(&s.outbound_policy, physical)?;
    // A tariff item owns neither credentials nor conversations. Re-open the
    // exact revision; only a qualified, credential-free direct client is shared.
    let (src, mut client) = supplier
        .load_bound(&s.vault, Some(&route.model), send, Some(s))
        .await?;
    if client.plan != route.supplier.plan_connector
        || (client.plan.is_some() && !route.included_grant)
    {
        return Err("subscription differs from the quoted supply");
    }
    let one_shot = src.api_key.starts_with(super::account_dispatch::PROOF);
    if route.account.is_some() != one_shot {
        return Err("account supply requires a bound dispatch");
    }
    client.for_execution(s.workers.pool.clone(), s.store.proxies.clone());
    Ok(Runtime {
        muse: zenith_relay_core::providers::partner::MuseRejection::for_child(&src.api_key),
        engine: client
            .runtime_for(src, wire)
            .map_err(|_| "invalid qualified route")?
            .with_conversion_history(&s.selection.conversions),
        proxy: client.proxy,
    })
}
