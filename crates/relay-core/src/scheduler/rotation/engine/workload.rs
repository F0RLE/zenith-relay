//! Physical admission windows and relative work estimates for load balancing.

use super::*;
use crate::usage::ReasoningLevel;

const START: u32 = 4;
const LEARNING_WINDOW: u64 = 10 * 60 * 1_000;
const MAX_LEARNED: u32 = 64;
const GROW_AFTER: u32 = 8;
const AFFINITY_HALF_LIFE_MS: u64 = 60_000;
const MAX_AFFINITY_WORK: u32 = 1_023;

// Store only the eight most recent completion times and duration bands.
// A lower median prevents a few unusually long generations from teaching
// the scheduler that every request to this route is expensive.
#[derive(Clone, Debug, Default)]
pub(super) struct DurationEstimate {
    times: [u64; 8],
    bands: [u8; 8],
    next: usize,
    full: bool,
}

impl DurationEstimate {
    fn observe(&mut self, elapsed_ms: u64, now: u64) {
        if elapsed_ms == 0 || elapsed_ms > LEARNING_WINDOW {
            return;
        }
        if self.times[(self.next + 7) % 8] > now {
            return;
        }
        self.times[self.next] = now;
        self.bands[self.next] = match elapsed_ms {
            0..15_000 => 0,
            15_000..45_000 => 1,
            45_000..90_000 => 2,
            _ => 3,
        };
        self.next = (self.next + 1) % 8;
        self.full |= self.next == 0;
    }

    fn extra(&self, now: u64) -> u32 {
        if !self.full
            || now < self.times[(self.next + 7) % 8]
            || now.saturating_sub(self.times[self.next]) > LEARNING_WINDOW
        {
            return 0;
        }
        let mut bands = self.bands;
        bands.sort_unstable();
        u32::from(bands[3])
    }
}

fn size_class(work: u32) -> usize {
    match work {
        0..=2 => 0,
        3..=5 => 1,
        _ => 2,
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct PhysicalWork {
    pub(super) units: u32,
    pub(super) predicted: u32,
    pub(super) guarded_send_ms: Option<u64>,
    pub(super) guarded_model_sends: BTreeMap<String, u64>,
    target: u32,
    successes: u32,
    observed_ms: Option<u64>,
    last_reduction_ms: Option<u64>,
    pressure: Option<(u64, RequestId)>,
    affinity: Option<(u64, u32)>,
}

impl PhysicalWork {
    fn affinity_work(&self, now: u64) -> u32 {
        let Some((start, units)) = self.affinity else {
            return 0;
        };
        let Some(elapsed) = now.checked_sub(start) else {
            return 0;
        };
        let age = elapsed / AFFINITY_HALF_LIFE_MS;
        units >> age.min(31)
    }

    fn current(&self, now_ms: u64) -> Option<u32> {
        self.observed_ms
            .filter(|at| *at <= now_ms && now_ms - *at <= LEARNING_WINDOW)
            .map(|_| self.target)
    }

    fn observe(&mut self, lease: &LeaseRuntime, health: HealthObservation, now_ms: u64) {
        if self.observed_ms.is_some_and(|at| at > now_ms)
            || self
                .last_reduction_ms
                .is_some_and(|at| lease.reserved_ms < at)
        {
            return;
        }
        // A configured ceiling is not evidence of throughput. Keep learning
        // from actual concurrency even while the owner overrides admission.
        let target = self.current(now_ms).unwrap_or_else(|| {
            self.successes = 0;
            START
        });
        match health {
            HealthObservation::Success => {
                if lease.affinity_turn
                    && !lease.recovery
                    && lease.route.operation == RotationOperation::Text
                    && (lease.attempt_id.is_some() || lease.external_claimed)
                    && self.affinity.is_none_or(|(start, _)| now_ms >= start)
                {
                    // Anchor decay to the first observation, not a wall-clock
                    // minute. Keep the fractional interval on frequent updates.
                    let prior = self.affinity_work(now_ms);
                    let start = self
                        .affinity
                        .filter(|_| prior > 0)
                        .map_or(now_ms, |(at, _)| {
                            now_ms - (now_ms - at) % AFFINITY_HALF_LIFE_MS
                        });
                    let units = prior.saturating_add(lease.work).min(MAX_AFFINITY_WORK);
                    self.affinity = Some((start, units));
                }
                self.pressure = None;
                if lease.recovery || lease.parallelism < target {
                    return;
                }
                self.target = target;
                if target >= MAX_LEARNED {
                    self.successes = 0;
                } else if self.successes + 1 >= GROW_AFTER {
                    self.target += 1;
                    self.successes = 0;
                } else {
                    self.successes += 1;
                }
            }
            HealthObservation::CountableTransient { .. } | HealthObservation::SiwcInternalClose
                if lease.parallelism > 1 =>
            {
                let previous = self.pressure.replace((now_ms, lease.request_id));
                self.successes = 0;
                if !previous.is_some_and(|(at, id)| {
                    id != lease.request_id
                        && now_ms
                            .checked_sub(at)
                            .is_some_and(|age| age <= FAILURE_WINDOW_MS)
                }) {
                    return;
                }
                self.target = target.min(lease.parallelism).div_ceil(2);
                self.last_reduction_ms = Some(now_ms);
                self.pressure = None;
            }
            _ => return,
        }
        self.observed_ms = Some(now_ms);
    }
}

/// This view cannot survive a registration edit or a new reservation.
pub(super) struct Load<'a> {
    pub(super) work: Option<&'a PhysicalWork>,
    pub(super) in_flight: u32,
    pub(super) capacity: u32,
    manual: Option<u32>,
}

impl Load<'_> {
    pub(super) fn affinity_work(&self, request: &RotationRequest, key: &str, now: u64) -> u32 {
        // The controller has also seen this worker's traffic. Don't add it twice.
        self.work.map_or(0, |work| work.affinity_work(now)).max(
            request
                .shared_affinity_work
                .get(key)
                .copied()
                .unwrap_or_default()
                .min(MAX_AFFINITY_WORK),
        )
    }

    pub(super) fn active_work(
        &self,
        request: &RotationRequest,
        key: &str,
        mode: RotationMode,
    ) -> u32 {
        let local = self.work.map_or(0, |work| {
            if mode == RotationMode::Automatic {
                work.units + work.predicted
            } else {
                work.units
            }
        });
        let Some(&shared) = request.shared_load.get(key) else {
            return local;
        };
        // Local work already includes its own slots and their size estimates.
        let extra = shared.min(self.capacity).saturating_sub(self.in_flight);
        local.saturating_add(extra)
    }

    pub(super) fn target(&self, now: u64) -> u32 {
        self.work
            .and_then(|work| work.current(now))
            .or(self.manual)
            .unwrap_or(START)
            .min(self.capacity)
    }

    /// An explicit ceiling replaces the learned window, not the process
    /// guard. Auto uses the same window for selection and admission.
    pub(super) fn slots(&self, now: u64) -> u32 {
        self.manual
            .unwrap_or_else(|| self.target(now))
            .min(self.capacity)
    }
}

impl RotationEngine {
    pub(super) fn member_load(&self, member: &RotationCandidate) -> Load<'_> {
        self.load_for(&member.capacity_key, self.member_limit(member))
    }

    fn load_for(&self, key: &str, manual: Option<u32>) -> Load<'_> {
        Load {
            work: self.workload.get(key),
            in_flight: self.capacity_in_flight(key),
            capacity: manual.unwrap_or(self.max_in_flight),
            manual,
        }
    }

    pub(in crate::scheduler) fn recent_affinity_work(&self, key: &str, now: u64) -> u32 {
        self.workload
            .get(key)
            .map_or(0, |work| work.affinity_work(now))
    }

    /// Capacity for the external permit authority. Learning never changes
    /// a saved manual ceiling or revokes a permit that is already in use.
    pub(in crate::scheduler) fn dispatch_slots(&self, key: &str, now: u64) -> u32 {
        if self.near_reserve(key, now) {
            1
        } else {
            self.load_for(key, self.manual_capacity(key)).slots(now)
        }
    }

    pub fn rotation_comparison(&self) -> RotationComparison {
        self.shadow
    }

    pub(super) fn predicted_work(&self, request: &RotationRequest, id: &str, now: u64) -> u32 {
        let base = request.work_units(id);
        if self.mode != RotationMode::Automatic || request.operation != RotationOperation::Text {
            return base;
        }
        let extra = self
            .health
            .get(id, &request.route_key)
            .and_then(|h| h.latency.get(&request.reasoning))
            .map_or(0, |l| l.duration[size_class(base)].extra(now));
        base + extra
    }

    pub(super) fn observe_duration(
        &mut self,
        lease: &LeaseRuntime,
        elapsed: Option<u64>,
        now: u64,
    ) {
        if lease.recovery || lease.route.operation != RotationOperation::Text {
            return;
        }
        if let Some(elapsed) = elapsed
            && let Some(latency) = self
                .health
                .get_mut(&lease.candidate_id, &lease.route_key)
                .and_then(|h| h.latency.get_mut(&lease.reasoning))
        {
            latency.duration[size_class(lease.work)].observe(elapsed, now);
        }
    }

    #[cfg(test)]
    pub(super) fn active_work(&self, request: &RotationRequest, key: &str) -> u32 {
        self.load_for(key, self.manual_capacity(key))
            .active_work(request, key, self.mode)
    }

    #[cfg(test)]
    pub(super) fn load_target(&self, key: &str, now_ms: u64) -> u32 {
        self.load_for(key, self.manual_capacity(key)).target(now_ms)
    }

    pub(super) fn record_work_outcome(
        &mut self,
        lease: &LeaseRuntime,
        health: HealthObservation,
        now_ms: u64,
    ) {
        if let Some(work) = self.workload.get_mut(&lease.capacity_key) {
            work.observe(lease, health, now_ms);
        }
    }
}

impl RotationRequest {
    pub(super) fn warm_allowance(&self) -> u32 {
        CACHE_AFFINITY_EXTRA_REQUESTS + u32::from(self.cache_read_units > 0)
    }

    pub(super) fn work_units(&self, id: &str) -> u32 {
        let compute = match self.reasoning {
            Some(ReasoningLevel::Max | ReasoningLevel::Ultra | ReasoningLevel::Persistent) => 4,
            Some(ReasoningLevel::High | ReasoningLevel::Xhigh) => 2,
            _ => 0,
        };
        let read = if self.preferred.as_deref() == Some(id) {
            self.cache_read_units
        } else {
            0
        };
        1 + self.work.input.saturating_sub(read) + self.work.output + compute
    }
}
