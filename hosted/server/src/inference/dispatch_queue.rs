use super::admission::Refusal;
use sqlx::{
    PgPool,
    postgres::{PgListener, PgPoolOptions},
};
use std::{
    collections::{HashMap, VecDeque},
    hash::{BuildHasher, RandomState},
    sync::{Arc, Mutex, OnceLock, Weak},
    time::Duration,
};
use tokio::{sync::Notify, task::JoinHandle, time::Instant};
use uuid::Uuid;
use zenith_relay_core::scheduler::PrincipalOrder;

mod budget;
mod release;
pub(super) use budget::Budget;
pub(super) use release::Resource;
use release::Supply;

const RECHECK: Duration = Duration::from_millis(250);
const SIGNAL_INTERVAL: Duration = Duration::from_millis(25);
// Hint storage is independent of the adaptive waiting room.
const MAX_HINTS: usize = 64;
#[cfg(test)]
const MAX_SPACE_BYTES: usize = 64 * 1024 * 1024;
pub(super) const WARM_GRACE: Duration = Duration::from_millis(25);

pub(super) struct DispatchQueue {
    state: Mutex<State>,
    listener: OnceLock<JoinHandle<()>>,
}

#[cfg(test)]
impl Default for DispatchQueue {
    fn default() -> Self {
        Self::new(Budget::fixture())
    }
}

impl Drop for DispatchQueue {
    fn drop(&mut self) {
        if let Some(listener) = self.listener.take() {
            listener.abort();
        }
    }
}

// Signals are lossy and untrusted. Coalesce bursts and keep the normal timer
// running even during reconnects, maintenance or a missed wakeup.
async fn listen(pool: PgPool, queue: Weak<DispatchQueue>) {
    loop {
        let _ = async {
            let mut listener = PgListener::connect_with(&pool).await?;
            listener.listen("relay_text_capacity").await?;
            let mut next = Instant::now();
            let mut trailing = false;
            loop {
                tokio::select! {
                    biased;
                    _ = tokio::time::sleep_until(next), if trailing => {}
                    event = listener.try_recv() => {
                        let Some(event) = event? else { break };
                        if !event.payload().is_empty() {
                            continue;
                        }
                        let Some(queue) = queue.upgrade() else { break };
                        if queue.local_echo(event.process_id()) {
                            continue;
                        }
                        if Instant::now() < next {
                            // The first check may have seen a still-occupied
                            // slot. Keep one trailing edge, not one per event.
                            trailing = true;
                            continue;
                        }
                    }
                }
                let Some(queue) = queue.upgrade() else { break };
                queue.capacity_changed();
                next = Instant::now() + SIGNAL_INTERVAL;
                trailing = false;
            }
            Ok::<_, sqlx::Error>(())
        }
        .await;
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

struct Entry {
    id: Uuid,
    space: Uuid,
    input_bytes: usize,
    class: Option<u64>,
    registered: Instant,
    until: Instant,
    retry_at: Option<Instant>,
    waited: Duration,
    started_us: Option<i64>,
    rank_us: Option<i64>,
    changed: Arc<Notify>,
    blocked_on: Option<Supply>,
    local: Option<Local>,
}

impl Entry {
    fn rank(&self) -> (i64, Uuid, i64, Uuid) {
        // Across workspaces SQL orders by max(arrival, last claim) and
        // workspace id. Within one workspace only arrival and request id matter.
        (
            self.rank_us.unwrap_or(i64::MAX),
            self.space,
            self.started_us.unwrap_or(i64::MAX),
            self.id,
        )
    }
}

// Only hints for the current attempt. A waiter never inherits another
// request's routes, quote or permission to send.
enum Local {
    Miss(Supply),
    Rechecking(Instant),
    Selecting(Supply, Instant),
    Yielded(Supply),
}

#[derive(Default)]
struct State {
    budget: Budget,
    classes: RandomState,
    cadence: HashMap<(Uuid, u64), budget::Cadence>,
    order: PrincipalOrder<Uuid>,
    rechecks: PrincipalOrder<Uuid>,
    // Occupy queue space during the SQL reservation without entering the
    // scheduling order until PostgreSQL returns an actual request id.
    preparing: usize,
    retained_bytes: usize,
    workspace_bytes: HashMap<Uuid, usize>,
    waiters: VecDeque<Entry>,
    active: HashMap<Uuid, Uuid>,
    capacity_epoch: u64,
    local_signals: VecDeque<(u32, Instant)>,
}

impl State {
    fn full(&self) -> bool {
        self.preparing + self.waiters.len() >= self.budget.requests
    }

    fn release_input(&mut self, space: Uuid, bytes: usize) {
        if bytes == 0 {
            return;
        }
        self.retained_bytes -= bytes;
        let used = self
            .workspace_bytes
            .get_mut(&space)
            .expect("retained input");
        *used -= bytes;
        if *used == 0 {
            self.workspace_bytes.remove(&space);
        }
    }

    fn next(&self, now: Instant) -> Option<&Entry> {
        // Start released leaders in SQL order. Timer-driven rechecks and
        // first quotes still rotate, even if another tenant polls often.
        let ranked = self
            .waiters
            .iter()
            .filter(|e| {
                e.retry_at.is_none()
                    && e.rank_us.is_some()
                    && now < e.until
                    && !self.active.contains_key(&e.space)
            })
            .min_by_key(|e| e.rank());
        if ranked.is_some() {
            return ranked;
        }
        self.rechecks.next(|space| {
            if self.active.contains_key(space) {
                return None;
            }
            self.waiters.iter().find(|entry| {
                entry.space == *space
                    && now < entry.until
                    && entry.retry_at.is_none_or(|at| at <= now)
            })
        })
    }

    // One stored notification per waiter. Starting a turn passes the baton
    // to the next independent workspace; parked followers need no wakeup.
    fn signal(&self) {
        if let Some(next) = self.next(Instant::now()) {
            next.changed.notify_one();
        }
    }

    fn promote_yielded(&mut self, ready: &Supply, now: Instant) -> bool {
        let Some(next) = self
            .waiters
            .iter_mut()
            .filter(|e| {
                e.until > now
                    && e.retry_at.is_some()
                    && matches!(&e.local, Some(Local::Yielded(set)) if set == ready)
            })
            .min_by_key(|e| e.rank())
        else {
            return false;
        };
        next.retry_at = None;
        true
    }

    // HTTP handlers can finish admission out of order. Match the database's
    // (started_at, id) order within this workspace before choosing who wakes.
    fn ordered_index(&mut self, id: Uuid, started_us: Option<i64>) -> Option<usize> {
        let index = self.waiters.iter().position(|e| e.id == id)?;
        let Some(start) = started_us else {
            return Some(index);
        };
        let entry = &mut self.waiters[index];
        if entry.started_us.is_some() {
            return Some(index);
        }
        entry.started_us = Some(start);
        let space = entry.space;
        let earlier = self.waiters.iter().take(index).position(|e| {
            e.space == space && e.started_us.is_some_and(|us| (us, e.id) > (start, id))
        });
        if let Some(before) = earlier {
            let entry = self.waiters.remove(index)?;
            self.waiters.insert(before, entry);
            return Some(before);
        }
        Some(index)
    }

    fn remove(&mut self, id: Uuid, claimed: bool) -> bool {
        let Some(index) = self.waiters.iter().position(|entry| entry.id == id) else {
            return false;
        };
        let Some(removed) = self.waiters.remove(index) else {
            return false;
        };
        let space = removed.space;
        self.release_input(space, removed.input_bytes);
        if let Some(class) = removed.class {
            self.record_departure(removed.space, class, claimed);
        }
        let resource = removed.blocked_on;
        if self.active.get(&space) == Some(&id) {
            self.active.remove(&space);
        }
        match self.waiters.iter().position(|entry| entry.space == space) {
            // A cancellation or claim promotes the next waiter immediately.
            Some(next) if next >= index => self.waiters[next].retry_at = None,
            Some(_) => (),
            None => {
                self.order.remove(&space);
                self.rechecks.remove(&space);
            }
        }
        if resource.is_some()
            && let Some(next) = self
                .waiters
                .iter()
                .position(|e| e.space == space && e.blocked_on == resource)
            && next >= index
        {
            self.waiters[next].retry_at = None;
        }
        // A claim consumes one slot, not the entire ready set. Advance only
        // one turn that explicitly yielded to a competing local attempt.
        let now = Instant::now();
        if let Some(Local::Selecting(ready, _)) = removed.local
            && self.promote_yielded(&ready, now)
        {
            return true;
        }
        // A cancelled leader must not consume a release intended for a
        // different workspace. A successful claim actually consumed capacity.
        if !claimed && resource.is_some() && removed.retry_at.is_none() {
            for next in self.release_leaders(now) {
                if self.waiters[next].blocked_on == resource {
                    self.waiters[next].retry_at = None;
                }
            }
        }
        true
    }
}

impl DispatchQueue {
    pub(super) fn new(budget: Budget) -> Self {
        Self {
            state: Mutex::new(State {
                budget,
                ..Default::default()
            }),
            listener: OnceLock::new(),
        }
    }

    pub(super) fn resize(&self, budget: Budget) {
        if let Ok(mut state) = self.state.lock() {
            state.budget = budget;
        }
    }

    pub(super) fn retained(&self) -> Option<(usize, usize)> {
        let state = self.state.lock().ok()?;
        Some((
            state.waiters.len(),
            state.retained_bytes.saturating_mul(100) / state.budget.bytes,
        ))
    }

    // A real text turn always has a nonempty body. Do not reserve memory
    // for unauthenticated callers; prepare() repeats the exact check later.
    pub(super) fn preflight(&self) -> Result<(), Refusal> {
        let state = self.state.lock().map_err(|_| Refusal::Registration)?;
        if state.full() {
            return Err(Refusal::Queue);
        }
        if state.retained_bytes >= state.budget.bytes {
            return Err(Refusal::QueueBytes);
        }
        Ok(())
    }

    pub(super) fn watch_releases(self: &Arc<Self>, pool: &PgPool) {
        self.listener.get_or_init(|| {
            // Start only on contention. Never reserve a request connection
            // for LISTEN, even when the worker's pool has a single slot.
            let listener = PgPoolOptions::new()
                .max_connections(1)
                .connect_lazy_with(pool.connect_options().as_ref().clone());
            tokio::spawn(listen(listener, Arc::downgrade(self)))
        });
    }

    #[cfg(test)]
    pub(super) fn register(&self, id: Uuid, space: Uuid) -> Option<Waiter<'_>> {
        self.register_input(id, space, 0).ok()
    }

    #[cfg(test)]
    fn register_input(
        &self,
        id: Uuid,
        space: Uuid,
        input_bytes: usize,
    ) -> Result<Waiter<'_>, Refusal> {
        self.prepare_input(space, input_bytes)?.register(id, space)
    }

    #[cfg(test)]
    fn prepare_input(&self, space: Uuid, input_bytes: usize) -> Result<Pending<'_>, Refusal> {
        self.prepare(space, input_bytes, None)
    }

    pub(super) fn prepare(
        &self,
        space: Uuid,
        input_bytes: usize,
        model: Option<(&str, &str, bool)>,
    ) -> Result<Pending<'_>, Refusal> {
        let mut state = self.state.lock().map_err(|_| Refusal::Registration)?;
        if state.full() {
            return Err(Refusal::Queue);
        }
        let class = model.map(|model| state.classes.hash_one(model));
        if class.is_some_and(|class| state.unlikely_to_fit(class, space)) {
            return Err(Refusal::Forecast);
        }
        let used = state.workspace_bytes.get(&space).copied().unwrap_or(0);
        let tenant = used.saturating_add(input_bytes);
        if tenant > (state.budget.bytes / 2).max(input_bytes) {
            return Err(Refusal::WorkspaceBytes);
        }
        if state.retained_bytes.saturating_add(input_bytes) > state.budget.bytes {
            return Err(Refusal::QueueBytes);
        }
        state.preparing += 1;
        state.retained_bytes += input_bytes;
        if input_bytes > 0 {
            state.workspace_bytes.insert(space, tenant);
        }
        Ok(Pending {
            queue: self,
            input: Some((space, input_bytes)),
            class,
            until: Instant::now() + state.budget.wait,
        })
    }

    /// Local reconciliation or a peer's hint can only bring a recheck forward.
    pub(super) fn capacity_changed(&self) {
        self.release(None);
    }

    pub(super) fn reconciled(&self, backend: u32) {
        self.release(Some(backend));
    }

    fn release(&self, backend: Option<u32>) {
        if let Ok(mut state) = self.state.lock() {
            let now = Instant::now();
            if let Some(pid) = backend {
                if state.local_signals.len() >= MAX_HINTS {
                    state.local_signals.pop_front();
                }
                state.local_signals.push_back((pid, now + SIGNAL_INTERVAL));
            }
            state.capacity_epoch = state.capacity_epoch.wrapping_add(1);
            // Busy checks take turns but don't spend a future dispatch slot.
            state.rechecks = state.order.clone();
            for index in state.leaders(now, backend.is_some()) {
                state.waiters[index].retry_at = None;
            }
            state.signal();
        }
    }

    // The notification can race the commit acknowledgement. Never suppress
    // the local handoff, a peer's hint, or more than one echo per commit.
    fn local_echo(&self, backend: u32) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        let now = Instant::now();
        state.local_signals.retain(|&(_, until)| until > now);
        let Some(i) = state
            .local_signals
            .iter()
            .position(|&(pid, _)| pid == backend)
        else {
            return false;
        };
        state.local_signals.remove(i);
        true
    }

    // No database release follows a rejected tentative lease. Only a turn
    // that saw a ready route but lost local selection needs this signal.
    pub(super) fn unstarted_released(&self, resource: &Resource) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        let now = Instant::now();
        let next = state
            .waiters
            .iter_mut()
            .filter(|entry| {
                entry.until > now
                    && entry.retry_at.is_some_and(|at| at > now)
                    && matches!(&entry.local, Some(Local::Miss(s)) if s.contains(resource))
            })
            .min_by_key(|entry| entry.rank());
        let Some(next) = next else { return false };
        next.retry_at = None;
        state.signal();
        true
    }

    fn remove(&self, id: Uuid) {
        if let Ok(mut state) = self.state.lock()
            && state.remove(id, false)
        {
            state.signal();
        }
    }
}

pub(super) struct Pending<'q> {
    queue: &'q DispatchQueue,
    input: Option<(Uuid, usize)>,
    class: Option<u64>,
    until: Instant,
}

impl<'q> Pending<'q> {
    pub(super) fn register(mut self, id: Uuid, space: Uuid) -> Result<Waiter<'q>, Refusal> {
        let mut state = self.queue.state.lock().map_err(|_| Refusal::Registration)?;
        let (expected, input_bytes) = self.input.take().ok_or(Refusal::Registration)?;
        state.preparing -= 1;
        if expected != space || state.waiters.iter().any(|e| e.id == id) {
            state.release_input(expected, input_bytes);
            return Err(Refusal::Registration);
        }
        let changed = Arc::new(Notify::new());
        state.order.register(space);
        state.rechecks.register(space);
        let registered = Instant::now();
        state.waiters.push_back(Entry {
            id,
            space,
            input_bytes,
            class: self.class,
            registered,
            until: self.until,
            retry_at: None,
            waited: Duration::ZERO,
            started_us: None,
            rank_us: None,
            changed: changed.clone(),
            blocked_on: None,
            local: None,
        });
        state.signal();
        Ok(Waiter {
            queue: self.queue,
            id,
            changed,
        })
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if let Some((space, bytes)) = self.input.take()
            && let Ok(mut state) = self.queue.state.lock()
        {
            state.preparing -= 1;
            state.release_input(space, bytes);
        }
    }
}

pub(super) struct Waiter<'a> {
    queue: &'a DispatchQueue,
    id: Uuid,
    changed: Arc<Notify>,
}

impl Waiter<'_> {
    pub(super) async fn turn(&self) -> Option<Turn<'_>> {
        let started = Instant::now();
        loop {
            let changed = self.changed.notified();
            let wake = {
                let mut state = self.queue.state.lock().ok()?;
                let now = Instant::now();
                let index = state.waiters.iter().position(|entry| entry.id == self.id)?;
                let entry = &state.waiters[index];
                if entry.until <= now {
                    return None;
                }
                let wake = entry.retry_at.filter(|at| *at > now).unwrap_or(entry.until);
                if state.next(now).is_some_and(|next| next.id == self.id) {
                    let space = entry.space;
                    let registered = entry.registered;
                    let until = entry.until;
                    let waited = entry.waited + now.saturating_duration_since(started);
                    state.waiters[index].waited = waited;
                    // A released head can be waiting for a quote connection
                    // when a newer request already has a response from SQL.
                    state.waiters[index].local = Some(Local::Rechecking(now + RECHECK));
                    state.rechecks.served(&space);
                    state.active.insert(space, self.id);
                    let turn = Turn {
                        queue: self.queue,
                        id: self.id,
                        space,
                        epoch: state.capacity_epoch,
                        waited,
                        registered,
                        until,
                        began: now,
                        started_us: None,
                        heartbeat: None,
                        may_defer: false,
                        blocked_on: None,
                        parked: false,
                    };
                    state.signal();
                    return Some(turn);
                }
                state.signal();
                wake.min(entry.until)
            };
            tokio::select! {
                _ = changed => {},
                _ = tokio::time::sleep_until(wake) => {},
            }
        }
    }
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        self.queue.remove(self.id);
    }
}

/// One local selection turn per workspace. Only PostgreSQL grants permission to send.
pub(super) struct Turn<'a> {
    queue: &'a DispatchQueue,
    id: Uuid,
    space: Uuid,
    epoch: u64,
    pub(super) waited: Duration,
    registered: Instant,
    until: Instant,
    began: Instant,
    started_us: Option<i64>,
    heartbeat: Option<Instant>,
    may_defer: bool,
    blocked_on: Option<Supply>,
    parked: bool,
}

impl Turn<'_> {
    pub(super) fn deadline(&self) -> Instant {
        self.until
    }

    pub(super) fn resumed(&mut self) {
        let now = Instant::now();
        self.waited += now.saturating_duration_since(self.began);
        self.began = now;
    }

    pub(super) fn resources(&mut self, routes: impl ExactSizeIterator<Item = Resource>) {
        self.blocked_on = Supply::new(routes);
    }

    #[cfg(test)]
    fn quoted(&mut self, started_us: i64, live_ms: Option<u64>, may_defer: bool) {
        self.ranked_quote(started_us, started_us, live_ms, may_defer);
    }

    pub(super) fn ranked_quote(
        &mut self,
        started_us: i64,
        rank_us: i64,
        live_ms: Option<u64>,
        may_defer: bool,
    ) {
        self.started_us = Some(started_us);
        if let Ok(mut state) = self.queue.state.lock()
            && let Some(index) = state.ordered_index(self.id, Some(started_us))
        {
            state.waiters[index].rank_us = Some(rank_us);
        }
        // Count all query time against the heartbeat and leave an entire
        // recheck interval for scheduling and the next SQL round trip.
        self.may_defer = may_defer;
        if let Some(ms) = live_ms {
            self.heartbeat =
                Some(self.began + Duration::from_millis(ms.min(1_000)).saturating_sub(RECHECK));
        }
    }

    pub(super) fn dispatch_elapsed(&self) -> Duration {
        self.registered.elapsed()
    }

    /// Start the optional grace only after receiving an actual quote. Queue
    /// time and database latency still count against the original deadline.
    pub(super) fn can_wait_for_warm(&self) -> bool {
        self.queue.state.lock().is_ok_and(|state| {
            state.waiters.len() == 1
                && state.waiters.front().is_some_and(|entry| {
                    entry.id == self.id && entry.until > Instant::now() + WARM_GRACE
                })
        })
    }

    pub(super) fn claimed(&self) {
        if let Ok(mut state) = self.queue.state.lock()
            && state.active.get(&self.space) == Some(&self.id)
        {
            // A busy recheck parks the request without consuming its workspace's share.
            state.order.served(&self.space);
            state.rechecks.served(&self.space);
            // The next quote will read the new clock, including peer claims.
            for entry in &mut state.waiters {
                if entry.space == self.space {
                    entry.rank_us = None;
                }
            }
            state.remove(self.id, true);
            state.signal();
        }
    }

    pub(super) fn park(self) {
        self.park_for(RECHECK);
    }

    pub(super) fn park_busy(mut self) {
        if let Ok(mut state) = self.queue.state.lock()
            && let Some(index) = state.ordered_index(self.id, self.started_us)
        {
            // No release follows a lost SQL race. Pass only a previously
            // yielded turn, not every waiter for this supplier.
            if let Some(Local::Selecting(ready, _)) = state.waiters[index].local.take() {
                state.promote_yielded(&ready, Instant::now());
            }
            self.park_locked(&mut state, index, RECHECK, None);
            state.signal();
        }
    }

    pub(super) fn park_local(self, ready: impl ExactSizeIterator<Item = Resource>) {
        self.park_inner(RECHECK, Supply::new(ready).map(Local::Miss));
    }

    pub(super) fn park_for(self, delay: Duration) {
        self.park_inner(delay, None);
    }

    // Avoid speculative leases that lose on every route to the same
    // higher-ranked turns. PostgreSQL still decides every physical claim.
    // Publish the attempt or yield under the same lock as claim/cancellation.
    pub(super) fn selecting(
        mut self,
        routes: impl ExactSizeIterator<Item = Resource>,
    ) -> Option<Self> {
        let (Some(start), Some((ready, parallel))) = (self.started_us, Supply::contested(routes))
        else {
            return Some(self);
        };
        let Ok(mut state) = self.queue.state.lock() else {
            return Some(self);
        };
        let Some(index) = state.ordered_index(self.id, Some(start)) else {
            return Some(self);
        };
        let now = Instant::now();
        // Yield also while a released, higher-ranked head is refreshing the
        // same supply. A different set, an unranked turn or a stalled lookup
        // cannot suppress the next scheduled recheck.
        let mut ahead = state.waiters.iter().filter(|e| {
            e.until > now
                && e.rank() < state.waiters[index].rank()
                && match &e.local {
                    Some(Local::Selecting(set, end)) => *end > now && *set == ready,
                    Some(Local::Rechecking(end)) => {
                        // The last quote includes occupied routes. Don't let
                        // a newcomer take the one free route from a leader
                        // refreshing that same roster.
                        *end > now
                            && e.blocked_on.as_ref().is_some_and(|set| {
                                *set == ready || self.blocked_on.as_ref() == Some(set)
                            })
                    }
                    _ => false,
                }
        });
        if ahead.nth(parallel - 1).is_some() {
            self.park_locked(&mut state, index, RECHECK, Some(Local::Yielded(ready)));
            state.signal();
            None
        } else {
            state.waiters[index].local = Some(Local::Selecting(ready, now + RECHECK));
            Some(self)
        }
    }

    fn park_inner(mut self, delay: Duration, local: Option<Local>) {
        if let Ok(mut state) = self.queue.state.lock()
            && state.active.get(&self.space) == Some(&self.id)
            && let Some(index) = state.ordered_index(self.id, self.started_us)
        {
            self.park_locked(&mut state, index, delay, local);
            state.signal();
        }
    }

    fn park_locked(
        &mut self,
        state: &mut State,
        index: usize,
        delay: Duration,
        local: Option<Local>,
    ) {
        state.active.remove(&self.space);
        let now = Instant::now();
        let mut at = now + delay.min(RECHECK);
        state.waiters[index].waited = self.waited;
        // A follower cannot win the same sole busy physical slot.
        // Other models with independent supply still poll normally.
        state.waiters[index].blocked_on = self.blocked_on.take();
        let contended = self.may_defer || matches!(local, Some(Local::Yielded(_) | Local::Miss(_)));
        state.waiters[index].local = local;
        if contended && let Some(heartbeat) = self.heartbeat {
            let entry = &state.waiters[index];
            let local_follower = state.waiters.iter().take(index).any(|e| {
                e.space == self.space
                    && (entry.blocked_on.is_none() || e.blocked_on == entry.blocked_on)
            });
            // Only the front of a shared queue needs the short poll. Keep
            // the others live in SQL and interrupt them on actual releases.
            let shared_follower =
                entry.blocked_on.is_some() && !state.release_leaders(now).contains(&index);
            if local_follower || shared_follower {
                at = at.max(heartbeat);
            }
        }
        // A release may have raced this quote before we knew its
        // supply. Apply the same bound as for already parked turns.
        let released =
            state.capacity_epoch != self.epoch && state.release_leaders(now).contains(&index);
        state.waiters[index].retry_at = (!released).then_some(at);
        self.parked = true;
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        if !self.parked {
            self.queue.remove(self.id);
        }
    }
}

#[cfg(test)]
mod recheck_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_room_enforces_the_supplied_window_before_resizing() {
        let q = DispatchQueue::default();
        let space = Uuid::from_u128(123);
        let held: Vec<_> = (0..64)
            .map(|i| q.register(Uuid::from_u128(i), space).unwrap())
            .collect();
        assert!(q.register(Uuid::from_u128(65), space).is_none());
        assert_eq!(q.retained(), Some((64, 0)));
        drop(held);
        assert_eq!(q.retained(), Some((0, 0)));
    }

    #[test]
    fn retained_input_is_limited_per_workspace_and_released_by_cancellation() {
        let q = DispatchQueue::default();
        let [a, b, c] = [1, 2, 3].map(Uuid::from_u128);
        let first = q.register_input(a, a, MAX_SPACE_BYTES).unwrap();
        assert!(matches!(
            q.register_input(c, a, 1),
            Err(Refusal::WorkspaceBytes)
        ));
        let _other = q.register_input(b, b, MAX_SPACE_BYTES).unwrap();
        assert!(matches!(
            q.register_input(c, c, 1),
            Err(Refusal::QueueBytes)
        ));
        assert!(q.register_input(c, c, usize::MAX).is_err());
        drop(first);
        assert!(q.register_input(c, c, MAX_SPACE_BYTES).is_ok());
    }

    #[tokio::test]
    async fn warm_grace_yields_to_queue_pressure_and_keeps_the_original_deadline() {
        let q = DispatchQueue::default();
        let a = q.register(Uuid::from_u128(11), Uuid::from_u128(1)).unwrap();
        let turn = a.turn().await.unwrap();
        assert!(turn.can_wait_for_warm());
        let b = q.register(Uuid::from_u128(21), Uuid::from_u128(2)).unwrap();
        assert!(!turn.can_wait_for_warm());
        drop(b);
        q.state.lock().unwrap().waiters[0].until = Instant::now() + WARM_GRACE;
        assert!(!turn.can_wait_for_warm());
    }

    #[tokio::test]
    async fn a_workspace_gets_one_turn_even_with_many_keys() {
        let q = DispatchQueue::default();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let [a1, a2, a3, b1, b2] = [(a, 11), (a, 12), (a, 13), (b, 21), (b, 22)]
            .map(|(space, id)| q.register(Uuid::from_u128(id), space).unwrap());
        for entry in [&a1, &b1, &a2, &b2, &a3] {
            let turn = tokio::time::timeout(Duration::from_secs(1), entry.turn())
                .await
                .unwrap()
                .unwrap();
            turn.claimed();
        }
        assert!(q.state.lock().unwrap().waiters.is_empty());
    }

    #[tokio::test]
    async fn different_workspaces_prepare_in_parallel_and_a_cancelled_turn_releases_its_place() {
        let q = DispatchQueue::default();
        let [a1, a2, b] = [(1, 11), (1, 12), (2, 21)].map(|(space, id)| {
            q.register(Uuid::from_u128(id), Uuid::from_u128(space))
                .unwrap()
        });
        let first = a1.turn().await.unwrap();
        let other = tokio::time::timeout(Duration::from_secs(1), b.turn())
            .await
            .unwrap()
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::ZERO, a2.turn())
                .await
                .is_err()
        );
        drop(first);
        let next = tokio::time::timeout(Duration::from_secs(1), a2.turn())
            .await
            .unwrap()
            .unwrap();
        next.claimed();
        other.claimed();
        let state = q.state.lock().unwrap();
        assert!(state.active.is_empty());
        assert!(state.waiters.is_empty());
    }

    #[tokio::test]
    async fn capacity_change_during_a_turn_does_not_park_it_and_drop_clears_it() {
        let q = DispatchQueue::default();
        let a = q.register(Uuid::from_u128(11), Uuid::from_u128(1)).unwrap();
        let b = q.register(Uuid::from_u128(21), Uuid::from_u128(2)).unwrap();
        let turn = a.turn().await.unwrap();
        q.capacity_changed();
        turn.park();
        {
            let state = q.state.lock().unwrap();
            assert!(state.waiters.front().unwrap().retry_at.is_none());
            assert!(state.active.is_empty());
        }
        drop(a.turn().await.unwrap());
        drop(b.turn().await.unwrap());
        assert!(q.state.lock().unwrap().waiters.is_empty());
    }

    #[tokio::test]
    async fn a_release_wakes_one_per_workspace_and_cancellation_promotes_the_next() {
        let q = DispatchQueue::default();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let [a1, b1, a2, a3] = [(a, 11), (b, 21), (a, 12), (a, 13)]
            .map(|(space, id)| q.register(Uuid::from_u128(id), space).unwrap());
        for waiter in [&a1, &b1, &a2, &a3] {
            waiter.turn().await.unwrap().park();
        }
        q.capacity_changed();
        {
            let state = q.state.lock().unwrap();
            assert!(state.waiters[0].retry_at.is_none());
            assert!(state.waiters[1].retry_at.is_none());
            assert!(state.waiters[2].retry_at.is_some());
            assert!(state.waiters[3].retry_at.is_some());
        }
        drop(a1);
        let state = q.state.lock().unwrap();
        assert_eq!(state.waiters[1].id, a2.id);
        assert!(state.waiters[1].retry_at.is_none());
        assert!(state.waiters[2].retry_at.is_some());
    }

    #[tokio::test]
    async fn busy_rechecks_rotate_without_spending_a_dispatch_turn() {
        let q = DispatchQueue::default();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let first = q.register(Uuid::from_u128(11), a).unwrap();
        let other = q.register(Uuid::from_u128(21), b).unwrap();
        let second = q.register(Uuid::from_u128(12), a).unwrap();
        first.turn().await.unwrap().park();
        let turn = tokio::time::timeout(Duration::from_secs(1), other.turn())
            .await
            .unwrap()
            .unwrap();
        turn.park();
        second.turn().await.unwrap().park();
        // A retryable miss does not move A behind B once capacity reopens.
        q.capacity_changed();
        for entry in [&first, &other, &second] {
            let turn = tokio::time::timeout(Duration::from_secs(1), entry.turn())
                .await
                .unwrap()
                .unwrap();
            turn.claimed();
        }
    }
}
