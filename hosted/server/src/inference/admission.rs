mod adaptive;
mod lanes;
pub(super) mod storage;
pub(super) use lanes::{Lane, LanePermit};

use super::{TextDrain, dispatch_queue::Budget};
use crate::{
    config::{TextRequestLimits, WebSocketLimits},
    http::ReadBudget,
};
use adaptive::Window;
use std::{
    collections::{HashMap, VecDeque, hash_map::Entry},
    fmt::Write,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};
use tokio::{
    sync::{Notify, watch},
    time::Instant,
};
use uuid::Uuid;

// Headroom for the process, TLS and the OS, not a per-host request count.
pub(super) fn usable_mib(free: usize) -> usize {
    free.saturating_sub(128)
}

pub(super) const TURN_MIB: usize = 32;

#[derive(Clone, Copy, Debug)]
pub(super) enum Refusal {
    Auth,
    Workspace,
    Worker,
    Pressure,
    Holds,
    Queue,
    QueueBytes,
    WorkspaceBytes,
    Registration,
    Deadline,
    Database,
    Quote,
    Rate,
    Forecast,
    Images,
    Counting,
}

const REASONS: [&str; 16] = [
    "auth",
    "workspace",
    "worker",
    "pressure",
    "holds",
    "queue",
    "queue_bytes",
    "workspace_bytes",
    "registration",
    "deadline",
    "database",
    "quote",
    "rate",
    "forecast",
    "images",
    "counting",
];

#[derive(Clone)]
pub(super) struct Capacity {
    active: Arc<Mutex<Active>>,
    optional: Arc<OptionalWrites>,
    available: Arc<Notify>,
    per_worker: usize,
    per_workspace: usize,
    drain: Option<TextDrain>,
}

struct Active {
    total: usize,
    waiting: usize,
    resuming: usize,
    workspaces: HashMap<Uuid, usize>,
    window: Window,
    checking: usize,
    history_bytes: usize,
    lanes: [usize; 2],
    arrivals: VecDeque<Instant>,
    refused: [u64; REASONS.len()],
}

impl Active {
    fn working(&self) -> usize {
        self.total - self.waiting
    }

    fn full(&self, ceiling: usize, checking: usize) -> bool {
        // A parked request still owns its tenant allowance, memory and drain
        // handle. Never lend an explicitly configured maximum to another turn.
        self.total + checking >= ceiling
            || self.working() + self.resuming + checking >= self.window.limit()
            || self.total + checking >= self.window.limit() + self.window.queue_credit()
    }

    // The check before authentication can reject, but only a successful
    // admission charges the rate window. Recheck under the same lock then.
    fn can_enter(&mut self, ceiling: usize, checking: usize) -> bool {
        if self.full(ceiling, checking) {
            if checking > 0 && !self.full(ceiling, 0) {
                self.refused[Refusal::Auth as usize] += 1;
                return false;
            }
            self.window.saturated = true;
            let reason = if self.total < ceiling && self.window.restricted() {
                Refusal::Pressure
            } else {
                Refusal::Worker
            };
            self.refused[reason as usize] += 1;
            return false;
        }
        let Some(maximum) = self.window.limits.max_requests_per_second else {
            return true;
        };
        let now = Instant::now();
        while self
            .arrivals
            .front()
            .is_some_and(|t| (now - *t).as_secs() >= 1)
        {
            self.arrivals.pop_front();
        }
        if self.arrivals.len() + checking >= maximum {
            self.refused[Refusal::Rate as usize] += 1;
            return false;
        }
        true
    }
}

/// Shared by the worker's best-effort writers. Check freshness at use time:
/// a blocked filesystem sampler cannot update a cached pause flag.
pub(super) struct OptionalWrites {
    active: Arc<Mutex<Active>>,
    paused_events: AtomicU64,
    rejected: AtomicU64,
    unconfirmed: AtomicU64,
}

impl OptionalWrites {
    pub(super) fn paused(&self) -> bool {
        self.active
            .lock()
            .map_or(true, |a| a.window.pause_optional())
    }

    // Only a concrete event counts. Polling for a capture target does not.
    pub(super) fn skip_event(&self) -> bool {
        if !self.paused() {
            return false;
        }
        self.paused_events.fetch_add(1, Relaxed);
        true
    }

    pub(super) fn rejected(&self) {
        self.rejected.fetch_add(1, Relaxed);
    }

    pub(super) fn unconfirmed(&self) {
        self.unconfirmed.fetch_add(1, Relaxed);
    }

    pub(super) fn write_metrics(&self, output: &mut String) {
        const NAME: &str = "relay_hosted_text_optional_incomplete_total";
        writeln!(output, "# TYPE {NAME} counter").unwrap();
        for (reason, count) in [
            ("paused", &self.paused_events),
            ("queue", &self.rejected),
            ("unconfirmed", &self.unconfirmed),
        ] {
            writeln!(
                output,
                "{NAME}{{reason=\"{reason}\"}} {}",
                count.load(Relaxed)
            )
            .unwrap();
        }
    }
}

#[cfg(test)]
impl Default for Capacity {
    fn default() -> Self {
        Self::new(super::FIXTURE_WINDOW, 20)
    }
}

impl Capacity {
    fn new(per_worker: usize, per_workspace: usize) -> Self {
        Self::with_window(Window::new(per_worker), per_worker, per_workspace, None)
    }

    #[cfg(test)]
    fn requests(drain: TextDrain, limits: TextRequestLimits) -> Self {
        Self::for_pool(drain, limits, super::FIXTURE_WINDOW)
    }

    pub(super) fn for_pool(
        drain: TextDrain,
        limits: TextRequestLimits,
        connections: usize,
    ) -> Self {
        // Before the first resource sample, allow at most one turn per
        // connection. The listener waits for the sampler before serving.
        let mut window = Window::new(connections.min(limits.ceiling()));
        window.limits = limits;
        Self::with_window(
            window,
            limits.ceiling(),
            limits.per_workspace.unwrap_or(limits.ceiling()),
            Some(drain),
        )
    }

    fn with_window(
        window: Window,
        per_worker: usize,
        per_workspace: usize,
        drain: Option<TextDrain>,
    ) -> Self {
        let active = Arc::new(Mutex::new(Active {
            total: 0,
            waiting: 0,
            resuming: 0,
            workspaces: HashMap::new(),
            window,
            checking: 0,
            history_bytes: 0,
            lanes: [0; 2],
            arrivals: VecDeque::new(),
            refused: [0; REASONS.len()],
        }));
        Self {
            optional: Arc::new(OptionalWrites {
                active: active.clone(),
                paused_events: AtomicU64::new(0),
                rejected: AtomicU64::new(0),
                unconfirmed: AtomicU64::new(0),
            }),
            active,
            available: Arc::new(Notify::new()),
            per_worker,
            per_workspace,
            drain,
        }
    }

    #[cfg(test)]
    pub(super) fn full(&self) -> bool {
        self.active
            .lock()
            .map_or(true, |a| a.full(self.per_worker, a.checking))
    }

    pub(super) fn queue_budget(&self) -> Budget {
        self.active.lock().expect("new capacity").window.queue()
    }

    pub(super) fn optional_writes(&self) -> Arc<OptionalWrites> {
        self.optional.clone()
    }

    pub(super) fn refused(&self, reason: Refusal) {
        if let Ok(mut active) = self.active.lock() {
            active.refused[reason as usize] += 1;
        }
    }

    #[cfg(test)]
    fn try_enter(&self, workspace: Uuid) -> Option<Permit> {
        self.begin_auth()?.admit(workspace)
    }

    pub(super) fn begin_auth(&self) -> Option<Checking<'_>> {
        self.begin_up_to(self.per_worker, self.per_worker)
    }

    fn begin_up_to(&self, ceiling: usize, max_pending: usize) -> Option<Checking<'_>> {
        let mut active = self.active.lock().ok()?;
        let pending = active.checking;
        if !active.can_enter(ceiling, pending) {
            return None;
        }
        if pending >= max_pending {
            active.refused[Refusal::Auth as usize] += 1;
            return None;
        }
        active.checking += 1;
        Some(Checking(Some(self)))
    }
}

/// Account for competing lookups before SQL, without consuming an arrival,
/// reading a body or granting a turn. Cancellation returns the place.
pub(super) struct Checking<'a>(Option<&'a Capacity>);

impl Drop for Checking<'_> {
    fn drop(&mut self) {
        if let Some(capacity) = self.0
            && let Ok(mut active) = capacity.active.lock()
        {
            active.checking -= 1;
        }
    }
}

impl Checking<'_> {
    pub(super) fn admit(self, workspace: Uuid) -> Option<Permit> {
        let ceiling = self.0?.per_worker;
        self.admit_up_to(workspace, ceiling)
    }

    fn admit_up_to(mut self, workspace: Uuid, ceiling: usize) -> Option<Permit> {
        let capacity = self.0.take()?;
        let mut active = capacity.active.lock().ok()?;
        active.checking -= 1;
        let used = active.workspaces.get(&workspace).copied().unwrap_or(0);
        let automatic = capacity.drain.is_some();
        if used >= capacity.per_workspace || (automatic && used >= active.window.workspace_limit())
        {
            active.refused[Refusal::Workspace as usize] += 1;
            active.window.saturated |= automatic && used < capacity.per_workspace;
            return None;
        }
        if !active.can_enter(ceiling, 0) {
            return None;
        }
        if active.window.limits.max_requests_per_second.is_some() {
            active.arrivals.push_back(Instant::now());
        }
        *active.workspaces.entry(workspace).or_default() += 1;
        active.total += 1;
        active.window.peak = active.window.peak.max(active.working());
        Some(Permit {
            active: capacity.active.clone(),
            available: capacity.available.clone(),
            waiting: false,
            resuming: false,
            workspace,
            _drain: capacity.drain.as_ref().map(TextDrain::track),
        })
    }
}

/// Releases admission when the owning turn or connection ends.
pub(super) struct Permit {
    active: Arc<Mutex<Active>>,
    available: Arc<Notify>,
    waiting: bool,
    resuming: bool,
    workspace: Uuid,
    _drain: Option<watch::Receiver<bool>>,
}

impl Permit {
    pub(super) fn workspace(&self) -> Uuid {
        self.workspace
    }

    pub(super) fn observe_input(&self, bytes: usize) {
        if let Ok(mut active) = self.active.lock() {
            active.window.observe_input(bytes);
        }
    }

    pub(super) fn park(&mut self) {
        if !self.waiting
            && let Ok(mut state) = self.active.lock()
        {
            self.waiting = true;
            state.waiting += 1;
            self.available.notify_one();
        }
    }

    // Never hold a database connection or a physical permit here. Only
    // previously admitted requests may drain a critical stop, one at a time.
    pub(super) async fn resume(&mut self) -> Option<()> {
        while self.waiting {
            let changed = self.available.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let mut state = self.active.lock().ok()?;
                if !self.resuming {
                    state.resuming += 1;
                    self.resuming = true;
                }
                if state.working() < state.window.limit().max(1) {
                    state.waiting -= 1;
                    state.resuming -= 1;
                    self.waiting = false;
                    self.resuming = false;
                    state.window.peak = state.window.peak.max(state.working());
                    if state.resuming > 0 && state.working() < state.window.limit() {
                        self.available.notify_one();
                    }
                    return Some(());
                }
            }
            changed.await;
        }
        Some(())
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let Ok(mut active) = self.active.lock()
            && let Entry::Occupied(mut entry) = active.workspaces.entry(self.workspace)
        {
            *entry.get_mut() -= 1;
            if *entry.get() == 0 {
                entry.remove();
            }
            active.total -= 1;
            active.waiting -= usize::from(self.waiting);
            active.resuming -= usize::from(self.resuming);
            if active.resuming > 0 {
                self.available.notify_one();
            }
        }
    }
}

pub(crate) struct TextProbes {
    pub(crate) db: Arc<super::WorkerDatabase>,
    pub(super) turns: Capacity,
    pub(super) sockets: Option<Arc<SocketBudget>>,
    pub(super) routing: Arc<super::routing::Metrics>,
}

impl TextProbes {
    pub(crate) fn write_metrics(&self, output: &mut String) {
        if let Some(sockets) = &self.sockets {
            sockets.write_metrics(output);
        }
        if let Ok(active) = self.turns.active.lock() {
            writeln!(
                output,
                "# TYPE relay_hosted_text_requests_active gauge\nrelay_hosted_text_requests_active {}",
                active.total
            )
            .unwrap();
            writeln!(
                output,
                "# TYPE relay_hosted_text_request_limit gauge\nrelay_hosted_text_request_limit {}",
                active.window.limit()
            )
            .unwrap();
            if let Some(pct) = active.window.measured_pct() {
                writeln!(
                    output,
                    "# TYPE relay_hosted_disk_used_percent gauge\nrelay_hosted_disk_used_percent {pct}"
                )
                .unwrap();
            }
            for (name, value) in [
                (
                    "optional_writes_paused",
                    usize::from(active.window.pause_optional()),
                ),
                ("working", active.working()),
                ("waiting", active.waiting),
                ("queue_credit", active.window.queue_credit()),
                ("queue_limit", active.window.queue().requests),
                ("queue_limit_bytes", active.window.queue().bytes),
                (
                    "workspace_limit",
                    active
                        .window
                        .workspace_limit()
                        .min(self.turns.per_workspace),
                ),
                ("image_limit", self.turns.lane_limit(&active, Lane::Images)),
                (
                    "count_limit",
                    self.turns.lane_limit(&active, Lane::Counting),
                ),
                ("auth_limit", active.window.auth_limit()),
                ("auth_pending", active.checking),
            ] {
                writeln!(
                    output,
                    "# TYPE relay_hosted_text_{name} gauge\nrelay_hosted_text_{name} {value}"
                )
                .unwrap();
            }
            if active.refused.iter().any(|&n| n != 0) {
                output.push_str("# TYPE relay_hosted_text_refused_total counter\n");
                for (reason, count) in REASONS.iter().zip(active.refused) {
                    writeln!(
                        output,
                        "relay_hosted_text_refused_total{{reason=\"{reason}\"}} {count}"
                    )
                    .unwrap();
                }
            }
        }
        self.turns.optional.write_metrics(output);
        self.routing.write_metrics(output);
    }
}

pub(super) struct SocketBudget {
    connections: Capacity,
    turns: Capacity,
    pub(super) auth: ReadBudget,
    upgrade_busy: AtomicU64,
}

pub(super) struct HistoryPermit {
    active: Arc<Mutex<Active>>,
    bytes: usize,
}

impl Drop for HistoryPermit {
    fn drop(&mut self) {
        if let Ok(mut active) = self.active.lock() {
            active.history_bytes -= self.bytes;
        }
    }
}

impl SocketBudget {
    pub(super) fn new(limits: WebSocketLimits, db_connections: u32, turns: Capacity) -> Self {
        let running = (db_connections / 4).max(1) as usize;
        Self {
            connections: Capacity::new(limits.per_worker, limits.per_workspace),
            // Leave authentication of new turns out of the reconnect queue.
            auth: ReadBudget::bounded(running, limits.per_worker.saturating_sub(running)),
            turns,
            upgrade_busy: AtomicU64::new(0),
        }
    }

    fn limits(&self) -> (usize, usize) {
        self.turns.active.lock().map_or((0, 0), |active| {
            let sockets = active.window.sockets().min(self.connections.per_worker);
            (sockets, active.window.limit())
        })
    }

    pub(super) fn begin_upgrade(&self) -> Option<Checking<'_>> {
        let (sockets, pending) = self.limits();
        self.connections.begin_up_to(sockets, pending)
    }

    pub(super) fn admit(&self, auth: Checking<'_>, workspace: Uuid) -> Option<Permit> {
        auth.admit_up_to(workspace, self.limits().0)
    }

    #[cfg(test)]
    fn try_enter(&self, workspace: Uuid) -> Option<Permit> {
        self.admit(self.begin_upgrade()?, workspace)
    }

    pub(super) fn record_busy(&self) {
        self.upgrade_busy.fetch_add(1, Relaxed);
    }

    // Shrinking the budget never invalidates another socket's checkpoint.
    // A replacement or close returns bytes even while over the new limit.
    pub(super) fn retain_history(&self, bytes: usize) -> Option<HistoryPermit> {
        let mut active = self.turns.active.lock().ok()?;
        let next = active.history_bytes.checked_add(bytes)?;
        if next > active.window.history_bytes(self.connections.per_worker) {
            return None;
        }
        active.history_bytes = next;
        Some(HistoryPermit {
            active: self.turns.active.clone(),
            bytes,
        })
    }

    pub(super) fn history_usage(&self) -> Option<(usize, usize)> {
        let active = self.turns.active.lock().ok()?;
        Some((
            active.history_bytes,
            active.window.history_bytes(self.connections.per_worker),
        ))
    }

    pub(crate) fn write_metrics(&self, output: &mut String) {
        let mut sample = |name, kind, value| {
            writeln!(output, "# TYPE {name} {kind}\n{name} {value}").unwrap();
        };
        if let Ok(active) = self.connections.active.lock() {
            sample(
                "relay_hosted_websocket_connections",
                "gauge",
                active.total as u64,
            );
        }
        sample(
            "relay_hosted_websocket_connection_limit",
            "gauge",
            self.limits().0 as u64,
        );
        sample(
            "relay_hosted_websocket_upgrade_busy_total",
            "counter",
            self.upgrade_busy.load(Relaxed),
        );
        if let Some((used, limit)) = self.history_usage() {
            sample(
                "relay_hosted_websocket_bridge_history_bytes",
                "gauge",
                used as u64,
            );
            sample(
                "relay_hosted_websocket_bridge_history_limit_bytes",
                "gauge",
                limit as u64,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX_LOCAL_REQUESTS: usize = 32;
    const MAX_WORKSPACE_REQUESTS: usize = 20;

    #[test]
    fn concurrent_lookups_reserve_remaining_room_but_never_spend_an_arrival_on_drop() {
        for limits in [
            TextRequestLimits {
                per_worker: Some(2),
                ..Default::default()
            },
            TextRequestLimits {
                max_requests_per_second: Some(2),
                ..Default::default()
            },
        ] {
            let cap = Capacity::requests(TextDrain::default(), limits);
            let first = cap.begin_auth().unwrap();
            let other = cap.begin_auth().unwrap();
            assert!(cap.begin_auth().is_none());
            drop(first);
            let next = cap.begin_auth().unwrap();
            let held = other.admit(Uuid::nil()).unwrap();
            assert!(cap.begin_auth().is_none());
            cap.sample_cpu(100);
            assert!(next.admit(Uuid::nil()).is_none());
            drop(held);
            let active = cap.active.lock().unwrap();
            assert_eq!((active.total, active.checking), (0, 0));
            assert_eq!(
                active.arrivals.len(),
                usize::from(limits.max_requests_per_second.is_some())
            );
        }
    }

    #[test]
    fn simultaneous_upgrades_cannot_all_look_up_the_last_socket() {
        let capacity = Capacity::requests(TextDrain::default(), Default::default());
        let sockets = SocketBudget::new(
            WebSocketLimits {
                per_worker: 1,
                per_workspace: 1,
            },
            4,
            capacity.clone(),
        );
        let pending = sockets.begin_upgrade().unwrap();
        assert!(sockets.begin_upgrade().is_none());
        drop(pending);
        let pending = sockets.begin_upgrade().unwrap();
        capacity.sample_cpu(100);
        assert!(sockets.admit(pending, Uuid::nil()).is_none());
        assert_empty(&sockets.connections);
    }

    #[tokio::test(start_paused = true)]
    async fn rolling_rate_is_opt_in_and_a_concurrency_refusal_spends_no_arrival() {
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let limits = TextRequestLimits {
            per_worker: Some(1),
            max_requests_per_second: Some(2),
            ..Default::default()
        };
        let c = Capacity::requests(TextDrain::default(), limits);
        drop(c.begin_auth().unwrap());
        let first = c.try_enter(a).unwrap();
        assert!(c.begin_auth().is_none());
        assert!(c.try_enter(b).is_none());
        drop(first);
        tokio::time::advance(std::time::Duration::from_millis(600)).await;
        drop(c.try_enter(b).unwrap());
        assert!(c.begin_auth().is_none());
        assert!(c.try_enter(a).is_none());
        tokio::time::advance(std::time::Duration::from_millis(400)).await;
        drop(c.begin_auth().unwrap());
        drop(c.try_enter(a).unwrap());
        assert!(c.try_enter(b).is_none());
        let auto = Capacity::requests(TextDrain::default(), Default::default());
        for _ in 0..10_000 {
            drop(auto.try_enter(a).unwrap());
        }
        assert!(auto.active.lock().unwrap().arrivals.is_empty());
    }

    #[test]
    fn lanes_and_idle_sockets_follow_pressure_and_never_borrow_manual_ceilings() {
        let c = Capacity::requests(
            TextDrain::default(),
            TextRequestLimits {
                max_image_requests: Some(1),
                max_token_count_requests: Some(2),
                max_websocket_connections: Some(2),
                max_requests_per_second: Some(1),
                ..Default::default()
            },
        );
        let sockets = SocketBudget::new(WebSocketLimits::default(), 4, c.clone());
        let a = Uuid::nil();
        let first = sockets.try_enter(a).unwrap();
        let second = sockets.try_enter(a).unwrap();
        assert!(sockets.begin_upgrade().is_none());
        let turn = c.try_enter(a).unwrap();
        let image = c.try_lane(Lane::Images).unwrap();
        assert!(c.try_lane(Lane::Images).is_none());
        let counts = [
            c.try_lane(Lane::Counting).unwrap(),
            c.try_lane(Lane::Counting).unwrap(),
        ];
        assert!(c.try_lane(Lane::Counting).is_none());
        c.sample_cpu(100);
        drop((first, image, counts));
        assert!(sockets.try_enter(a).is_none());
        assert!(c.try_lane(Lane::Images).is_none());
        assert_eq!(c.active.lock().unwrap().total, 1);
        drop((second, turn));
        assert_empty(&c);
    }

    #[test]
    fn request_limits_bound_each_workspace_and_the_whole_worker() {
        let limits = TextRequestLimits {
            per_worker: Some(16),
            per_workspace: Some(8),
            ..Default::default()
        };
        let cap = Capacity::requests(TextDrain::default(), limits);
        let mut active = Vec::new();
        for i in 0..2 {
            let space = Uuid::from_u128(i);
            for _ in 0..8 {
                active.push(cap.try_enter(space).unwrap());
            }
            assert!(cap.try_enter(space).is_none());
        }
        assert!(cap.full());
        assert!(cap.try_enter(Uuid::from_u128(9)).is_none());
        active.clear();
        assert_empty(&cap);
    }

    fn assert_empty(cap: &Capacity) {
        let state = cap.active.lock().unwrap();
        assert_eq!(state.total, 0);
        assert_eq!(state.checking, 0);
        assert!(state.workspaces.is_empty());
    }

    #[test]
    fn workspace_ceiling_leaves_global_room_and_drop_reclaims_it() {
        let cap = Capacity::default();
        let [a, b, c] = [1, 2, 3].map(Uuid::from_u128);
        let mut first: Vec<_> = (0..MAX_WORKSPACE_REQUESTS)
            .map(|_| cap.try_enter(a).unwrap())
            .collect();
        assert!(cap.try_enter(a).is_none());
        let second: Vec<_> = (MAX_WORKSPACE_REQUESTS..MAX_LOCAL_REQUESTS)
            .map(|_| cap.try_enter(b).unwrap())
            .collect();
        assert!(cap.try_enter(c).is_none());
        drop(first.pop());
        let replacement = cap.try_enter(c).unwrap();
        assert!(cap.try_enter(a).is_none());
        drop((first, second, replacement));
        assert_empty(&cap);
    }

    #[tokio::test]
    async fn cancelling_a_task_releases_its_permit() {
        let cap = Capacity::default();
        let workspace = Uuid::from_u128(1);
        let permit = cap.try_enter(workspace).unwrap();
        let job = tokio::spawn(async move {
            let _permit = permit;
            std::future::pending::<()>().await;
        });
        job.abort();
        assert!(job.await.unwrap_err().is_cancelled());
        assert_empty(&cap);
    }

    #[tokio::test]
    async fn drain_waits_for_a_detached_admission() {
        let drain = TextDrain::default();
        let cap = Capacity::requests(drain.clone(), TextRequestLimits::default());
        let admitted = cap.try_enter(Uuid::from_u128(1)).unwrap();
        drain.begin();
        assert!(drain.upgrade().is_none());
        assert!(
            tokio::time::timeout(std::time::Duration::ZERO, drain.wait())
                .await
                .is_err()
        );
        drop(admitted);
        tokio::time::timeout(std::time::Duration::ZERO, drain.wait())
            .await
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn thousand_simultaneous_admissions_share_the_process_and_workspace_limits() {
        let cap = Arc::new(Capacity::default());
        for shared in [true, false] {
            let start = Arc::new(tokio::sync::Barrier::new(1_001));
            let mut jobs = tokio::task::JoinSet::new();
            for n in 1..=1_000 {
                let (start, cap) = (start.clone(), cap.clone());
                jobs.spawn(async move {
                    start.wait().await;
                    cap.try_enter(Uuid::from_u128(if shared { 1 } else { n }))
                });
            }
            start.wait().await;
            let mut held = Vec::new();
            while let Some(result) = jobs.join_next().await {
                held.extend(result.unwrap());
            }
            assert_eq!(
                held.len(),
                if shared {
                    MAX_WORKSPACE_REQUESTS
                } else {
                    MAX_LOCAL_REQUESTS
                }
            );
            drop(held);
            assert_empty(&cap);
        }
    }
}
