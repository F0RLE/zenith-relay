//! Per-process path observations. Cross-process admission is a database
//! decision on the same immutable vault route, never a local semaphore.
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU16, Ordering},
    },
    time::Duration,
};
use tokio::time::Instant;

const INITIAL: u16 = 4;
const TTL: Duration = Duration::from_secs(300);
const MAX_PATHS: usize = 256;
const RATE_TTL: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct Monitor(Mutex<HashMap<[u8; 32], Group>>);

type Destination = (Arc<str>, Option<std::net::Ipv4Addr>);

struct Group {
    paths: HashMap<Destination, Path>,
    shared: u16,
    ceiling: u16,
    up: Option<Rate>,
    down: Option<Rate>,
}

struct Rate {
    seen: Instant,
    bps: u64,
}

impl Group {
    fn new(ceiling: u16) -> Self {
        Self {
            paths: HashMap::new(),
            shared: INITIAL.min(ceiling),
            ceiling,
            up: None,
            down: None,
        }
    }

    fn latest(&self) -> Option<&Path> {
        self.paths
            .values()
            .filter(|p| p.last.elapsed() < TTL)
            .max_by_key(|p| p.last)
    }

    fn shared_limit(&self) -> u16 {
        let mut affected = self
            .paths
            .values()
            .filter(|p| p.last.elapsed() < TTL)
            .filter_map(Path::rate_limit);
        match (affected.next(), affected.min()) {
            (Some(a), Some(b)) => self.shared.min(a.min(b)),
            _ => self.shared,
        }
    }

    fn observe(&mut self, dest: &Destination, m: Measurement, occupied: u16) {
        let path = self
            .paths
            .entry(dest.clone())
            .or_insert_with(|| Path::new(self.ceiling));
        let Some(healthy) = path.observe(m, occupied, self.shared, self.ceiling) else {
            return;
        };
        let limit = path.limit;
        // A single slow destination must not throttle unrelated suppliers.
        let mut congested = self.paths.values().filter(|p| p.congested).map(|p| p.limit);
        if let (Some(a), Some(b)) = (congested.next(), congested.min()) {
            self.shared = self.shared.min(a.min(b));
        } else if healthy && self.shared < limit {
            self.shared += 1;
        }
    }
}

impl Monitor {
    pub(crate) fn summary(&self) -> serde_json::Value {
        let Ok(groups) = self.0.lock() else {
            return serde_json::json!({});
        };
        let rate = |r: &Option<Rate>| r.as_ref().filter(|r| r.seen.elapsed() < TTL).map(|r| r.bps);
        let mut result = serde_json::Map::new();
        for (tag, group) in groups.iter() {
            let Some(p) = group.latest() else { continue };
            let mut sample = serde_json::json!({
                "connect_ms":p.connect.last, "tunnel_ms":p.tunnel.last, "tls_ms":p.tls_ms,
                "up_bps":rate(&group.up), "down_bps":rate(&group.down), "capacity":group.shared_limit(),
            });
            sample.as_object_mut().unwrap().retain(|_, n| !n.is_null());
            result.insert(hex::encode(tag), sample);
        }
        result.into()
    }
}

#[derive(Clone)]
pub(crate) struct Route {
    pub tag: [u8; 32],
    pub pin: Option<std::net::Ipv4Addr>,
    dest: Destination,
    ceiling: u16,
    monitor: Arc<Monitor>,
    occupied: Arc<AtomicU16>,
}

struct Path {
    last: Instant,
    limit: u16,
    connect: Latency,
    tunnel: Latency,
    bandwidth: [Bandwidth; 2],
    samples: u8,
    bad: u8,
    demand: bool,
    congested: bool,
    tls_ms: Option<u64>,
}

// A slow generation isn't a bandwidth sample. Only the first sustained
// transfer per direction on a connection gets a vote. Compare estimated
// aggregate throughput, not each stream's fair share of the same link.
#[derive(Default)]
struct Bandwidth {
    seen: Option<Instant>,
    window: [u64; 4],
    filled: usize,
    baseline: u64,
    limit: Option<u16>,
}

impl Bandwidth {
    fn current(&self) -> Option<u16> {
        self.seen.filter(|t| t.elapsed() < RATE_TTL)?;
        self.limit
    }

    fn observe(&mut self, rate: u64, occupied: u16, capacity: u16) {
        if occupied == 0 || rate == 0 {
            return;
        }
        if self.seen.is_some_and(|t| t.elapsed() >= RATE_TTL) {
            *self = Self::default();
        }
        let limit = self.limit.unwrap_or(capacity).min(capacity);
        let busy = occupied >= 2 && occupied >= limit.saturating_mul(3).div_ceil(4);
        if self.baseline != 0 && !busy && self.limit.is_none() {
            return;
        }
        let aggregate = rate.saturating_mul(u64::from(occupied.min(128)));
        // Single-stream recovery can lift a cap. A slow idle stream must
        // neither reduce capacity nor keep an old congestion signal alive.
        if self.baseline != 0 && !busy && aggregate < self.baseline / 2 {
            return;
        }
        self.seen = Some(Instant::now());
        self.window[self.filled] = aggregate;
        self.filled += 1;
        if self.filled < self.window.len() {
            return;
        }
        self.filled = 0;
        self.window.sort_unstable();
        if self.baseline == 0 {
            self.baseline = self.window[1];
        } else if self.window[2] < self.baseline / 3 {
            self.limit = Some(limit.div_ceil(2));
        } else if self.window[1] >= self.baseline / 2 {
            self.baseline = (self.baseline * 7 + self.window[1].min(self.baseline * 2)) / 8;
            self.limit = self.limit.and_then(|n| (n + 1 < capacity).then_some(n + 1));
        }
    }
}

#[derive(Default)]
struct Latency {
    last: Option<u64>,
    warm: u8,
    baseline: u64,
}

impl Latency {
    // Connecting to the proxy and opening a tunnel to a destination have
    // different normal latencies. Neither includes supplier response time.
    fn observe(&mut self, value: Option<Duration>) -> Option<bool> {
        self.last = value.map(ms);
        let value = self.last?;
        if self.warm < 4 {
            self.baseline =
                (self.baseline * u64::from(self.warm) + value) / (u64::from(self.warm) + 1);
            self.warm += 1;
            return None;
        }
        let slow = value > self.baseline * 3 + 50;
        if !slow {
            self.baseline = (self.baseline * 15 + value) / 16;
        }
        Some(slow)
    }
}

#[derive(Default, Clone, Copy)]
pub(super) struct Measurement {
    pub connect: Option<Duration>,
    pub tunnel: Option<Duration>,
    pub tls: Option<Duration>,
    pub failed: bool,
}

fn ms(value: Duration) -> u64 {
    value.as_millis().min(60_000) as u64
}

impl Path {
    fn new(ceiling: u16) -> Self {
        Self {
            last: Instant::now(),
            limit: INITIAL.min(ceiling),
            connect: Latency::default(),
            tunnel: Latency::default(),
            bandwidth: Default::default(),
            samples: 0,
            bad: 0,
            demand: false,
            congested: false,
            tls_ms: None,
        }
    }

    fn rate_limit(&self) -> Option<u16> {
        self.bandwidth.iter().filter_map(Bandwidth::current).min()
    }

    fn observe(
        &mut self,
        m: Measurement,
        occupied: u16,
        shared: u16,
        ceiling: u16,
    ) -> Option<bool> {
        self.last = Instant::now();
        let connect = self.connect.observe(m.connect);
        let tunnel = self.tunnel.observe(m.tunnel);
        self.tls_ms = m.tls.map(ms);
        if connect.is_none() && tunnel.is_none() && !m.failed {
            return None;
        }
        let overloaded = connect == Some(true) || tunnel == Some(true) || m.failed;
        self.samples += 1;
        self.demand |= occupied >= self.limit.min(shared).saturating_mul(3).div_ceil(4);
        self.bad += u8::from(overloaded);
        if self.samples < 4 {
            return None;
        }
        let healthy = self.bad == 0;
        if self.bad >= 3 && self.demand {
            self.limit = self.limit.div_ceil(2);
            self.congested = true;
        } else if healthy {
            if self.demand || self.limit < INITIAL {
                self.limit = (self.limit + 1).min(ceiling);
            }
            self.congested = false;
        }
        self.samples = 0;
        self.bad = 0;
        self.demand = false;
        Some(healthy)
    }
}

impl Route {
    pub(super) fn new(
        tag: [u8; 32],
        dest: Destination,
        ceiling: Option<u16>,
        monitor: Arc<Monitor>,
    ) -> Self {
        Self {
            tag,
            dest,
            pin: None,
            ceiling: ceiling.unwrap_or(128),
            monitor,
            occupied: Arc::default(),
        }
    }

    pub(crate) fn claimed(&self, occupied: u16) {
        self.occupied.store(occupied, Ordering::Relaxed);
    }

    pub(super) fn bind(&mut self, monitor: Arc<Monitor>) {
        self.monitor = monitor;
    }

    pub(super) fn record(&self, m: Measurement) {
        self.observe(m, self.occupancy());
    }

    pub(super) fn occupancy(&self) -> u16 {
        self.occupied.load(Ordering::Relaxed)
    }

    pub(crate) fn limits(&self) -> (u16, u16) {
        let Ok(groups) = self.monitor.0.lock() else {
            return (1, 1);
        };
        let initial = INITIAL.min(self.ceiling);
        let Some(group) = groups.get(&self.tag).filter(|g| g.latest().is_some()) else {
            return (initial, initial);
        };
        let limit = group
            .paths
            .get(&self.dest)
            .filter(|p| p.last.elapsed() < TTL)
            .map_or(initial, |p| p.limit.min(p.rate_limit().unwrap_or(p.limit)));
        (
            group.shared_limit().min(self.ceiling),
            limit.min(self.ceiling),
        )
    }

    pub(super) fn observe(&self, m: Measurement, occupied: u16) {
        if m.connect.is_none() && !m.failed {
            return;
        }
        let Ok(mut groups) = self.monitor.0.lock() else {
            return;
        };
        let mut count = 0;
        groups.retain(|_, g| {
            g.paths.retain(|_, p| p.last.elapsed() < TTL);
            count += g.paths.len();
            !g.paths.is_empty()
        });
        if count >= MAX_PATHS
            && !groups
                .get(&self.tag)
                .is_some_and(|g| g.paths.contains_key(&self.dest))
        {
            return;
        }
        groups
            .entry(self.tag)
            .or_insert_with(|| Group::new(self.ceiling))
            .observe(&self.dest, m, occupied);
    }

    pub(super) fn rate(&self, upload: bool, bps: u64, occupied: u16) {
        if let Ok(mut groups) = self.monitor.0.lock()
            && let Some(g) = groups.get_mut(&self.tag)
            && let Some(path) = g
                .paths
                .get_mut(&self.dest)
                .filter(|p| p.last.elapsed() < TTL)
        {
            let rate = if upload { &mut g.up } else { &mut g.down };
            let bps = bps.min(999_999_999_999_999);
            path.bandwidth[usize::from(upload)].observe(bps, occupied, path.limit.min(g.shared));
            let bps = rate
                .as_ref()
                .filter(|r| r.seen.elapsed() < TTL)
                .map_or(bps, |old| (old.bps * 3 + bps) / 4);
            *rate = Some(Rate {
                seen: Instant::now(),
                bps,
            });
        }
    }
}

#[derive(Default)]
pub(super) struct Transfer {
    first: Option<Instant>,
    last: Option<Instant>,
    bytes: u64,
}

impl Transfer {
    pub fn push(&mut self, n: usize) -> Option<u64> {
        let now = Instant::now();
        if self
            .last
            .is_none_or(|t| now.duration_since(t) > Duration::from_millis(100))
        {
            self.first = Some(now);
            self.bytes = 0;
        } else {
            self.bytes = self.bytes.saturating_add(n as u64);
        }
        self.last = Some(now);
        let us = now.duration_since(self.first?).as_micros() as u64;
        if self.bytes < 256 * 1024 || us < 10_000 {
            return None;
        }
        let bps = self.bytes.saturating_mul(8_000_000) / us;
        self.first = Some(now);
        self.bytes = 0;
        Some(bps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sluggish_tunnel_limits_just_its_destination_while_slow_supplier_tls_does_not() {
        let monitor = Arc::new(Monitor::default());
        let route = |host: &str| Route::new([1; 32], (host.into(), None), None, monitor.clone());
        let a = route("https://a.example/v1");
        let b = route("https://b.example/v1");
        for n in 0..8 {
            let sample = Measurement {
                connect: Some(Duration::from_millis(15)),
                tunnel: Some(Duration::from_millis(30)),
                tls: Some(Duration::from_millis(if n < 4 { 10 } else { 3000 })),
                failed: false,
            };
            b.observe(sample, 1);
            let tunnel = Some(Duration::from_millis(if n < 4 { 30 } else { 400 }));
            a.observe(Measurement { tunnel, ..sample }, 4);
        }
        assert_eq!(a.limits(), (4, 2));
        assert_eq!(b.limits(), (4, 4));
    }

    #[tokio::test(start_paused = true)]
    async fn identical_targets_share_a_window_but_not_a_vote_and_rates_expire_separately() {
        let monitor = Arc::new(Monitor::default());
        let route = |tag, limit| {
            Route::new(
                [tag; 32],
                ("https://test.invalid/v1".into(), None),
                limit,
                monitor.clone(),
            )
        };
        let a = route(7, None);
        let sibling = route(7, None);
        let other = route(8, Some(2));
        let good = Measurement {
            connect: Some(Duration::from_millis(5)),
            ..Measurement::default()
        };
        let failed = Measurement {
            failed: true,
            ..Measurement::default()
        };
        for _ in 0..12 {
            a.observe(good, 6);
        }
        assert_eq!(sibling.limits(), (6, 6));
        for _ in 0..4 {
            sibling.observe(failed, 6);
            other.observe(failed, 2);
        }
        assert_eq!(a.limits(), (6, 3));
        assert_eq!(other.limits(), (2, 1));
        a.rate(true, 8_000_000, 1);
        let key = hex::encode(a.tag);
        assert_eq!(monitor.summary()[&key]["up_bps"], 8_000_000);
        tokio::time::advance(TTL / 2).await;
        a.observe(good, 1);
        tokio::time::advance(TTL / 2).await;
        assert_eq!(monitor.summary()[&key]["capacity"], 6);
        assert!(monitor.summary()[&key].get("up_bps").is_none());
        assert_eq!(other.limits(), (2, 2));
    }

    #[tokio::test(start_paused = true)]
    async fn throughput_needs_contention_and_independent_destinations_and_recovers() {
        let monitor = Arc::new(Monitor::default());
        let route = |dest: &str| Route::new([9; 32], (dest.into(), None), None, monitor.clone());
        let a = route("a");
        let b = route("b");
        let window = |r: &Route, bps, occupied| {
            for _ in 0..4 {
                r.rate(true, bps, occupied);
            }
        };
        for r in [&a, &b] {
            r.observe(
                Measurement {
                    connect: Some(Duration::from_millis(10)),
                    ..Default::default()
                },
                1,
            );
            window(r, 40_000_000, 1);
            window(r, 10_000_000, 4); // fair sharing
            window(r, 1_000_000, 1); // no demand
            assert_eq!(r.limits(), (4, 4));
        }
        window(&a, 1_000_000, 4);
        assert_eq!(a.limits(), (4, 2));
        assert_eq!(b.limits(), (4, 4));
        window(&b, 1_000_000, 4);
        assert_eq!(a.limits(), (2, 2));
        window(&a, 20_000_000, 2);
        assert_eq!(a.limits(), (2, 3));
        tokio::time::advance(RATE_TTL / 2).await;
        window(&b, 1_000_000, 1);
        tokio::time::advance(RATE_TTL / 2).await;
        assert_eq!(a.limits(), (4, 4));
        assert_eq!(b.limits(), (4, 4));
    }

    #[tokio::test(start_paused = true)]
    async fn warmup_local_and_shared_pressure_gradual_recovery_and_expiry() {
        let monitor = Arc::new(Monitor::default());
        let route = |n| {
            Route::new(
                [7; 32],
                (format!("route-{n}").into(), None),
                None,
                monitor.clone(),
            )
        };
        let a = route(1);
        let b = route(2);
        let window = |r: &Route, latency| {
            for _ in 0..4 {
                r.observe(
                    Measurement {
                        connect: Some(Duration::from_millis(latency)),
                        tls: Some(Duration::from_secs(3)),
                        ..Measurement::default()
                    },
                    4,
                );
            }
        };
        window(&a, 10);
        window(&b, 20);
        for _ in 0..12 {
            a.observe(Measurement::default(), 4);
        }
        assert_eq!(a.limits(), (4, 4));
        window(&a, 300);
        assert_eq!(a.limits(), (4, 2));
        assert_eq!(b.limits(), (4, 4));
        window(&b, 300);
        assert_eq!(b.limits(), (2, 2));
        window(&a, 10);
        assert_eq!(a.limits().1, 3);
        tokio::time::advance(TTL).await;
        assert_eq!(a.limits(), (4, 4));
    }

    #[tokio::test(start_paused = true)]
    async fn only_large_continuous_transfers_estimate_a_rate() {
        let mut t = Transfer::default();
        for _ in 0..3 {
            tokio::time::advance(Duration::from_millis(110)).await;
            assert_eq!(t.push(300_000), None);
        }
        tokio::time::advance(Duration::from_millis(50)).await;
        assert_eq!(t.push(300_000), Some(48_000_000));
    }
}
