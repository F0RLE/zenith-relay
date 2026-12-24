use serde::{Deserialize, Serialize};

pub(crate) mod http;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CatalogStatus {
    Current,
    Stale,
    Updating,
    #[default]
    Unloaded,
    Error,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum CatalogRefreshOutcome {
    Updated { revision: String },
    NotModified { revision: String },
    Skipped,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CatalogRefreshKind {
    Startup,
    Retry,
    Scheduled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CatalogRefreshDeadline {
    pub at_ms: u64,
    pub kind: CatalogRefreshKind,
}

const RETRY_DELAYS_MS: [u64; 3] = [5 * 60_000, 30 * 60_000, 2 * 60 * 60_000];

/// Per-source retry state, never persisted with the cached payload.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum RefreshSchedule {
    #[default]
    Startup,
    Scheduled,
    Retry {
        delay_index: usize,
        at_ms: u64,
    },
}

impl RefreshSchedule {
    pub(crate) fn record_failure(&mut self, now_ms: u64) {
        let delay_index = match *self {
            Self::Retry { delay_index, .. } => (delay_index + 1).min(RETRY_DELAYS_MS.len() - 1),
            _ => 0,
        };
        *self = Self::Retry {
            delay_index,
            at_ms: now_ms.saturating_add(RETRY_DELAYS_MS[delay_index]),
        };
    }

    pub(crate) fn deadline(
        self,
        now_ms: u64,
        scheduled_at_ms: impl FnOnce() -> u64,
    ) -> CatalogRefreshDeadline {
        let (at_ms, kind) = match self {
            Self::Startup => (now_ms, CatalogRefreshKind::Startup),
            Self::Retry { at_ms, .. } => (at_ms, CatalogRefreshKind::Retry),
            Self::Scheduled => (scheduled_at_ms(), CatalogRefreshKind::Scheduled),
        };
        CatalogRefreshDeadline { at_ms, kind }
    }
}

pub(crate) fn cache_is_stale(
    fetched_at_ms: u64,
    stale: bool,
    now_ms: u64,
    max_age_ms: u64,
) -> bool {
    stale || fetched_at_ms == 0 || now_ms.saturating_sub(fetched_at_ms) >= max_age_ms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_and_backoff_take_precedence_over_the_cache_deadline() {
        let mut schedule = RefreshSchedule::default();
        let now = 10_000;
        assert_eq!(
            schedule.deadline(now, || 0),
            CatalogRefreshDeadline {
                at_ms: now,
                kind: CatalogRefreshKind::Startup
            }
        );
        for delay in [300_000, 1_800_000, 7_200_000, 7_200_000] {
            schedule.record_failure(now);
            assert_eq!(
                schedule.deadline(now, || 0),
                CatalogRefreshDeadline {
                    at_ms: now + delay,
                    kind: CatalogRefreshKind::Retry
                }
            );
        }
        schedule = RefreshSchedule::Scheduled;
        assert_eq!(
            schedule.deadline(now, || now + 60_000),
            CatalogRefreshDeadline {
                at_ms: now + 60_000,
                kind: CatalogRefreshKind::Scheduled
            }
        );
        schedule.record_failure(now);
        assert_eq!(schedule.deadline(now, || 0).at_ms, now + 300_000);
        schedule.record_failure(u64::MAX - 1);
        assert_eq!(schedule.deadline(now, || 0).at_ms, u64::MAX);
    }

    #[test]
    fn cache_freshness_requires_a_timestamp_and_no_stale_marker() {
        assert!(cache_is_stale(0, false, 5, 10));
        assert!(cache_is_stale(100, true, 100, 10));
        assert!(!cache_is_stale(100, false, 99, 10));
        assert!(!cache_is_stale(100, false, 109, 10));
        assert!(cache_is_stale(100, false, 110, 10));
    }
}
