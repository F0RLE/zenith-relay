use super::{QuotaSnapshot, QuotaWindowKind};
use serde::{Deserialize, Serialize};

pub const FULL_QUOTA_BASIS_POINTS: u16 = 10_000;
const LIMIT_STEP_BASIS_POINTS: u16 = 10;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountQuotaWindow {
    FiveHours,
    Week,
}

impl AccountQuotaWindow {
    const ALL: [Self; 2] = [Self::FiveHours, Self::Week];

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

    pub fn is_unlimited(&self) -> bool {
        self.five_hours.is_none() && self.week.is_none()
    }

    pub(crate) fn blocks(
        self,
        evidence: AccountQuotaEvidence,
        now_ms: u64,
        stale_after_ms: u64,
    ) -> bool {
        AccountQuotaWindow::ALL.into_iter().any(|window| {
            let limit = self.basis_points(window);
            limit < FULL_QUOTA_BASIS_POINTS
                && evidence
                    .confirmed_until(window, now_ms, stale_after_ms)
                    .and_then(|_| evidence.reading(window)?.available)
                    .is_none_or(|available| FULL_QUOTA_BASIS_POINTS - available >= limit)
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
    pub excel_bps: bool,
}

impl LinkedAccountQuotaEvidence {
    /// Pick one reader at the time of use; its windows may expire independently.
    pub fn preferred(readers: &[Self], now_ms: u64, stale_after_ms: u64) -> Option<&Self> {
        readers
            .iter()
            .filter_map(|reader| Some((reader, reader.rank(now_ms, stale_after_ms)?)))
            .max_by(|(left, left_rank), (right, right_rank)| {
                left_rank
                    .cmp(right_rank)
                    .then_with(|| right.source_account_id.cmp(&left.source_account_id))
            })
            .map(|(reader, _)| reader)
    }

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
            self.excel_bps && exhausted,
            complete,
            self.excel_bps,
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

    pub fn with_source_expiry(mut self, expires_at_ms: u64) -> Self {
        self.source_expires_at_ms = Some(expires_at_ms);
        self
    }

    fn reading(self, window: AccountQuotaWindow) -> Option<AccountQuotaReading> {
        match window {
            AccountQuotaWindow::FiveHours => self.five_hours,
            AccountQuotaWindow::Week => self.week,
        }
    }

    pub fn confirmed_until(
        self,
        window: AccountQuotaWindow,
        now_ms: u64,
        stale_after_ms: u64,
    ) -> Option<u64> {
        let until = self
            .reading(window)?
            .valid_until(now_ms, stale_after_ms)?
            .min(self.source_expires_at_ms.unwrap_or(u64::MAX));
        (now_ms < until).then_some(until)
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

impl AccountQuotaReading {
    fn valid_until(self, now_ms: u64, stale_after_ms: u64) -> Option<u64> {
        self.available
            .filter(|value| *value <= FULL_QUOTA_BASIS_POINTS)?;
        let until_ms = self
            .observed_at_ms
            .saturating_add(stale_after_ms)
            .saturating_add(1)
            .min(self.reset_at_ms.unwrap_or(u64::MAX));
        (self.observed_at_ms != 0 && self.observed_at_ms <= now_ms && now_ms < until_ms)
            .then_some(until_ms)
    }
}

#[cfg(test)]
mod tests;
