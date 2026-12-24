//! One accumulated admission budget, including recovery and transport handoffs.

use super::{RequestBudget, SharedRequestBudget};
use std::time::Duration;
use tokio::time::Instant;

mod diagnostics;
pub(crate) use diagnostics::RequestWaitKind;
use diagnostics::WaitStats;
pub use diagnostics::{RequestWaitDiagnostics, WaitSummary};

const MAX_ACCUMULATED_WAIT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AdmissionStopReason {
    QueueFull,
    WaitExpired,
}

/// Only the admission deadline can record a queue timeout.
#[derive(Clone, Copy)]
pub(crate) struct RequestWaitDeadlines {
    admission: Option<Instant>,
    recovery: Option<Instant>,
    websocket_quota: Option<Instant>,
}

impl RequestWaitDeadlines {
    pub(crate) fn bound_recovery(self, until: Option<Instant>) -> Self {
        Self {
            recovery: self.recovery.into_iter().chain(until).min(),
            ..self
        }
    }

    /// The first reservation check doesn't enqueue or wait for a pool event.
    pub(crate) fn immediate_deadline(self) -> Option<Instant> {
        self.admission.into_iter().chain(self.recovery).min()
    }

    pub(crate) fn deadline(self) -> Option<Instant> {
        self.immediate_deadline()
            .into_iter()
            .chain(self.websocket_quota)
            .min()
    }

    pub(crate) fn recovery_open_at(self, now: Instant) -> bool {
        self.recovery.is_none_or(|deadline| now < deadline)
            && self.websocket_quota.is_none_or(|deadline| now < deadline)
    }
}

#[derive(Debug, Default)]
pub(super) struct QueueWaitBudget {
    retained_bytes: usize,
    elapsed: Duration,
    started: Option<Instant>,
    kind: RequestWaitKind,
    stats: [WaitStats; 3],
    last_recovery_delay_ms: Option<u64>,
    skipped_quota_delay_ms: Option<u64>,
    pub(super) websocket_quota_deadline: Option<Instant>,
}

impl QueueWaitBudget {
    fn deadlines(
        &self,
        budget: &RequestBudget,
        recovery_enabled: bool,
        now: Instant,
    ) -> RequestWaitDeadlines {
        let persistent = budget.retry_is_persistent() && recovery_enabled;
        let queue_limit = (!persistent).then(|| {
            self.started.unwrap_or(now) + MAX_ACCUMULATED_WAIT.saturating_sub(self.elapsed)
        });
        RequestWaitDeadlines {
            admission: queue_limit.into_iter().chain(budget.retry_deadline()).min(),
            recovery: budget.recovery_deadline(),
            websocket_quota: self.websocket_quota_deadline,
        }
    }
}

impl SharedRequestBudget {
    pub(crate) fn skip_unreachable_quota_wait(&self, now: Instant, due: Instant) -> bool {
        self.with_waiting(|budget, waiting| {
            if budget
                .siwc_quota_recovery_deadline()
                .into_iter()
                .chain(waiting.websocket_quota_deadline)
                .any(|end| due >= end)
            {
                waiting.skipped_quota_delay_ms =
                    Some(due.saturating_duration_since(now).as_millis() as u64);
                return true;
            }
            false
        })
    }

    /// Conservative retained-envelope accounting. Repairs may grow it, but a
    /// driver/transport change cannot shrink or reset an existing charge.
    pub(crate) fn retain_input_bytes(&self, bytes: usize) {
        self.with_waiting(|_, waiting| {
            waiting.retained_bytes = waiting.retained_bytes.max(bytes);
        });
    }

    pub(crate) fn retained_input_bytes(&self) -> usize {
        self.with_waiting(|_, waiting| waiting.retained_bytes)
    }

    pub(crate) fn admission_stop_reason(&self) -> Option<AdmissionStopReason> {
        self.with_budget(|budget| budget.admission_stop)
    }

    pub(crate) fn stop_admission(&self, reason: AdmissionStopReason) {
        self.with_budget(|budget| {
            budget.admission_stop.get_or_insert(reason);
        });
    }

    pub(crate) fn begin_queue_wait(&self, kind: RequestWaitKind) -> bool {
        self.with_waiting(|budget, waiting| {
            if waiting.started.is_some() || budget.admission_stop.is_some() {
                return false;
            }
            waiting.started = Some(Instant::now());
            waiting.kind = kind;
            let stats = &mut waiting.stats[kind.index()];
            stats.count = stats.count.saturating_add(1);
            if let RequestWaitKind::Recovery { delay_ms } = kind {
                waiting.last_recovery_delay_ms = Some(delay_ms);
            }
            true
        })
    }

    pub(crate) fn finish_queue_wait(&self) {
        self.with_waiting(|_, waiting| {
            if let Some(started) = waiting.started.take() {
                let elapsed = started.elapsed();
                waiting.elapsed = waiting.elapsed.saturating_add(elapsed);
                let index = waiting.kind.index();
                let stats = &mut waiting.stats[index];
                stats.elapsed = stats.elapsed.saturating_add(elapsed);
            }
        });
    }

    pub(crate) fn wait_deadlines(&self, recovery_enabled: bool) -> RequestWaitDeadlines {
        self.with_waiting(|budget, waiting| {
            waiting.deadlines(budget, recovery_enabled, Instant::now())
        })
    }

    /// Check admission and capture the wait limits under the same lock.
    pub(crate) fn check_admission_wait(
        &self,
        recovery_enabled: bool,
    ) -> Option<RequestWaitDeadlines> {
        self.with_waiting(|budget, waiting| {
            if budget.admission_stop.is_some() {
                return None;
            }
            let now = Instant::now();
            let deadlines = waiting.deadlines(budget, recovery_enabled, now);
            if deadlines.admission.is_some_and(|deadline| now >= deadline) {
                budget.admission_stop = Some(AdmissionStopReason::WaitExpired);
                return None;
            }
            Some(deadlines)
        })
    }
}
