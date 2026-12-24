use super::{
    ACTIVE_QUOTA_INTERVAL_MS, IDLE_QUOTA_INTERVAL_MS, PassiveQuotaSchedule, RefreshCoordinator,
    RefreshEntry, RefreshIdentity, RefreshKey, RefreshKind, account_spread, quota_reset_delay,
};
use crate::quota::QuotaSnapshot;

const MINUTE: u64 = 60_000;
const ACTIVE_READER_MS: u64 = 10 * MINUTE;
const ACTIVE_LOW_MS: u64 = MINUTE;

pub(super) fn low_quota(remaining: Option<u16>) -> bool {
    matches!(remaining, Some(1..=2_499))
}

#[derive(Clone, Copy, Debug, Default)]
enum ReaderCadence {
    #[default]
    Normal,
    Guarded,
}

impl ReaderCadence {
    fn interval_ms(self, active: bool) -> u64 {
        match (self, active) {
            (Self::Guarded, _) => ACTIVE_QUOTA_INTERVAL_MS,
            (Self::Normal, true) => ACTIVE_READER_MS,
            (_, false) => IDLE_QUOTA_INTERVAL_MS,
        }
    }
}

/// An auxiliary reader is not the route executing the request. Its saved
/// observation can seed a deadline, never new evidence of remaining capacity.
#[derive(Clone, Copy, Debug)]
pub struct QuotaReaderSchedule {
    age_ms: Option<u64>,
    spread_ms: u64,
    reset_ms: Option<u64>,
    cadence: ReaderCadence,
    low: bool,
}

impl QuotaReaderSchedule {
    pub fn new(account_id: &str, quota: &QuotaSnapshot, capped: bool, now_ms: u64) -> Self {
        let age_ms = quota
            .quota_observed_at_ms()
            .filter(|_| {
                quota.error.is_none()
                    && quota.has_reported_base_quota()
                    && quota.standard_windows().all(|w| w.observed_at_ms <= now_ms)
            })
            .and_then(|observed| now_ms.checked_sub(observed));
        // Only a cap or the last positive 1% warrants extra idle polls.
        let cadence = match quota.standard_remaining_basis_points() {
            _ if capped => ReaderCadence::Guarded,
            Some(1..=100) => ReaderCadence::Guarded,
            _ => ReaderCadence::Normal,
        };
        Self {
            age_ms,
            spread_ms: account_spread(account_id, 30_000),
            reset_ms: quota_reset_delay(account_id, quota, now_ms),
            cadence,
            low: low_quota(quota.standard_remaining_basis_points()),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct ReaderState {
    cadence: ReaderCadence,
    failures: usize,
    retry_at_ms: u64,
}

impl ReaderState {
    pub(super) fn succeeded(&mut self) {
        self.failures = 0;
        self.retry_at_ms = 0;
    }

    pub(super) fn failed(&mut self, now_ms: u64) {
        let minutes = [5, 15, 30, 60][self.failures.min(3)];
        self.failures = self.failures.saturating_add(1);
        self.retry_at_ms = now_ms.saturating_add(minutes * MINUTE);
    }
}

impl RefreshEntry {
    pub(super) fn interval_ms(&self, kind: RefreshKind, active: bool) -> Option<u64> {
        match (&self.reader, kind) {
            (_, RefreshKind::Quota) if self.low_quota && active => Some(ACTIVE_LOW_MS),
            (Some(reader), RefreshKind::Quota) => Some(reader.cadence.interval_ms(active)),
            _ => kind.interval_ms(active),
        }
    }

    /// A low remainder is a cadence, not an additional pending event. A
    /// successful manual read supersedes it, but never cancels a reset check.
    pub(super) fn reader_observed(&mut self, schedule: QuotaReaderSchedule, now_ms: u64) {
        self.low_quota = schedule.low;
        self.reader.get_or_insert_default().cadence = schedule.cadence;
        if self.automatic
            && let Some(delay) = schedule.reset_ms
        {
            self.schedule_event(now_ms.saturating_add(delay));
        }
    }

    pub(super) fn due_ms(&self) -> Option<u64> {
        let mut due = self.next_due_ms?.max(self.not_before_ms);
        // A manual request still respects the provider's floor, but need
        // not wait for a long local background retry.
        if !self.manual
            && let Some(reader) = &self.reader
        {
            due = due.max(reader.retry_at_ms);
        }
        Some(due)
    }

    pub(super) fn configure_reader(
        &mut self,
        schedule: Option<QuotaReaderSchedule>,
        startup: bool,
        now_ms: u64,
    ) {
        let Some(schedule) = schedule else {
            if self.reader.take().is_some() && self.automatic {
                self.low_quota = false;
                self.schedule_event(now_ms);
            }
            return;
        };
        self.low_quota = schedule.low;
        self.reader.get_or_insert_default().cadence = schedule.cadence;
        if !self.automatic || self.in_flight.is_some() || self.manual {
            return;
        }
        let age = schedule.age_ms.unwrap_or(u64::MAX);
        let interval = self.interval_ms(RefreshKind::Quota, self.active).unwrap();
        if startup {
            self.last_success_ms = None;
            self.passive_quota_schedule = None;
            if age < interval {
                self.set_passive_quota_schedule(PassiveQuotaSchedule::new(now_ms, age, interval));
            } else {
                self.next_due_ms = Some(now_ms.saturating_add(schedule.spread_ms));
            }
            self.reader_observed(schedule, now_ms);
        }
        if !startup && interval <= ACTIVE_QUOTA_INTERVAL_MS && age < IDLE_QUOTA_INTERVAL_MS {
            self.schedule(Some(now_ms.saturating_add(interval.saturating_sub(age))));
        }
    }
}

impl RefreshCoordinator {
    /// Traffic is a reason to check an older reference, not quota evidence.
    /// Never queue a second read behind an in-flight one or shorten backoff.
    pub(super) fn note_reader_demand(&mut self, identity: &RefreshIdentity, now_ms: u64) -> bool {
        let Some(entry) = self.entries.get_mut(&RefreshKey {
            identity: identity.clone(),
            kind: RefreshKind::Quota,
        }) else {
            return false;
        };
        if entry.reader.is_none()
            || !entry.automatic
            || entry.failed
            || entry.unsupported
            || entry.in_flight.is_some()
            || entry.next_due_ms.is_none_or(|due| due <= now_ms)
        {
            return false;
        }
        let interval = entry
            .interval_ms(RefreshKind::Quota, true)
            .unwrap()
            .min(ACTIVE_QUOTA_INTERVAL_MS);
        let due = match entry.passive_quota_schedule {
            Some(saved) => saved.with_interval(now_ms, interval).due_at_ms,
            None => {
                let Some(last) = entry.last_success_ms else {
                    return false;
                };
                last.saturating_add(interval)
            }
        };
        if now_ms < due {
            return false;
        }
        entry.schedule_event(now_ms);
        true
    }
}
