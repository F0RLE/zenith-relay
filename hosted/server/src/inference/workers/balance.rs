use super::{
    Control, Duration, Instant, Load, Sender, Snapshot, Uuid,
    cost::{Costs, Job},
};
use std::{
    collections::BTreeMap,
    net::Ipv4Addr,
    sync::{Arc, Mutex},
};
use zenith_relay_worker::{BODY_LIMIT, HostStats, Pressure, Severity};

use crate::inference::admission::{Capacity, TURN_MIB, usable_mib};

pub(crate) struct Pool {
    nodes: Mutex<BTreeMap<Uuid, Arc<Node>>>,
    primary: Capacity,
}

pub(super) struct Node {
    pub sender: Sender,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    targets: Vec<Ipv4Addr>,
    last: Option<Instant>,
    last_turn: Option<Instant>,
    costs: Costs,
    capacity: u8,
    memory_seen: bool,
    active: u8,
    remote_active: u8,
    streams: u8,
    bytes: usize,
    pressure: u64,
    completed: u64,
    failed: u64,
    draining: bool,
}

impl State {
    fn fresh(&self) -> bool {
        self.last
            .is_some_and(|at| at.elapsed() < Duration::from_secs(6))
    }

    fn update(&mut self, snapshot: &Snapshot, latency: Duration, policy: &Control) {
        let measured = snapshot.measured();
        let targets = if measured { snapshot.targets() } else { &[] };
        self.observe(snapshot.load(), snapshot.pressure(), latency, policy);
        if self.targets != targets {
            self.targets = targets.to_vec();
            self.costs.targets(targets);
        }
        if !measured {
            // Keep the warm-up window for platforms without counters. Missing
            // CPU or RAM cannot grow it, win a tie or justify changing egress.
            self.capacity = self.capacity.min(2);
            self.pressure += 128;
        }
    }

    #[cfg(test)]
    fn refresh(&mut self, load: Load, latency: Duration, policy: &Control) {
        self.observe(load, Pressure::default(), latency, policy);
    }

    fn observe(&mut self, load: Load, pressure: Pressure, latency: Duration, policy: &Control) {
        if !self.fresh() {
            self.capacity = 0;
            self.targets.clear();
            self.costs = Default::default();
        }
        self.last = Some(Instant::now());
        self.remote_active = load.active;
        // Leave a reserve on the remote host as well. In-flight jobs already
        // consume memory and must not be counted against free memory twice.
        let memory_slots = match pressure.available_mib {
            Some(free) => {
                self.memory_seen = true;
                let spare = (usable_mib(free as usize) / TURN_MIB).min(usize::from(load.slots));
                load.active.saturating_add(spare as u8)
            }
            // A lost reading is not a return to legacy, unmeasured capacity.
            None if self.memory_seen => self.capacity,
            None => load.slots,
        };
        let max = policy.slots.min(load.slots).min(memory_slots);
        let lag = latency.as_nanos().div_ceil(1_000_000).min(500) as u64;
        self.costs.link_ms = lag;
        let severity = pressure.severity(&HostStats {
            cpu: Some(load.cpu),
            memory: Some(load.memory),
            ..HostStats::default()
        });
        self.capacity = if max == 0
            || !policy.enabled
            || policy.updating
            || self.draining
            || severity == Severity::Critical
            || lag >= 500
        {
            0
        } else if severity == Severity::Busy || lag > 150 {
            (self.capacity / 2).clamp(1, max)
        } else {
            self.capacity.saturating_add(2).min(max)
        };
        // Only internal link RTT, never a supplier's time to first token.
        let memory = load.memory.max(pressure.memory_pct.unwrap_or(0));
        self.pressure = u64::from(load.cpu)
            + u64::from(memory.saturating_sub(60)) * 2
            // Bytes per second without link speed are not utilization.
            + u64::from(pressure.network_pct.unwrap_or_default())
            + u64::from(pressure.io_stall_pct.unwrap_or_default())
            + lag * 2;
    }

    fn score(&self, bytes: usize) -> Option<u64> {
        // The two counters overlap. A cancelled local stream can still be
        // consuming a remote CPU slot until its blocking job finishes.
        let occupied = self.active.max(self.remote_active);
        // The memory check already budgets an expanded working set per
        // slot. Keep the wire allocation within that same measured width.
        if !self.fresh()
            || occupied >= self.capacity
            || bytes > BODY_LIMIT
            || self.bytes.checked_add(bytes)? > usize::from(self.capacity) * BODY_LIMIT
        {
            return None;
        }
        Some(
            self.pressure
                + (u64::from(occupied) * 128 + u64::from(self.streams) * 32)
                    / u64::from(self.capacity)
                + (self.bytes / 131_072) as u64,
        )
    }

    fn rank(&self, job: Job) -> Option<(u64, Option<Instant>)> {
        let pressure = self.score(job.reserved())?;
        let service = self.costs.estimate(job)?;
        let occupied = u64::from(self.active.max(self.remote_active));
        let backlog = service * occupied / u64::from(self.capacity);
        Some((pressure + service + backlog, self.last_turn))
    }
}

impl Node {
    pub fn new(sender: Sender) -> Self {
        Self {
            sender,
            state: Mutex::default(),
        }
    }

    pub fn metrics(&self, load: Load, latency: Duration) -> serde_json::Value {
        let s = self.state.lock().unwrap();
        serde_json::json!({"active":s.active,"capacity":s.capacity,"streams":s.streams,
            "cpu":load.cpu,"memory":load.memory,"network_bps":load.network_bps,
            "latency_ms":latency.as_millis() as u64,"completed":s.completed,"failed":s.failed})
    }

    pub fn idle(&self) -> bool {
        self.state.lock().unwrap().active == 0
    }

    pub fn drain(&self) {
        let mut s = self.state.lock().unwrap();
        s.draining = true;
        s.capacity = 0;
    }

    pub fn refresh(&self, snapshot: &Snapshot, latency: Duration, policy: &Control) {
        self.state.lock().unwrap().update(snapshot, latency, policy);
    }
}

pub(crate) struct Lease {
    node: Arc<Node>,
    job: Job,
    stream: bool,
    outcome: Outcome,
}

#[derive(Clone, Copy)]
enum Outcome {
    Cancelled,
    Completed,
    Fault(Job),
}

impl Lease {
    pub(super) fn verified(&self, elapsed: Duration) {
        self.observe(self.job, elapsed);
    }

    pub(super) fn verified_block(&self, bytes: usize, elapsed: Duration) {
        self.observe(Job::Encode(bytes), elapsed);
    }

    // A stream reserves a full block, but the next delta can be much smaller.
    pub(super) fn allows_block(&self, bytes: usize) -> bool {
        self.node
            .state
            .lock()
            .is_ok_and(|state| state.fresh() && state.costs.estimate(Job::Encode(bytes)).is_some())
    }

    fn observe(&self, job: Job, elapsed: Duration) {
        if let Ok(mut state) = self.node.state.lock() {
            state.costs.observe(job, elapsed);
        }
    }

    pub fn complete(mut self) {
        self.outcome = Outcome::Completed;
    }

    pub fn fault(mut self) {
        self.outcome = Outcome::Fault(self.job);
    }

    pub(super) fn fault_block(mut self, bytes: usize) {
        self.outcome = Outcome::Fault(Job::Encode(bytes));
    }

    pub(super) fn sender(&self) -> Sender {
        self.node.sender.clone()
    }

    pub(crate) async fn connect(
        &self,
        ip: Ipv4Addr,
    ) -> std::io::Result<hyper_util::rt::TokioIo<hyper::upgrade::Upgraded>> {
        if !matches!(self.job, Job::Connect(target) if target == ip) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let started = Instant::now();
        let mut sender = self.sender();
        let request = hyper::Request::builder()
            .method(hyper::Method::CONNECT)
            .uri(format!("{ip}:443"))
            .version(hyper::Version::HTTP_2)
            .body(axum::body::Body::empty())
            .map_err(std::io::Error::other)?;
        sender.ready().await.map_err(std::io::Error::other)?;
        let response = sender
            .send_request(request)
            .await
            .map_err(std::io::Error::other)?;
        if response.status() != hyper::StatusCode::OK {
            return Err(std::io::ErrorKind::NotConnected.into());
        }
        let link = hyper::upgrade::on(response)
            .await
            .map_err(std::io::Error::other)?;
        self.verified(started.elapsed());
        Ok(hyper_util::rt::TokioIo::new(link))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.node
            .state
            .lock()
            .unwrap()
            .release(self.job, self.stream, self.outcome);
    }
}

impl State {
    fn release(&mut self, job: Job, stream: bool, outcome: Outcome) {
        self.active -= 1;
        self.bytes -= job.reserved();
        self.streams -= u8::from(stream);
        match outcome {
            Outcome::Cancelled => (),
            Outcome::Completed => self.completed += 1,
            Outcome::Fault(failed) => {
                self.failed += 1;
                self.costs.failed(failed);
                if !matches!(failed, Job::Connect(_)) {
                    self.capacity = 0;
                }
            }
        }
    }
}

impl Pool {
    pub(super) fn new(primary: Capacity) -> Self {
        Self {
            nodes: Mutex::default(),
            primary,
        }
    }

    pub fn empty(&self) -> bool {
        self.nodes.lock().map_or(true, |pool| pool.is_empty())
    }

    pub(super) fn insert(&self, id: Uuid, node: &Arc<Node>) {
        self.nodes.lock().unwrap().insert(id, node.clone());
    }

    pub(super) fn remove(&self, id: Uuid, node: &Arc<Node>) {
        let mut nodes = self.nodes.lock().unwrap();
        if nodes.get(&id).is_some_and(|v| Arc::ptr_eq(v, node)) {
            nodes.remove(&id);
        }
    }

    pub(crate) fn https(&self, ip: Ipv4Addr) -> Option<Lease> {
        self.reserve(Job::Connect(ip), true)
    }

    pub(super) fn reserve(&self, job: Job, stream: bool) -> Option<Lease> {
        let pool = self.nodes.lock().ok()?;
        let (_, node) = pool
            .values()
            .filter_map(|node| {
                let state = node.state.lock().ok()?;
                Some((state.rank(job)?, node))
            })
            .min_by_key(|(score, ..)| *score)?;
        let mut state = node.state.lock().ok()?;
        let (score, _) = state.rank(job)?;
        // The direct client can reuse its TLS connection. Prefer that path
        // on ties and until a fresh sample demonstrates an advantage.
        if matches!(job, Job::Connect(_)) && score + 32 >= self.primary.local_score()? {
            return None;
        }
        state.active += 1;
        state.last_turn = Some(Instant::now());
        state.bytes += job.reserved();
        state.streams += u8::from(stream);
        Some(Lease {
            node: node.clone(),
            job,
            stream,
            outcome: Outcome::Cancelled,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn unknown_resource_samples_do_not_expand_the_window_or_move_egress() {
        let policy = Control {
            slots: 16,
            enabled: true,
            updating: false,
            update: None,
        };
        let snapshot = |cpu: Option<u8>, memory: Option<u8>| {
            Snapshot::Detailed(zenith_relay_worker::LoadReport {
                version: "1.0.0".into(),
                host: HostStats {
                    cpu,
                    memory,
                    ..Default::default()
                },
                pressure: None,
                https: vec![Ipv4Addr::new(1, 1, 1, 1)],
                slots: 16,
                active: 0,
            })
        };
        let mut s = State::default();
        for _ in 0..8 {
            s.update(&snapshot(None, Some(0)), Duration::ZERO, &policy);
        }
        assert_eq!(s.capacity, 2);
        assert!(s.targets.is_empty());
        let limited = s.score(1).unwrap();
        s.update(&snapshot(Some(0), Some(0)), Duration::ZERO, &policy);
        assert_eq!(s.capacity, 4);
        assert_eq!(s.targets.len(), 1);
        assert!(s.score(1).unwrap() < limited);
        s.update(&snapshot(Some(10), None), Duration::ZERO, &policy);
        assert_eq!(s.capacity, 2);
        assert!(s.targets.is_empty());
        s.update(&snapshot(None, Some(99)), Duration::ZERO, &policy);
        assert!(s.score(1).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn measured_body_cost_breaks_ties_only_for_the_matching_job_and_expires() {
        let idle = || State {
            last: Some(Instant::now()),
            capacity: 8,
            ..Default::default()
        };
        let mut a = idle();
        let mut b = idle();
        let encode = Job::Encode(65_536);
        for _ in 0..4 {
            a.costs.observe(encode, Duration::from_millis(100));
            b.costs.observe(encode, Duration::from_millis(10));
        }
        assert!(a.rank(encode) > b.rank(encode));
        let buffer = Job::Buffer(524_288);
        assert_eq!(a.rank(buffer), b.rank(buffer));
        let decode = Job::Decode(65_536);
        assert_eq!(a.rank(decode), b.rank(decode));
        let tiny = Job::Encode(4096);
        assert_eq!(a.rank(tiny), b.rank(tiny));
        b.last_turn = Some(Instant::now());
        assert!(a.rank(buffer) < b.rank(buffer));
        a.remote_active = 4;
        assert_eq!(a.rank(encode).unwrap().0 - a.score(1).unwrap(), 150);
        tokio::time::advance(Duration::from_secs(60)).await;
        assert_eq!(a.costs.estimate(encode), Some(1));
        assert!(a.rank(encode).is_none());
        let policy = Control {
            slots: 32,
            enabled: true,
            updating: false,
            update: None,
        };
        let load = Load {
            slots: 32,
            ..Default::default()
        };
        a.refresh(load, Duration::ZERO, &policy);
        assert_eq!(a.capacity, 2);
    }

    #[test]
    fn cancelling_a_client_frees_its_slot_without_ejecting_a_healthy_node() {
        let mut s = State {
            active: 2,
            capacity: 4,
            streams: 1,
            bytes: 2048,
            ..State::default()
        };
        s.release(Job::Buffer(1024), true, Outcome::Cancelled);
        assert_eq!((s.active, s.streams, s.bytes), (1, 0, 1024));
        assert_eq!((s.capacity, s.failed, s.completed), (4, 0, 0));
        let job = Job::Buffer(1024);
        s.release(job, false, Outcome::Fault(job));
        assert_eq!((s.capacity, s.failed, s.active), (0, 1, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn failed_stream_delta_releases_the_full_reservation_but_only_holds_its_own_band() {
        let reserved = Job::Encode(zenith_relay_worker::BLOCK);
        let delta = Job::Encode(4096);
        let mut state = State {
            last: Some(Instant::now()),
            capacity: 4,
            active: 1,
            streams: 1,
            bytes: reserved.reserved(),
            ..Default::default()
        };
        state.release(reserved, true, Outcome::Fault(delta));
        assert_eq!((state.active, state.bytes, state.streams), (0, 0, 0));
        assert!(state.rank(reserved).is_none());
        let policy = Control {
            slots: 4,
            enabled: true,
            updating: false,
            update: None,
        };
        let load = Load {
            slots: 4,
            ..Default::default()
        };
        tokio::time::advance(Duration::from_secs(2)).await;
        state.refresh(load, Duration::from_micros(1200), &policy);
        assert!(state.rank(reserved).is_some());
        assert!(state.rank(delta).is_none());
        assert_eq!(state.costs.estimate(Job::Decode(4096)), Some(2));
        tokio::time::advance(Duration::from_secs(4)).await;
        assert!(state.rank(delta).is_some());
    }

    #[test]
    fn remote_work_and_resource_stalls_are_independent_of_link_rtt() {
        let policy = Control {
            slots: 4,
            enabled: true,
            updating: false,
            update: None,
        };
        let mut s = State::default();
        let mut load = Load {
            slots: 4,
            active: 2,
            ..Load::default()
        };
        s.refresh(load, Duration::ZERO, &policy);
        assert!(s.score(1).is_none());
        load.active = 0;
        s.refresh(load, Duration::ZERO, &policy);
        assert_eq!(s.capacity, 4);
        let mut pressure = Pressure {
            network_pct: Some(96),
            ..Pressure::default()
        };
        s.observe(load, pressure, Duration::ZERO, &policy);
        assert_eq!(s.capacity, 2);
        pressure.io_stall_pct = Some(45);
        s.observe(load, pressure, Duration::ZERO, &policy);
        assert!(s.score(1).is_none());
        s.refresh(load, Duration::ZERO, &policy);
        assert_eq!(s.capacity, 2);
        let mut pressure = Pressure {
            available_mib: Some(160),
            ..Default::default()
        };
        s.observe(load, pressure, Duration::ZERO, &policy);
        assert_eq!(s.capacity, 1);
        pressure.available_mib = Some(100);
        s.observe(load, pressure, Duration::ZERO, &policy);
        assert_eq!(s.capacity, 0);
        s.refresh(load, Duration::ZERO, &policy);
        assert_eq!(s.capacity, 0);
        s.observe(
            Load { active: 2, ..load },
            pressure,
            Duration::ZERO,
            &policy,
        );
        assert_eq!(s.capacity, 2);
        assert!(s.score(1).is_none());
    }

    #[tokio::test]
    async fn manual_ceiling_only_lowers_capacity_and_auto_keeps_the_worker_limit() {
        let load = Load {
            slots: 4,
            ..Load::default()
        };
        let mut s = State::default();
        let mut policy = Control {
            slots: 32,
            enabled: true,
            updating: false,
            update: None,
        };
        for ceiling in [2, 4, 4] {
            s.refresh(load, Duration::ZERO, &policy);
            assert_eq!(s.capacity, ceiling);
        }
        s.active = 3;
        policy.slots = 1;
        s.refresh(load, Duration::ZERO, &policy);
        assert_eq!((s.capacity, s.active), (1, 3));
        assert!(s.score(1).is_none());
        policy.slots = 32;
        s.refresh(load, Duration::ZERO, &policy);
        assert!(s.score(1).is_none());
        s.refresh(load, Duration::ZERO, &policy);
        let quiet = s.score(1).unwrap();
        let traffic = Load {
            network_bps: 100_000_000,
            ..load
        };
        s.refresh(traffic, Duration::ZERO, &policy);
        assert_eq!(s.score(1).unwrap(), quiet);
        let measured = Pressure {
            network_pct: Some(70),
            ..Default::default()
        };
        s.observe(traffic, measured, Duration::ZERO, &policy);
        assert_eq!(s.score(1).unwrap(), quiet + 70);
        assert_eq!(s.capacity, 4);
    }

    #[test]
    fn large_uploads_follow_measured_slots_instead_of_a_fixed_byte_cutoff() {
        let policy = Control {
            slots: 16,
            enabled: true,
            updating: false,
            update: None,
        };
        let load = Load {
            slots: 16,
            ..Load::default()
        };
        let mut s = State::default();
        let memory = |free| Pressure {
            available_mib: Some(free),
            ..Default::default()
        };
        for _ in 0..8 {
            s.observe(load, memory(4096), Duration::ZERO, &policy);
        }
        s.active = 8;
        s.bytes = 8 * BODY_LIMIT;
        assert!(s.score(BODY_LIMIT).is_some());
        assert!(s.score(BODY_LIMIT + 1).is_none());
        s.observe(
            load,
            memory(128 + 8 * TURN_MIB as u64),
            Duration::ZERO,
            &policy,
        );
        assert!(s.score(1).is_none());
        assert_eq!(s.active, 8);
        s.release(Job::Buffer(BODY_LIMIT), false, Outcome::Completed);
        assert!(s.score(BODY_LIMIT).is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn slow_start_adaptive_capacity_stale_and_drain() {
        let mut s = State::default();
        let mut policy = Control {
            slots: 6,
            enabled: true,
            updating: false,
            update: None,
        };
        let mut load = Load {
            slots: 10,
            ..Load::default()
        };
        assert!(s.score(1).is_none());
        for capacity in [2, 4, 6, 6] {
            s.refresh(load, Duration::ZERO, &policy);
            assert_eq!(s.capacity, capacity);
        }
        load.cpu = 88;
        s.refresh(load, Duration::ZERO, &policy);
        assert_eq!(s.capacity, 3);
        s.active = 3;
        assert!(s.score(1).is_none());
        s.active = 0;
        assert!(s.score(1).is_some());
        assert!(s.score(usize::MAX).is_none());
        tokio::time::advance(Duration::from_secs(7)).await;
        assert!(s.score(1).is_none());
        policy.enabled = false;
        s.refresh(load, Duration::ZERO, &policy);
        assert!(s.score(1).is_none());
        policy.enabled = true;
        s.draining = true;
        s.refresh(load, Duration::ZERO, &policy);
        assert!(s.score(1).is_none());
    }
}
