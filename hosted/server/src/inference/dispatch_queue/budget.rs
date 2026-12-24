use super::{Duration, Instant, State, Uuid};
use crate::config::TextRequestLimits;
use crate::inference::{HOSTED_TEXT_BODY_BYTES, admission::usable_mib};

const MIB: usize = 1 << 20;
const INPUT_MIB: usize = HOSTED_TEXT_BODY_BYTES.div_ceil(MIB);

#[derive(Clone, Copy, Default)]
pub(in crate::inference) struct Budget {
    pub(in crate::inference) requests: usize,
    pub(in crate::inference) bytes: usize,
    pub(super) wait: Duration,
}

impl Budget {
    #[cfg(test)]
    pub(super) fn fixture() -> Self {
        Self::for_window(Default::default(), crate::inference::FIXTURE_WINDOW, None)
    }

    pub(in crate::inference) fn for_window(
        limits: TextRequestLimits,
        window: usize,
        available_mib: Option<usize>,
    ) -> Self {
        // The request budget also covers reservations being created. Count
        // the retained input separately from the expanded working set.
        let requests = (window * 2)
            .min(limits.ceiling())
            .min(limits.max_queue_requests.unwrap_or(usize::MAX));
        Self {
            requests,
            bytes: Self::input_bytes(window.max(1), available_mib, limits.max_queue_memory_mb),
            wait: Duration::from_secs(limits.wait_seconds() as u64),
        }
    }

    // The queue and SSE bridge keep independent ledgers. Each may retain
    // one maximum input per slot, subject to memory and its own ceiling.
    pub(in crate::inference) fn input_bytes(
        slots: usize,
        available_mib: Option<usize>,
        ceiling_mib: Option<usize>,
    ) -> usize {
        let retained = slots * INPUT_MIB;
        let memory = available_mib.map_or(retained, |mib| (usable_mib(mib) / 16).max(INPUT_MIB));
        memory
            .min(retained)
            .min(ceiling_mib.unwrap_or(TextRequestLimits::MAX_RETAINED_MIB))
            * MIB
    }
}

/// Learn only during a continuous backlog of comparable requests. No idle
/// time, failed checks, customer data or supplier response bodies are stored.
#[derive(Default)]
pub(super) struct Cadence {
    last: Option<Instant>,
    gap: Duration,
    samples: u8,
}

impl Cadence {
    fn observe(&mut self, now: Instant) {
        if let Some(last) = self.last.replace(now) {
            let gap = now.saturating_duration_since(last);
            self.gap = if self.samples == 0 {
                gap
            } else {
                (self.gap * 3 + gap) / 4
            };
            self.samples = self.samples.saturating_add(1);
        }
    }
}

impl State {
    pub(super) fn record_departure(&mut self, space: Uuid, class: u64, claimed: bool) {
        let key = (space, class);
        let now = Instant::now();
        if !self
            .waiters
            .iter()
            .any(|e| e.space == space && e.class == Some(class) && e.until > now)
        {
            self.cadence.remove(&key);
        } else if claimed {
            self.cadence.entry(key).or_default().observe(now);
        }
    }

    pub(super) fn unlikely_to_fit(&self, class: u64, space: Uuid) -> bool {
        let Some(rate) = self.cadence.get(&(space, class)) else {
            return false;
        };
        if rate.samples < 3
            || rate
                .last
                .is_none_or(|last| last.elapsed() >= self.budget.wait)
        {
            return false;
        }
        let now = Instant::now();
        // The first turn of a quiet customer may go before a long burst
        // from another customer. Never extrapolate that burst onto them.
        let ahead = self
            .waiters
            .iter()
            .filter(|e| {
                e.space == space && e.class == Some(class) && e.retry_at.is_some() && e.until > now
            })
            .count();
        ahead > 1 && rate.gap * (ahead as u32) >= self.budget.wait
    }
}
