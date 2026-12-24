//! Admission counts turns, including queued work. It never grants dispatch
//! authority and never revokes an already admitted request.
use super::{
    Capacity, TURN_MIB,
    storage::{Storage, Volumes},
    usable_mib,
};
use crate::{
    config::TextRequestLimits,
    inference::{Store, dispatch_queue::Budget, images},
};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::time::Instant;
use zenith_relay_worker::{HostStats, Pressure, Sampler, Severity};

const PERIOD: Duration = Duration::from_secs(2);
const STALE: Duration = Duration::from_secs(8);

#[derive(Default)]
struct Sample {
    started: Option<Instant>,
    host: HostStats,
    pressure: Pressure,
    storage: Option<Storage>,
    storage_required: bool,
    db_full: bool,
    db_samples: (u64, u64),
    waiting: usize,
    retained_pct: usize,
}

pub(super) struct Window {
    pub(super) limits: TextRequestLimits,
    available_mib: Option<usize>,
    memory_lost: bool,
    peak_input: usize,
    input_mib: usize,
    current: usize,
    credit: usize,
    initial: usize,
    last: Option<Instant>,
    previous_sql: (u64, u64),
    pool_was_full: bool,
    busy: u8,
    healthy: u8,
    host_score: u64,
    disk: Option<Storage>,
    storage_required: bool,
    disk_unavailable: bool,
    measured_pct: Option<u8>,
    pub(super) peak: usize,
    pub(super) saturated: bool,
}

impl Window {
    pub(super) fn new(initial: usize) -> Self {
        Self {
            limits: TextRequestLimits::default(),
            available_mib: None,
            memory_lost: false,
            peak_input: 0,
            input_mib: 0,
            current: initial,
            credit: 0,
            initial,
            last: None,
            previous_sql: (0, 0),
            pool_was_full: false,
            busy: 0,
            healthy: 0,
            host_score: 0,
            disk: None,
            storage_required: false,
            disk_unavailable: false,
            measured_pct: None,
            peak: 0,
            saturated: false,
        }
    }

    pub(super) fn observe_input(&mut self, bytes: usize) {
        self.peak_input = self.peak_input.max(bytes);
    }

    pub(super) fn workspace_limit(&self) -> usize {
        // On a wider window keep a slot for a new principal. Don't turn a
        // two-slot deployment into a serial server.
        let limit = self.limit();
        limit.saturating_sub(usize::from(limit > 2))
    }

    pub(super) fn auth_limit(&self) -> usize {
        self.limit()
            .min(self.limits.max_requests_per_second.unwrap_or(usize::MAX))
    }

    pub(super) fn image_limit(&self) -> usize {
        const IMAGE_MIB: usize = images::wire::WORKING_BYTES.div_ceil(1 << 20);
        // The common window already accounts for a normal turn. Only lend
        // additional RAM to image decoding after protecting the other slots.
        let Some(free) = self.available_mib else {
            return 1;
        };
        let room = usable_mib(free);
        let other = self.limit() * self.turn_mib();
        let extra = IMAGE_MIB.saturating_sub(self.turn_mib()).max(1);
        let images = (room.saturating_sub(other) / extra).max(usize::from(room >= IMAGE_MIB));
        if self.stale() || self.memory_lost {
            images.min(1)
        } else {
            images
        }
    }

    fn turn_mib(&self) -> usize {
        TURN_MIB + 4 * self.input_mib
    }

    pub(super) fn sockets(&self) -> usize {
        if self.limit() == 0 {
            return 0;
        }
        // At most 1/16 of free memory for idle transport state (256 KiB
        // per socket); bridge history has its own independent byte budget.
        let target = self
            .available_mib
            .map_or(self.initial, |m| (usable_mib(m) / 4).max(1));
        let target = if self.restricted() {
            target.min(self.limit() * 8)
        } else {
            target
        };
        let target = if self.stale() || self.memory_lost {
            target.min(self.initial)
        } else {
            target
        };
        target.min(
            self.limits
                .max_websocket_connections
                .unwrap_or(crate::config::WebSocketLimits::MAX),
        )
    }

    pub(super) fn queue(&self) -> Budget {
        Budget::for_window(self.limits, self.limit(), self.available_mib)
    }

    pub(super) fn history_bytes(&self, socket_ceiling: usize) -> usize {
        let slots = self.limit().min(self.sockets()).min(socket_ceiling);
        Budget::input_bytes(slots, self.available_mib, None)
    }

    fn stale(&self) -> bool {
        self.last.is_some_and(|t| t.elapsed() > STALE)
    }

    pub(super) fn measured_pct(&self) -> Option<u8> {
        self.measured_pct.filter(|_| !self.stale())
    }

    pub(super) fn limit(&self) -> usize {
        if !self.stale() {
            self.current
        } else if self.storage_required {
            0
        } else {
            self.current.min(self.initial)
        }
    }

    pub(super) fn queue_credit(&self) -> usize {
        if self.stale() { 0 } else { self.credit }
    }

    pub(super) fn restricted(&self) -> bool {
        self.busy > 0 || self.stale() || self.memory_lost || self.current < self.initial
    }

    fn storage_pressure(&self) -> Severity {
        if self.disk_unavailable {
            return Severity::Critical;
        }
        self.disk.map_or(Severity::Normal, Storage::severity)
    }

    pub(super) fn pause_optional(&self) -> bool {
        self.last.is_none()
            || self.disk_unavailable
            || (self.storage_required && self.stale())
            || self
                .disk
                .is_some_and(|disk| disk.used_pct >= 80 || disk.free_mib < 256)
    }

    fn observe_storage(&mut self, reading: Option<Storage>, required: bool) {
        self.storage_required = required;
        let unavailable = required && reading.is_none();
        if unavailable && !self.disk_unavailable {
            eprintln!("relay-hosted: monitored storage unavailable; new turns paused");
        }
        self.disk_unavailable = unavailable;
        self.measured_pct = reading.map(|disk| disk.used_pct);
        // A failed stat is not evidence of recovery. Retain the last
        // restriction, but never report the old reading as a fresh gauge.
        if let Some(disk) = reading {
            let previous = self.disk.replace(disk);
            if disk.used_pct >= 70 && previous.is_none_or(|d| d.used_pct < 70) {
                eprintln!("relay-hosted: monitored filesystem at least 70% occupied");
            }
        }
    }

    fn update(&mut self, sample: Sample, active: usize, ceiling: usize) {
        if self.last.is_none()
            && sample.host.cores > 0
            && let Some(free) = sample.pressure.available_mib
        {
            // On first poll CPU utilization has no delta yet. Start between
            // CPU parallelism and the RAM bound for I/O-heavy streams, not
            // at either extreme. Subsequent growth requires observed demand.
            let slots = (usable_mib(free as usize) / self.turn_mib()).max(1);
            let cores = (sample.host.cores as usize).min(slots);
            self.initial = cores.saturating_mul(slots).isqrt().min(ceiling);
            self.current = self.initial;
        }
        let old = self.limit();
        if self.stale() {
            self.healthy = 0;
        }
        self.observe_storage(sample.storage, sample.storage_required);
        let (total, slow) = sample.db_samples;
        let count = total.saturating_sub(self.previous_sql.0);
        let delayed = slow.saturating_sub(self.previous_sql.1);
        self.previous_sql = (total, slow);
        let demand = self.saturated || self.peak.max(active) * 4 >= old * 3;
        self.peak = active;
        self.saturated = false;
        // A delayed filesystem call must not renew the sample on return.
        self.last = Some(sample.started.unwrap_or_else(Instant::now));

        let pressure = sample.pressure;
        let memory = pressure.memory_pct.max(sample.host.memory);
        self.host_score = u64::from(sample.host.cpu.unwrap_or_default())
            + u64::from(memory.unwrap_or_default().saturating_sub(60)) * 2
            + u64::from(pressure.network_pct.unwrap_or_default())
            + u64::from(pressure.io_stall_pct.unwrap_or_default());
        let mut severity = pressure.severity(&sample.host).max(self.storage_pressure());
        // A checkout can occupy the last connection for a few milliseconds.
        // Don't revoke every parked turn's allowance on a single such sample
        // while SQL is making progress. No progress or slow SQL still acts
        // immediately, as does a pool full on consecutive observations.
        let pool_pressure = sample.db_full && (self.pool_was_full || count == 0);
        self.pool_was_full = sample.db_full;
        let slow_sql =
            (count >= 8 || sample.db_full) && delayed > 0 && delayed >= count.div_ceil(4);
        if pool_pressure || slow_sql || sample.retained_pct >= 85 {
            severity = severity.max(Severity::Busy);
        }

        // Leave room for the raw, expanded and normalized request as well
        // as stream state. Unknown headroom cannot authorize extra slots.
        let memory = pressure.available_mib.map(|m| m as usize);
        // Loss of a counter must not grant more memory to queued bodies,
        // image decoders or idle sockets than the last real sample did.
        self.memory_lost = memory.is_none() && self.available_mib.is_some();
        self.available_mib = memory.or(self.available_mib);
        // Retain a decaying high-water mark, not the prompt or its model.
        // A burst of large requests costs extra copies even after decoding.
        self.input_mib = self
            .input_mib
            .saturating_sub(1)
            .max(self.peak_input.div_ceil(1 << 20));
        self.peak_input = 0;
        let headroom = match memory {
            Some(free) => active
                .saturating_add(usable_mib(free) / self.turn_mib())
                .max(1),
            // Never reopen a measured stop or expand on a failed sample.
            None if self.memory_lost => old.min(self.initial),
            // On systems without a RAM counter, allow recovery only to
            // the conservative pool-sized baseline, without queue credit.
            None => self.initial,
        };
        let cap = ceiling.min(headroom);
        let cap = if sample.host.cpu.is_some() {
            cap
        } else {
            cap.min(self.initial)
        };
        let queued = sample.waiting > 0 && sample.waiting * 2 >= active;
        if severity == Severity::Normal {
            self.busy = 0;
            self.healthy = if self.memory_lost {
                0
            } else {
                self.healthy.saturating_add(1)
            };
        } else {
            self.busy = self.busy.saturating_add(1);
            self.healthy = 0;
        }
        self.current = if severity == Severity::Critical {
            0
        } else if self.busy >= 2 {
            // Do not reopen a critical stop until pressure subsides.
            old.div_ceil(2).min(cap)
        } else if self.healthy >= 2
            && !sample.db_full
            && (old < self.initial || (demand && !queued))
        {
            let step = old.div_ceil(8).max(2);
            let target = if demand && !queued {
                cap
            } else {
                self.initial.min(cap)
            };
            (old + step).min(target)
        } else {
            old.min(cap)
        };
        // Extra admission is for bounded queue entries only. Reserve room
        // for the full running window before lending any memory to waiters.
        self.credit = if severity == Severity::Normal && pressure.available_mib.is_some() {
            headroom
                .saturating_sub(self.current)
                .min(ceiling.saturating_sub(self.current))
                .min(self.current * 2)
                .min(self.queue().requests)
        } else {
            0
        };
    }
}

impl Capacity {
    #[cfg(test)]
    pub(in crate::inference) fn sample_cpu(&self, cpu: u8) {
        let sample = Sample {
            host: HostStats {
                cpu: Some(cpu),
                ..HostStats::default()
            },
            ..Sample::default()
        };
        self.active
            .lock()
            .unwrap()
            .window
            .update(sample, 0, self.per_worker);
    }

    pub(in crate::inference) fn local_score(&self) -> Option<u64> {
        let state = self.active.lock().ok()?;
        if state.window.last.is_none() || state.window.stale() {
            return None;
        }
        let fraction = (state.working() * 128 + state.waiting * 32) / state.window.limit().max(1);
        Some(state.window.host_score + fraction as u64)
    }

    pub(in crate::inference) async fn monitor(
        &self,
        store: &Arc<Store>,
        root: &Path,
        #[cfg(feature = "storage-fixture-tests")] fixture_disk: Option<
            tokio::sync::watch::Receiver<Storage>,
        >,
    ) -> Result<(), &'static str> {
        let mut volumes = Volumes::new(root)?;
        #[cfg(feature = "storage-fixture-tests")]
        if fixture_disk.is_some() && volumes.required() {
            return Err("fixture disk cannot replace explicit storage watches");
        }
        let (first, ready) = tokio::sync::oneshot::channel();
        let active = Arc::downgrade(&self.active);
        let available = self.available.clone();
        let store = Arc::downgrade(store);
        let ceiling = self.per_worker;
        tokio::spawn(async move {
            let mut first = Some(first);
            let mut sampler = Sampler::default();
            let instance = uuid::Uuid::new_v4();
            let mut next_report = Instant::now();
            loop {
                if active.strong_count() == 0 || store.strong_count() == 0 {
                    break;
                }
                let started = Instant::now();
                let Ok((next, paths, mut sample)) = tokio::task::spawn_blocking(move || {
                    let sample = Sample {
                        started: Some(started),
                        host: sampler.sample(),
                        pressure: sampler.pressure(),
                        storage: volumes.sample(),
                        storage_required: volumes.required(),
                        ..Sample::default()
                    };
                    (sampler, volumes, sample)
                })
                .await
                else {
                    break;
                };
                sampler = next;
                volumes = paths;
                #[cfg(feature = "storage-fixture-tests")]
                if let Some(disk) = &fixture_disk {
                    sample.storage = sample.storage.map(|real| real.for_fixture(*disk.borrow()));
                }
                {
                    let (Some(store), Some(active)) = (store.upgrade(), active.upgrade()) else {
                        break;
                    };
                    let pool = &store.db.pool;
                    sample.db_full =
                        pool.size() >= pool.options().get_max_connections() && pool.num_idle() == 0;
                    sample.db_samples = store.metrics.database_samples();
                    let Some((_, pct)) = store.dispatch_queue.retained() else {
                        break;
                    };
                    sample.retained_pct = pct;
                    let free_mib = sample.storage.map(|disk| disk.free_mib as i64);
                    let full = sample.db_full;
                    let (occupied, waiting, capacity, budget) = {
                        let Ok(mut state) = active.lock() else { break };
                        // A turn getting a fresh quote is still registered in
                        // the queue but already owns a working slot.
                        sample.waiting = state.waiting;
                        let occupied = state.working();
                        state.window.update(sample, occupied, ceiling);
                        if state.resuming > 0 && occupied < state.window.limit() {
                            available.notify_one();
                        }
                        (
                            occupied,
                            state.waiting,
                            state.window.limit(),
                            state.window.queue(),
                        )
                    };
                    store.dispatch_queue.resize(budget);
                    // Never queue a telemetry write behind a user operation.
                    if !full
                        && Instant::now() >= next_report
                        && let Some(_slot) = store.db.try_slot()
                        && let Some(mut conn) = pool.try_acquire()
                    {
                        next_report = Instant::now() + PERIOD * 2;
                        let report =
                            sqlx::query("SELECT relay_hosted.executor_pulse($1,$2,$3,$4,$5,$6,$7)")
                                .bind(&store.origin)
                                .bind(instance)
                                .bind(occupied as i32)
                                .bind(capacity as i32)
                                .bind(waiting as i32)
                                .bind(free_mib)
                                .bind(store.proxies.summary())
                                .execute(&mut *conn);
                        let _ = tokio::time::timeout(Duration::from_millis(250), report).await;
                    }
                    // Give the first pulse a chance to publish the actual
                    // window before concurrent requests reach the wallet.
                    if let Some(first) = first.take() {
                        let _ = first.send(());
                    }
                }
                tokio::time::sleep(PERIOD).await;
            }
        });
        // Never start the listener ahead of the first check on restart.
        ready.await.map_err(|_| "admission monitor failed to start")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::TextRequestLimits,
        inference::{
            TextDrain,
            admission::{Lane, Refusal, SocketBudget},
        },
    };
    use uuid::Uuid;

    fn ample() -> Sample {
        Sample {
            storage: Storage::blocks(10000, 5000, 1 << 20),
            host: HostStats {
                cpu: Some(40),
                memory: Some(50),
                ..HostStats::default()
            },
            pressure: Pressure {
                available_mib: Some(16_384),
                ..Pressure::default()
            },
            ..Sample::default()
        }
    }

    #[test]
    fn first_sample_scales_to_cpu_memory_and_operator_ceiling_without_a_fixed_start() {
        let start = |cores, memory, ceiling| {
            let mut window = Window::new(4);
            let mut sample = ample();
            sample.host.cores = cores;
            sample.host.cpu = None;
            sample.pressure.available_mib = memory;
            window.update(sample, 0, ceiling);
            (window.limit(), window.queue().requests, window.sockets())
        };
        assert_eq!(start(1, Some(128 + 16 * 32), 1024), (4, 8, 128));
        assert_eq!(start(4, Some(128 + 16 * 32), 1024), (8, 16, 128));
        assert_eq!(start(16, Some(128 + 256 * 32), 1024), (64, 128, 2048));
        assert_eq!(start(16, Some(128 + 256 * 32), 9).0, 9);
        assert_eq!(start(16, Some(128 + 2 * 32), 1024).0, 2);
        assert_eq!(start(16, None, 1024), (4, 8, 4));
    }

    #[tokio::test(start_paused = true)]
    async fn missing_memory_cannot_reopen_a_measured_stop_or_raise_other_budgets() {
        let mut window = Window::new(32);
        let missing = || Sample {
            pressure: Pressure::default(),
            ..ample()
        };
        for _ in 0..6 {
            window.update(
                Sample {
                    db_full: true,
                    ..ample()
                },
                0,
                1024,
            );
        }
        assert_eq!(window.limit(), 1);
        assert_eq!(window.sockets(), 8);
        tokio::time::advance(STALE + PERIOD).await;
        assert_eq!(window.sockets(), 8);
        for _ in 0..3 {
            window.update(missing(), 0, 1024);
        }
        assert_eq!(window.limit(), 1);
        assert_eq!(window.sockets(), 8);
        assert_eq!(window.image_limit(), 1);
        assert_eq!(window.queue_credit(), 0);
        let mut critical = ample();
        critical.pressure.memory_pct = Some(99);
        window.update(critical, 0, 1024);
        for _ in 0..3 {
            window.update(missing(), 0, 1024);
        }
        assert_eq!(window.limit(), 0);
        assert_eq!(window.sockets(), 0);
        window.update(ample(), 0, 1024);
        assert_eq!(window.limit(), 0);
        window.update(ample(), 0, 1024);
        assert!(window.limit() > 0);
    }

    #[test]
    fn platforms_without_ram_measurements_can_recover_to_the_pool_baseline_only() {
        let mut window = Window::new(4);
        let mut stop = Sample::default();
        stop.host.cpu = Some(99);
        window.update(stop, 0, 1024);
        assert_eq!(window.limit(), 0);
        for _ in 0..10 {
            let mut idle = Sample::default();
            idle.host.cpu = Some(10);
            window.update(idle, window.limit(), 1024);
        }
        assert_eq!(window.limit(), 4);
        assert_eq!(window.queue_credit(), 0);
    }

    #[test]
    fn history_adapts_without_evicting_live_checkpoints_or_spending_queue_bytes() {
        let limits = TextRequestLimits {
            max_queue_memory_mb: Some(1),
            ..Default::default()
        };
        let cap = Capacity::for_pool(TextDrain::default(), limits, 4);
        let sockets = SocketBudget::new(Default::default(), 4, cap.clone());
        let measure = |mib: u64| {
            let mut sample = ample();
            sample.host.cores = 16;
            sample.pressure.available_mib = Some(128 + mib);
            cap.active
                .lock()
                .unwrap()
                .window
                .update(sample, 0, cap.per_worker);
        };
        measure(8192);
        assert_eq!(sockets.history_usage(), Some((0, 256 << 20)));
        let held = sockets.retain_history(129 << 20).unwrap();
        assert_eq!(cap.queue_budget().bytes, 1 << 20);
        measure(256);
        assert_eq!(sockets.history_usage(), Some((129 << 20, 16 << 20)));
        assert!(sockets.retain_history(1).is_none());
        drop(held);
        assert_eq!(sockets.history_usage(), Some((0, 16 << 20)));
        assert!(sockets.retain_history(16 << 20).is_some());
        assert!(sockets.retain_history((16 << 20) + 1).is_none());
    }

    #[test]
    fn heavy_lanes_can_borrow_idle_slots_and_drain_after_memory_pressure() {
        let cap = Capacity::requests(TextDrain::default(), Default::default());
        let sample = |free| {
            let mut sample = ample();
            sample.pressure.available_mib = free;
            cap.active
                .lock()
                .unwrap()
                .window
                .update(sample, 0, cap.per_worker);
        };
        sample(Some(16_384));
        let images: Vec<_> = (0..12)
            .map(|_| cap.try_lane(Lane::Images).unwrap())
            .collect();
        let counts: Vec<_> = (0..19)
            .map(|_| cap.try_lane(Lane::Counting).unwrap())
            .collect();
        assert!(cap.try_lane(Lane::Counting).is_none());
        assert!(cap.try_lane(Lane::Images).is_none());
        drop(counts);
        assert!(cap.try_lane(Lane::Images).is_some());
        sample(Some(128 + 64));
        assert!(cap.try_lane(Lane::Images).is_none());
        assert_eq!(cap.active.lock().unwrap().lanes[Lane::Images as usize], 12);
        drop(images);
        sample(None);
        assert!(cap.try_lane(Lane::Images).is_none());
        assert!(cap.try_lane(Lane::Counting).is_some());
        assert_eq!(cap.active.lock().unwrap().lanes, [0, 0]);
    }

    #[tokio::test(start_paused = true)]
    async fn automatic_workspace_borrows_idle_room_and_keeps_a_place_for_a_newcomer() {
        let c = Capacity::requests(TextDrain::default(), Default::default());
        let a = Uuid::from_u128(1);
        let mut held: Vec<_> = (0..31).map(|_| c.try_enter(a).unwrap()).collect();
        assert!(c.try_enter(a).is_none());
        held.push(c.try_enter(Uuid::from_u128(2)).unwrap());
        for _ in 0..2 {
            let mut state = c.active.lock().unwrap();
            state.window.update(ample(), held.len(), c.per_worker);
        }
        held.push(c.try_enter(a).unwrap());
        let mut hot = ample();
        hot.host.cpu = Some(99);
        c.active
            .lock()
            .unwrap()
            .window
            .update(hot, held.len(), c.per_worker);
        assert!(c.try_enter(Uuid::nil()).is_none());
        assert_eq!(c.active.lock().unwrap().total, 33);
        drop(held);
        assert_eq!(c.active.lock().unwrap().total, 0);
    }

    #[test]
    fn larger_bodies_and_low_memory_reduce_new_work_not_existing_turns() {
        let mut window = Window::new(32);
        let mut low = ample();
        low.pressure.available_mib = Some(128 + 480);
        window.update(low, 2, 1024);
        assert_eq!(window.limit(), 17);
        window.observe_input(4 << 20);
        let mut low = ample();
        low.pressure.available_mib = Some(128 + 480);
        window.update(low, 2, 1024);
        assert_eq!(window.limit(), 12);
        assert_eq!(window.queue().bytes, 30 << 20);
        assert_eq!(window.sockets(), 96);
    }

    #[tokio::test(start_paused = true)]
    async fn parked_work_lends_only_spare_capacity_and_resume_is_cancellation_safe() {
        let c = Capacity::requests(TextDrain::default(), TextRequestLimits::default());
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let mut first = c.try_enter(a).unwrap();
        let mut second = c.try_enter(a).unwrap();
        {
            let mut state = c.active.lock().unwrap();
            state.window.update(ample(), 2, c.per_worker);
            assert_eq!(state.window.queue_credit(), 64);
        }
        first.park();
        second.park();
        let mut working: Vec<_> = (0..32)
            .map(|n| c.try_enter(if n < 18 { a } else { b }).unwrap())
            .collect();
        assert!(c.try_enter(a).is_none() && c.try_enter(b).is_none());
        assert!(tokio::time::timeout(PERIOD, first.resume()).await.is_err());
        drop(first);
        assert_eq!(c.active.lock().unwrap().resuming, 0);
        drop(working.pop());
        second.resume().await.unwrap();
        assert_eq!(c.active.lock().unwrap().working(), 32);
        drop((second, working));
        let state = c.active.lock().unwrap();
        assert_eq!((state.total, state.waiting, state.resuming), (0, 0, 0));
        assert!(state.workspaces.is_empty());
    }

    #[test]
    fn explicit_ceiling_pressure_and_unknown_memory_do_not_lend_slots() {
        let c = Capacity::requests(
            TextDrain::default(),
            TextRequestLimits {
                per_worker: Some(1),
                per_workspace: Some(1),
                ..Default::default()
            },
        );
        let mut p = c.try_enter(Uuid::nil()).unwrap();
        c.active
            .lock()
            .unwrap()
            .window
            .update(ample(), 1, c.per_worker);
        p.park();
        assert!(c.try_enter(Uuid::from_u128(2)).is_none());
        let mut window = Window::new(32);
        window.update(Sample::default(), 0, 1024);
        assert_eq!(window.queue_credit(), 0);
        window.update(
            Sample {
                db_full: true,
                ..ample()
            },
            0,
            1024,
        );
        assert_eq!(window.queue_credit(), 0);
    }

    #[test]
    fn a_busy_checkout_is_not_a_stalled_pool() {
        let mut window = Window::new(32);
        let mut sample = |full, total, slow| {
            window.update(
                Sample {
                    db_full: full,
                    db_samples: (total, slow),
                    waiting: 53,
                    ..ample()
                },
                2,
                1024,
            );
            (window.limit(), window.queue_credit(), window.restricted())
        };
        assert_eq!(sample(false, 0, 0), (32, 64, false));
        assert_eq!(sample(true, 100, 1), (32, 64, false));
        assert_eq!(sample(false, 200, 1), (32, 64, false));
        assert_eq!(sample(true, 300, 1), (32, 64, false));
        assert_eq!(sample(true, 400, 1), (32, 0, true));
        assert_eq!(sample(true, 500, 1), (16, 0, true));
        assert_eq!(sample(false, 510, 1), (16, 32, true));
        assert_eq!(sample(true, 511, 2), (16, 0, true));
    }

    #[test]
    fn withdrawn_queue_credit_is_reported_as_pressure_not_worker_exhaustion() {
        let c = Capacity::requests(TextDrain::default(), TextRequestLimits::default());
        let sample = |db_full| {
            let mut state = c.active.lock().unwrap();
            let working = state.working();
            state
                .window
                .update(Sample { db_full, ..ample() }, working, c.per_worker);
        };
        sample(false);
        let mut held = Vec::new();
        for n in 1..=33 {
            let mut permit = c.try_enter(Uuid::from_u128(n)).unwrap();
            permit.park();
            held.push(permit);
        }
        sample(true);
        assert!(c.try_enter(Uuid::nil()).is_none());
        {
            let state = c.active.lock().unwrap();
            assert_eq!(state.window.limit(), 32);
            assert_eq!(state.refused[Refusal::Pressure as usize], 1);
            assert_eq!(state.refused[Refusal::Worker as usize], 0);
        }
        sample(false);
        assert!(c.try_enter(Uuid::nil()).is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn grows_only_under_demand_then_falls_back_on_stale_samples() {
        let mut w = Window::new(32);
        for _ in 0..20 {
            w.update(ample(), 0, 50);
        }
        assert_eq!(w.limit(), 32);
        for _ in 0..4 {
            let mut sample = ample();
            sample.waiting = 25;
            w.update(sample, 32, 50);
        }
        assert_eq!(w.limit(), 32);
        for _ in 0..10 {
            w.update(ample(), w.limit(), 50);
        }
        assert_eq!(w.limit(), 50);
        tokio::time::advance(STALE + PERIOD).await;
        assert_eq!(w.limit(), 32);
        w.update(Sample::default(), 32, 50);
        assert_eq!(w.limit(), 32);
        for _ in 0..4 {
            let mut missing_cpu = ample();
            missing_cpu.host.cpu = None;
            w.update(missing_cpu, 32, 50);
        }
        assert_eq!(w.limit(), 32);
    }

    #[test]
    fn automatic_growth_cannot_exceed_an_explicit_tenant_limit() {
        let c = Capacity::requests(
            TextDrain::default(),
            TextRequestLimits {
                per_workspace: Some(20),
                ..Default::default()
            },
        );
        let mut held = Vec::new();
        for _ in 0..40 {
            while let Some(p) = c.try_enter(Uuid::from_u128(held.len() as u128 / 20)) {
                held.push(p);
                if held.len().is_multiple_of(20) {
                    let id = Uuid::from_u128(held.len() as u128 / 20 - 1);
                    assert!(c.try_enter(id).is_none());
                }
            }
            let mut state = c.active.lock().unwrap();
            state.window.update(ample(), held.len(), c.per_worker);
        }
        assert_eq!(held.len(), TextRequestLimits::MAX_PER_WORKER);
        let mut high_cpu = ample();
        high_cpu.host.cpu = Some(99);
        c.active
            .lock()
            .unwrap()
            .window
            .update(high_cpu, held.len(), c.per_worker);
        assert!(c.full());
        assert_eq!(c.active.lock().unwrap().total, held.len());
        drop(held);
        assert_eq!(c.active.lock().unwrap().total, 0);
    }

    #[test]
    fn sql_pressure_and_queue_bytes_cut_admission_not_supplier_delay() {
        let mut w = Window::new(32);
        for total in [12, 24] {
            let mut sample = ample();
            sample.db_samples = (total, total / 3);
            w.update(sample, 30, 64);
        }
        assert_eq!(w.limit(), 16);
        for _ in 0..2 {
            let mut sample = ample();
            sample.db_samples = (24, 8);
            w.update(sample, 0, 64);
        }
        assert_eq!(w.limit(), 18);
        for _ in 0..2 {
            let mut sample = ample();
            sample.retained_pct = 95;
            w.update(sample, 15, 64);
        }
        assert_eq!(w.limit(), 9);
    }

    #[test]
    fn losing_an_explicit_storage_watch_fails_closed_without_fabricating_usage() {
        let mut window = Window::new(32);
        window.update(
            Sample {
                storage_required: true,
                storage: None,
                ..ample()
            },
            5,
            32,
        );
        assert_eq!(window.measured_pct(), None);
        assert!(window.pause_optional());
        assert_eq!(window.limit(), 0);
        window.update(ample(), 0, 32);
        window.update(ample(), 0, 32);
        assert!(window.limit() > 0);
        assert!(!window.pause_optional());
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_required_watch_stops_new_turns_until_two_fresh_samples() {
        let c = Capacity::requests(TextDrain::default(), TextRequestLimits::default());
        let id = Uuid::from_u128(1);
        let writes = c.optional_writes();
        assert!(writes.paused());
        let observe = |started| {
            let mut state = c.active.lock().unwrap();
            let active = state.total;
            state.window.update(
                Sample {
                    started: Some(started),
                    storage_required: true,
                    ..ample()
                },
                active,
                c.per_worker,
            );
        };
        observe(Instant::now());
        observe(Instant::now());
        assert!(!writes.paused());
        let held = c.try_enter(id).unwrap();
        let delayed = Instant::now();
        tokio::time::advance(STALE + PERIOD).await;
        assert!(c.full());
        assert!(c.try_enter(id).is_none());
        assert!(writes.paused());
        {
            let state = c.active.lock().unwrap();
            assert_eq!(state.total, 1);
            assert_eq!(state.window.measured_pct(), None);
        }
        drop(held);
        observe(delayed);
        assert!(c.full());
        assert!(writes.paused());
        observe(Instant::now());
        assert!(c.try_enter(id).is_none());
        observe(Instant::now());
        assert!(c.try_enter(id).is_some());
        assert!(!writes.paused());
        assert_eq!(c.active.lock().unwrap().window.measured_pct(), Some(50));
    }

    #[test]
    fn growing_the_filesystem_recomputes_pressure_without_restarting_the_worker() {
        let mut window = Window::new(32);
        let mut observe = |total_gib: u64, used_gib: u64, percent, pause, stopped| {
            let sample = Sample {
                storage: Storage::blocks(total_gib << 18, (total_gib - used_gib) << 18, 4096),
                ..ample()
            };
            window.update(sample, 0, 32);
            assert_eq!(window.measured_pct(), Some(percent));
            assert_eq!(window.pause_optional(), pause);
            assert_eq!(window.limit() == 0, stopped);
        };
        observe(100, 90, 90, true, true);
        // Same bytes in use. Reopening takes two healthy observations.
        observe(500, 90, 18, false, true);
        observe(500, 90, 18, false, false);
        observe(500, 350, 70, false, false);
        observe(500, 400, 80, true, false);
        observe(500, 450, 90, true, true);
    }

    #[test]
    fn occupancy_pauses_only_optional_writes_then_stops_new_turns_until_recovery() {
        assert!(Storage::blocks(0, 0, 4096).is_none());
        assert!(Storage::blocks(10, 11, 4096).is_none());
        assert!(Storage::blocks(10, 8, 0).is_none());
        assert!(Storage::blocks(u64::MAX, u64::MAX, 4096).is_none());
        let c = Capacity::requests(TextDrain::default(), TextRequestLimits::default());
        let id = Uuid::new_v4();
        let held = c.try_enter(id).unwrap();
        let observe = |available: Option<u64>, expected, pause| {
            let mut state = c.active.lock().unwrap();
            let active = state.total;
            let sample = Sample {
                storage: available.and_then(|n| Storage::blocks(10000, n, 1 << 20)),
                ..ample()
            };
            state.window.update(sample, active, c.per_worker);
            assert_eq!(state.window.measured_pct(), expected);
            assert_eq!(state.window.pause_optional(), pause);
        };
        observe(Some(3001), Some(69), false);
        observe(Some(3000), Some(70), false);
        observe(Some(2001), Some(79), false);
        observe(Some(2000), Some(80), true);
        observe(None, None, true);
        observe(Some(1001), Some(89), true);
        assert!(c.try_enter(id).is_some());
        observe(Some(1000), Some(90), true);
        assert!(c.try_enter(id).is_none());
        assert_eq!(c.active.lock().unwrap().total, 1);
        drop(held);
        for _ in 0..3 {
            observe(None, None, true);
            assert!(c.try_enter(id).is_none());
        }
        assert_eq!(c.active.lock().unwrap().total, 0);
        observe(Some(1500), Some(85), true);
        assert!(c.try_enter(id).is_none());
        observe(Some(1500), Some(85), true);
        assert!(c.try_enter(id).is_some());
        observe(Some(2600), Some(74), false);
    }

    #[test]
    fn critical_stop_drains_existing_work_and_recovers_without_a_new_request() {
        let c = Capacity::requests(TextDrain::default(), TextRequestLimits::default());
        let id = Uuid::from_u128(1);
        let held = c.try_enter(id).unwrap();
        let observe = |s| {
            let mut state = c.active.lock().unwrap();
            let active = state.total;
            state.window.update(s, active, c.per_worker);
        };
        observe(Sample {
            storage: Storage::blocks(100, 60, 1 << 20),
            ..ample()
        });
        assert!(c.try_enter(id).is_none());
        assert_eq!(c.active.lock().unwrap().total, 1);
        drop(held);
        observe(Sample {
            db_full: true,
            ..ample()
        });
        observe(ample());
        assert!(c.try_enter(id).is_none());
        observe(ample());
        assert!(c.try_enter(id).is_some());
        assert_eq!(c.active.lock().unwrap().total, 0);
    }
}
