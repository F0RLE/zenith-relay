use super::{QuotaSnapshot, QuotaWindowKind};
use serde::{Deserialize, Serialize};
use std::borrow::Borrow;

pub const FULL_QUOTA_BASIS_POINTS: u16 = 10_000;
/// Conservative mode keeps at least this reserve below provider limits even
/// when an account has no explicit operator quota limit.
pub const CONSERVATIVE_QUOTA_LIMIT_BASIS_POINTS: u16 = 9_000;
const LIMIT_STEP_BASIS_POINTS: u16 = 10;

#[derive(Clone, Copy)]
pub enum QuotaEditPolicy {
    AllowExistingAdjustment,
    RequireFreshEvidence,
}

impl QuotaEditPolicy {
    /// Apply after checking the saved value. Clearing a cap must still work
    /// after the reader disappears. Never ignore an explicitly pinned reader.
    pub fn needs_confirmation(self, previous: u16, next: u16, pinned: bool) -> bool {
        next != previous
            && next < FULL_QUOTA_BASIS_POINTS
            && (matches!(self, Self::RequireFreshEvidence)
                || previous == FULL_QUOTA_BASIS_POINTS
                || pinned)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountQuotaWindow {
    FiveHours,
    Week,
}

impl AccountQuotaWindow {
    pub(crate) const ALL: [Self; 2] = [Self::FiveHours, Self::Week];

    fn minutes(self) -> u32 {
        match self {
            Self::FiveHours => 300,
            Self::Week => 10_080,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountQuotaLimits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    five_hours: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    week: Option<u16>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccountQuotaLimitUpdateError {
    Changed,
    Invalid(&'static str),
}

impl AccountQuotaLimits {
    pub fn basis_points(self, window: AccountQuotaWindow) -> u16 {
        match window {
            AccountQuotaWindow::FiveHours => self.five_hours,
            AccountQuotaWindow::Week => self.week,
        }
        .unwrap_or(FULL_QUOTA_BASIS_POINTS)
    }

    pub fn set_basis_points(
        &mut self,
        window: AccountQuotaWindow,
        limit: u16,
    ) -> Result<(), &'static str> {
        if limit > FULL_QUOTA_BASIS_POINTS || !limit.is_multiple_of(LIMIT_STEP_BASIS_POINTS) {
            return Err("quota limit must be between 0 and 100% in 0.1% steps");
        }
        let cap = (limit < FULL_QUOTA_BASIS_POINTS).then_some(limit);
        match window {
            AccountQuotaWindow::FiveHours => self.five_hours = cap,
            AccountQuotaWindow::Week => self.week = cap,
        }
        Ok(())
    }

    /// Check the displayed limit before proposing a change. No-op saves need no quota proof.
    pub fn checked_update(
        self,
        window: AccountQuotaWindow,
        expected: u16,
        proposed: u16,
    ) -> Result<Option<Self>, AccountQuotaLimitUpdateError> {
        if self.basis_points(window) != expected {
            return Err(AccountQuotaLimitUpdateError::Changed);
        }
        let mut next = self;
        next.set_basis_points(window, proposed)
            .map_err(AccountQuotaLimitUpdateError::Invalid)?;
        Ok((next != self).then_some(next))
    }

    pub fn is_unlimited(&self) -> bool {
        self.five_hours.is_none() && self.week.is_none()
    }

    /// Intersect each window's usable limit with an internal ceiling. Stricter
    /// saved limits stay intact; an unlimited window becomes bounded.
    pub fn with_upper_bound(self, limit: u16) -> Self {
        let cap = limit.min(FULL_QUOTA_BASIS_POINTS);
        if cap == FULL_QUOTA_BASIS_POINTS {
            return self;
        }
        let bounded =
            |current: Option<u16>| Some(current.unwrap_or(FULL_QUOTA_BASIS_POINTS).min(cap));
        Self {
            five_hours: bounded(self.five_hours),
            week: bounded(self.week),
        }
    }

    pub(crate) fn blocks(
        self,
        evidence: AccountQuotaEvidence,
        now_ms: u64,
        stale_after_ms: u64,
    ) -> bool {
        self.spendable_windows(evidence, now_ms, stale_after_ms)
            .any(|(margin, _)| margin == 0)
    }

    // Serialize the last percentage point before an operator's reserve.
    // This limits concurrent exposure, not the unknown cost of one response.
    pub(crate) fn guarded_observation(
        self,
        evidence: AccountQuotaEvidence,
        now_ms: u64,
        stale_after_ms: u64,
    ) -> Option<u64> {
        self.spendable_windows(evidence, now_ms, stale_after_ms)
            .filter_map(|(margin, at)| (1..=100).contains(&margin).then_some(at))
            .min()
    }

    fn spendable_windows(
        self,
        evidence: AccountQuotaEvidence,
        now_ms: u64,
        stale_after_ms: u64,
    ) -> impl Iterator<Item = (u16, u64)> {
        AccountQuotaWindow::ALL
            .into_iter()
            .filter_map(move |window| {
                let reserve = FULL_QUOTA_BASIS_POINTS.saturating_sub(self.basis_points(window));
                if reserve == 0 {
                    return None;
                }
                let reading = evidence
                    .confirmed_until(window, now_ms, stale_after_ms)
                    .and_then(|_| evidence.reading(window));
                Some(reading.map_or((0, 0), |reading| {
                    let margin = reading
                        .available
                        .unwrap_or_default()
                        .saturating_sub(reserve);
                    (margin, reading.observed_at_ms)
                }))
            })
    }

    pub fn controls(
        self,
        evidence: AccountQuotaEvidence,
        allow_new: bool,
        now_ms: u64,
        stale_after_ms: u64,
    ) -> Vec<AccountQuotaLimitControl> {
        AccountQuotaWindow::ALL
            .into_iter()
            .filter_map(|window| {
                let basis_points = self.basis_points(window);
                let reading = evidence.reading(window);
                let confirmed_until_ms = allow_new
                    .then(|| evidence.confirmed_until(window, now_ms, stale_after_ms))
                    .flatten();
                (basis_points < FULL_QUOTA_BASIS_POINTS || confirmed_until_ms.is_some()).then_some(
                    AccountQuotaLimitControl {
                        window,
                        slot: reading.map(|reading| reading.slot),
                        basis_points,
                        confirmed_until_ms,
                    },
                )
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountQuotaLimitControl {
    pub window: AccountQuotaWindow,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<QuotaWindowKind>,
    pub basis_points: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmed_until_ms: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinkedAccountQuotaEvidence {
    pub source_account_id: String,
    pub windows: AccountQuotaEvidence,
    pub authoritative: bool,
}

impl LinkedAccountQuotaEvidence {
    fn rank(&self, now_ms: u64, stale_after_ms: u64) -> Option<(bool, bool, bool, u64)> {
        let mut exhausted = false;
        let mut complete = true;
        let mut oldest = None::<u64>;
        for window in AccountQuotaWindow::ALL {
            let Some(reading) = self.windows.reading(window) else {
                continue;
            };
            if self
                .windows
                .confirmed_until(window, now_ms, stale_after_ms)
                .is_some()
            {
                exhausted |= reading.available == Some(0);
                oldest = Some(oldest.map_or(reading.observed_at_ms, |time| {
                    time.min(reading.observed_at_ms)
                }));
            } else {
                complete = false;
            }
        }
        Some((
            self.authoritative && exhausted,
            complete,
            self.authoritative,
            oldest?,
        ))
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountQuotaEvidence {
    five_hours: Option<AccountQuotaReading>,
    week: Option<AccountQuotaReading>,
    #[serde(default)]
    reported_base_quota: bool,
    #[serde(skip)]
    source_expires_at_ms: Option<u64>,
}

impl AccountQuotaEvidence {
    pub fn from_snapshot(snapshot: &QuotaSnapshot) -> Self {
        let reading = |window: AccountQuotaWindow| {
            let mut matches = snapshot
                .standard_windows()
                .filter(|reported| reported.window_minutes == Some(window.minutes()));
            let source = matches.next()?;
            // Two windows of the same duration do not identify one allowance.
            matches.next().is_none().then_some(AccountQuotaReading {
                slot: source.kind,
                available: source
                    .available_basis_points
                    .filter(|remaining| *remaining <= FULL_QUOTA_BASIS_POINTS),
                observed_at_ms: source.observed_at_ms,
                reset_at_ms: source.reset_at_ms,
            })
        };
        Self {
            five_hours: reading(AccountQuotaWindow::FiveHours),
            week: reading(AccountQuotaWindow::Week),
            reported_base_quota: snapshot.has_reported_base_quota(),
            source_expires_at_ms: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.five_hours.is_none() && self.week.is_none() && !self.reported_base_quota
    }

    pub fn has_reported_base_quota(self) -> bool {
        self.reported_base_quota
    }

    /// Own reported quota wins. Otherwise pick one eligible linked reader
    /// at the time of use, without mixing windows from different grants.
    pub fn resolve_for_limits<T: Borrow<LinkedAccountQuotaEvidence>>(
        self,
        readers: impl IntoIterator<Item = T>,
        now_ms: u64,
        stale_after_ms: u64,
    ) -> (Self, Option<T>) {
        if self.has_reported_base_quota() {
            return (self, None);
        }
        let source = readers
            .into_iter()
            .filter_map(|reader| {
                let rank = reader.borrow().rank(now_ms, stale_after_ms)?;
                Some((reader, rank))
            })
            .max_by(|(left, left_rank), (right, right_rank)| {
                left_rank.cmp(right_rank).then_with(|| {
                    right
                        .borrow()
                        .source_account_id
                        .cmp(&left.borrow().source_account_id)
                })
            })
            .map(|(reader, _)| reader);
        let windows = source
            .as_ref()
            .map_or(self, |reader| reader.borrow().windows);
        (windows, source)
    }

    pub fn with_source_expiry(mut self, expires_at_ms: u64) -> Self {
        self.source_expires_at_ms = Some(expires_at_ms);
        self
    }

    pub fn source_expires_at_ms(self) -> Option<u64> {
        self.source_expires_at_ms
    }

    fn reading(self, window: AccountQuotaWindow) -> Option<AccountQuotaReading> {
        match window {
            AccountQuotaWindow::FiveHours => self.five_hours,
            AccountQuotaWindow::Week => self.week,
        }
    }

    pub(crate) fn window_changed(self, other: Self, window: AccountQuotaWindow) -> bool {
        self.reading(window) != other.reading(window)
    }

    pub(crate) fn spend_sample(self, window: AccountQuotaWindow) -> Option<(u64, u64, u64)> {
        let observed = self.reading(window)?.observed_at_ms;
        self.spend_window(window, AccountQuotaLimits::default(), observed, 0)
    }

    /// Only a uniquely identified window with a real future reset can be paced.
    /// A configured limit reserves the last part of the provider's allowance.
    pub(crate) fn spend_window(
        self,
        window: AccountQuotaWindow,
        limits: AccountQuotaLimits,
        now_ms: u64,
        stale_after_ms: u64,
    ) -> Option<(u64, u64, u64)> {
        self.confirmed_until(window, now_ms, stale_after_ms)?;
        let reading = self.reading(window)?;
        let reset = reading.reset_at_ms?;
        let reserve = FULL_QUOTA_BASIS_POINTS.saturating_sub(limits.basis_points(window));
        Some((
            u64::from(reading.available?.saturating_sub(reserve)),
            reading.observed_at_ms,
            reset,
        ))
    }

    pub fn confirmed_until(
        self,
        window: AccountQuotaWindow,
        now_ms: u64,
        stale_after_ms: u64,
    ) -> Option<u64> {
        let reading = self.reading(window)?;
        reading
            .available
            .filter(|value| *value <= FULL_QUOTA_BASIS_POINTS)?;
        super::confirmed_observation_until(
            reading.observed_at_ms,
            now_ms,
            stale_after_ms,
            reading
                .reset_at_ms
                .unwrap_or(u64::MAX)
                .min(self.source_expires_at_ms.unwrap_or(u64::MAX)),
        )
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountQuotaReading {
    slot: QuotaWindowKind,
    available: Option<u16>,
    observed_at_ms: u64,
    reset_at_ms: Option<u64>,
}

#[cfg(test)]
mod tests;
