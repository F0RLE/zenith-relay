//! Observational analytics, isolated from quota admission, routing and billing.
use super::{
    Connection, ErrorCode, LocalPoolError, Result, TelemetryDb, db_error, params, sql_u64,
};
use rusqlite::{OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use zenith_relay_core::quota::QuotaWindow;

mod projection;
mod report;
mod repricing;
#[cfg(test)]
mod tests;
mod workload;

#[cfg(test)]
use crate::local_pool::models::WeeklyCapacityCoverage;

#[cfg(test)]
pub(super) use projection::PROJECTION_SQL;
pub(crate) use report::{WeeklyCapacityQuery, WeeklyCapacityReport};

pub(super) const HOUR_MS: u64 = 3_600_000;
pub(super) const DAY_MS: u64 = 24 * HOUR_MS;
pub(super) const HISTORY_RETENTION_MS: u64 = 30 * DAY_MS;
pub(super) const MAX_ANCHOR_AGE: u64 = 3 * DAY_MS;
const MIN_CONSUMED: u16 = 500;
const MAX_LEDGERS: usize = 512;
const MAX_HISTORY: usize = 50_000;

pub(crate) struct CapacityObservation<'a> {
    /// Already hashed provider account/workspace identity, not an email or token.
    pub ledger: &'a str,
    pub account_ids: &'a [String],
    pub plan: &'a str,
    pub window: &'a QuotaWindow,
    pub pricing_revision: &'a str,
    pub now_ms: u64,
    pub relay_only_since_ms: u64,
}

impl CapacityObservation<'_> {
    pub(crate) fn usable_weekly_source(plan: &str, window: &QuotaWindow, now_ms: u64) -> bool {
        let plan = plan.trim();
        !plan.is_empty()
            && !plan.eq_ignore_ascii_case("unknown")
            && window
                .window_minutes
                .is_some_and(|minutes| (6 * 1440..=8 * 1440).contains(&minutes))
            && window.available_basis_points.is_some_and(|bp| bp <= 10_000)
            && window
                .window_start_ms
                .is_some_and(|start| start <= window.observed_at_ms)
            && window.reset_at_ms.is_some_and(|reset| reset > now_ms)
            && now_ms
                .checked_sub(window.observed_at_ms)
                .is_some_and(|age| age < MAX_ANCHOR_AGE)
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Anchor {
    account_ids: Vec<String>,
    plan: String,
    pricing_revision: String,
    members: String,
    window: QuotaWindow,
    from_ms: u64,
    remaining: u16,
    /// Current-price projection, separate from the as-observed history.
    /// Missing on legacy anchors; the background collector upgrades it once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    calibration: Option<Calibration>,
}

impl Anchor {
    fn settled_consumption(&self, next: &Self) -> Option<u16> {
        let consumed = self.remaining.saturating_sub(next.remaining);
        (consumed >= MIN_CONSUMED
            && next.window.observed_at_ms.saturating_sub(self.from_ms) >= 60_000)
            .then_some(consumed)
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct Calibration {
    sample: Option<Measurement>,
    valid: bool,
    // Legacy price changes could move the baseline without consuming quota.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    legacy_pricing_baseline_ms: Option<u64>,
}

impl Calibration {
    fn paired_sample(&self, baseline_ms: u64) -> Option<&Measurement> {
        self.sample
            .as_ref()
            .filter(|sample| self.legacy_pricing_baseline_ms.unwrap_or(sample.at_ms) == baseline_ms)
    }
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CapacityEventKind {
    Reset,
    PlanChanged,
    PricingChanged,
    Discontinuity,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Measurement {
    ledger: String,
    account_ids: Vec<String>,
    at_ms: u64,
    from_ms: u64,
    reset_at_ms: u64,
    plan: String,
    pricing_revision: String,
    consumed: u16,
    micro_usd: Option<u64>,
    #[serde(default = "full_pricing_coverage")]
    pricing_coverage_basis_points: u16,
    workload: Option<workload::Workload>,
    event: Option<CapacityEventKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    usage_fingerprint: Option<String>,
}

fn full_pricing_coverage() -> u16 {
    10_000
}

pub(super) fn fingerprint(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

fn json_error(_: serde_json::Error) -> LocalPoolError {
    LocalPoolError::new(ErrorCode::Io, "Invalid weekly capacity record")
}

fn stored_anchor(connection: &Connection, ledger: &str) -> Result<Option<String>> {
    connection
        .query_row(
            "SELECT payload_json FROM weekly_capacity_anchors WHERE account_id = ?1",
            [ledger],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_error)
}

pub(super) fn prune_expired(transaction: &Transaction<'_>, now_ms: u64) -> Result<usize> {
    let removed = prune_history(transaction, now_ms)?;
    transaction
        .execute(
            "DELETE FROM weekly_capacity_anchors WHERE observed_at_ms < ?1",
            [sql_u64(now_ms.saturating_sub(MAX_ANCHOR_AGE))],
        )
        .map_err(db_error)?;
    Ok(removed)
}

fn prune_history(transaction: &Transaction<'_>, now_ms: u64) -> Result<usize> {
    transaction
        .execute(
            "DELETE FROM weekly_capacity_history WHERE observed_at_ms < ?1",
            [sql_u64(now_ms.saturating_sub(HISTORY_RETENTION_MS))],
        )
        .map_err(db_error)
}

impl TelemetryDb {
    pub(crate) fn weekly_capacity_revision(&self) -> u64 {
        self.capacity_revision
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn mark_weekly_capacity_changed(&self) {
        self.capacity_revision
            .fetch_add(1, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn observe_weekly_capacity(
        &self,
        observation: CapacityObservation<'_>,
        catalog: &zenith_relay_core::pricing::PricingCatalog,
        pricing: &zenith_relay_core::pricing::PricingContext,
    ) -> Result<()> {
        let CapacityObservation {
            ledger,
            account_ids,
            plan,
            window,
            pricing_revision,
            now_ms,
            relay_only_since_ms,
        } = observation;
        let plan = plan.trim().to_ascii_lowercase();
        let (Some(remaining), Some(reset_at_ms)) =
            (window.available_basis_points, window.reset_at_ms)
        else {
            return Ok(());
        };
        if account_ids.is_empty()
            || account_ids.len() > MAX_LEDGERS
            || window.observed_at_ms <= relay_only_since_ms
            || !CapacityObservation::usable_weekly_source(&plan, window, now_ms)
            || now_ms - window.observed_at_ms > DAY_MS
        {
            return Ok(());
        }
        let revision = fingerprint(pricing_revision);
        let members = fingerprint(&account_ids.join("\0"));
        let identity =
            fingerprint(&serde_json::to_string(&(plan.as_str(), window)).map_err(json_error)?);
        let stamp = (
            window.observed_at_ms,
            identity,
            revision.clone(),
            members.clone(),
        );
        // Repeated state events never re-query usage or rewrite observations.
        if self
            .capacity_seen
            .lock()
            .map_err(super::lock_error)?
            .get(ledger)
            == Some(&stamp)
        {
            return Ok(());
        }
        // Grouping several days of sends must not hold up request recording.
        // Pin anchor and usage to one WAL read snapshot, then fence the commit.
        let connection = self.lock_report_connection()?;
        let previous_json = stored_anchor(&connection, ledger)?;
        let previous = previous_json
            .as_deref()
            .map(serde_json::from_str::<Anchor>)
            .transpose()
            .map_err(json_error)?;
        let fresh = Anchor {
            account_ids: account_ids.to_vec(),
            plan: plan.clone(),
            pricing_revision: revision.clone(),
            members: members.clone(),
            window: window.clone(),
            from_ms: window.observed_at_ms,
            remaining,
            calibration: Some(Calibration::default()),
        };
        let mut next = fresh.clone();
        let mut measurement = None;
        let mut calibration_changed = false;
        if let Some(previous) = previous.filter(|anchor| anchor.from_ms > relay_only_since_ms) {
            if window.observed_at_ms < previous.window.observed_at_ms {
                return Ok(());
            }
            if window.observed_at_ms == previous.window.observed_at_ms
                && previous.plan == plan
                && previous.pricing_revision == revision
                && previous.members == members
                && previous.window == *window
                && previous.calibration.is_some()
            {
                drop(connection);
                let connection = self.lock_connection()?;
                if stored_anchor(&connection, ledger)? == previous_json {
                    self.remember_capacity(ledger, stamp)?;
                }
                return Ok(());
            }
            if previous.members != members && previous.plan == plan && previous.window == *window {
                // Rebinding usage starts a fresh anchor without replacing a
                // historical point at this unchanged provider observation.
                calibration_changed = true;
            } else if let Some(event) = discontinuity(&previous, &fresh) {
                measurement = Some(Measurement {
                    ledger: ledger.to_owned(),
                    account_ids: account_ids.to_vec(),
                    at_ms: window.observed_at_ms,
                    from_ms: window.observed_at_ms,
                    reset_at_ms,
                    plan: plan.clone(),
                    pricing_revision: revision.clone(),
                    consumed: 0,
                    micro_usd: None,
                    pricing_coverage_basis_points: 0,
                    workload: None,
                    event: Some(event),
                    usage_fingerprint: None,
                });
            } else {
                // A catalog refresh changes valuation, not the observed quota
                // interval. Reprice in this worker, never in a UI snapshot.
                calibration_changed =
                    previous.pricing_revision != revision || previous.calibration.is_none();
                next.calibration = if calibration_changed {
                    Some(repricing::refresh(
                        &connection,
                        ledger,
                        &previous,
                        &fresh,
                        now_ms,
                        catalog,
                        pricing,
                    )?)
                } else {
                    previous.calibration.clone()
                };
                if let Some(consumed) = previous.settled_consumption(&fresh) {
                    // Adjacent intervals must not count the same second twice. The
                    // retained usage clock has second precision, not request-start precision.
                    let from_ms = (previous.from_ms / 1000 + 1) * 1000;
                    let priced = workload::measure(
                        &connection,
                        account_ids,
                        from_ms,
                        window.observed_at_ms,
                        catalog,
                        pricing,
                    )?;
                    if let Some(priced) = priced {
                        let capacity = u128::from(priced.cost) * 10_000 / u128::from(consumed);
                        if let Ok(capacity) = u64::try_from(capacity)
                            && capacity > 0
                            && capacity <= 9_007_199_254_740_991
                        {
                            measurement = Some(Measurement {
                                ledger: ledger.to_owned(),
                                account_ids: account_ids.to_vec(),
                                at_ms: window.observed_at_ms,
                                from_ms: previous.from_ms,
                                reset_at_ms,
                                plan: plan.clone(),
                                pricing_revision: revision.clone(),
                                consumed,
                                micro_usd: Some(capacity),
                                pricing_coverage_basis_points: priced.pricing_coverage_basis_points,
                                workload: Some(priced.workload),
                                event: None,
                                usage_fingerprint: Some(priced.usage_fingerprint),
                            });
                        }
                    }
                    // A completed drop without a paired sample retires the current estimate.
                    if measurement.is_none() {
                        calibration_changed |= next
                            .calibration
                            .as_ref()
                            .is_some_and(|calibration| calibration.sample.is_some());
                        next.calibration = Some(Calibration::default());
                    }
                } else {
                    next.from_ms = previous.from_ms;
                    next.remaining = previous.remaining;
                }
            }
        }
        if let Some(sample) = &measurement {
            next.calibration = Some(Calibration {
                sample: sample.event.is_none().then(|| sample.clone()),
                valid: sample.event.is_none(),
                legacy_pricing_baseline_ms: None,
            });
        }
        drop(connection);
        let mut connection = self.lock_connection()?;
        // A concurrent history clear or newer observer owns the baseline now.
        // Never resurrect its removed observations from our older read snapshot.
        if stored_anchor(&connection, ledger)? != previous_json {
            return Ok(());
        }
        let transaction = connection.transaction().map_err(db_error)?;
        transaction.execute(
            "INSERT INTO weekly_capacity_anchors(account_id, observed_at_ms, payload_json) VALUES (?1, ?2, ?3)
             ON CONFLICT(account_id) DO UPDATE SET observed_at_ms = excluded.observed_at_ms, payload_json = excluded.payload_json",
            params![ledger, sql_u64(window.observed_at_ms), serde_json::to_string(&next).map_err(json_error)?],
        ).map_err(db_error)?;
        let changed = measurement.is_some() || calibration_changed;
        if let Some(measurement) = measurement {
            transaction.execute(
                "INSERT INTO weekly_capacity_history(account_id, observed_at_ms, payload_json) VALUES (?1, ?2, ?3)
                 ON CONFLICT(account_id, observed_at_ms) DO UPDATE SET payload_json = excluded.payload_json",
                params![ledger, sql_u64(window.observed_at_ms), serde_json::to_string(&measurement).map_err(json_error)?],
            ).map_err(db_error)?;
            prune_history(&transaction, now_ms)?;
            transaction.execute(
                "DELETE FROM weekly_capacity_history WHERE (account_id, observed_at_ms) IN
                 (SELECT account_id, observed_at_ms FROM weekly_capacity_history ORDER BY observed_at_ms DESC LIMIT -1 OFFSET ?1)",
                [MAX_HISTORY as i64],
            ).map_err(db_error)?;
        }
        transaction.execute(
            "DELETE FROM weekly_capacity_anchors WHERE account_id IN
             (SELECT account_id FROM weekly_capacity_anchors ORDER BY observed_at_ms DESC LIMIT -1 OFFSET ?1)",
            [MAX_LEDGERS as i64],
        ).map_err(db_error)?;
        transaction.commit().map_err(db_error)?;
        if changed {
            self.mark_weekly_capacity_changed();
        }
        self.remember_capacity(ledger, stamp)
    }

    fn remember_capacity(&self, ledger: &str, stamp: (u64, String, String, String)) -> Result<()> {
        let mut seen = self.capacity_seen.lock().map_err(super::lock_error)?;
        if seen.len() >= MAX_LEDGERS && !seen.contains_key(ledger) {
            seen.clear();
        }
        seen.insert(ledger.to_owned(), stamp);
        Ok(())
    }
}

fn discontinuity(previous: &Anchor, next: &Anchor) -> Option<CapacityEventKind> {
    if previous.plan != next.plan {
        return Some(CapacityEventKind::PlanChanged);
    }
    if previous.window.provider_cycle_id.is_some()
        && next.window.provider_cycle_id.is_some()
        && previous.window.provider_cycle_id != next.window.provider_cycle_id
        || next
            .window
            .window_start_ms
            .is_some_and(|start| start >= previous.window.reset_at_ms.unwrap_or(u64::MAX))
    {
        return Some(CapacityEventKind::Reset);
    }
    if previous.window.kind != next.window.kind
        || previous.window.window_minutes != next.window.window_minutes
        || previous.window.provider_cycle_id != next.window.provider_cycle_id
        || previous
            .window
            .window_start_ms
            .unwrap_or(0)
            .abs_diff(next.window.window_start_ms.unwrap_or(0))
            > 120_000
        || previous
            .window
            .reset_at_ms
            .unwrap_or(0)
            .abs_diff(next.window.reset_at_ms.unwrap_or(0))
            > 120_000
        || next.remaining > previous.window.available_basis_points.unwrap_or(0)
    {
        return Some(CapacityEventKind::Discontinuity);
    }
    if previous.members != next.members
        || (next.window.observed_at_ms == previous.window.observed_at_ms
            && next.window != previous.window)
        || next.window.observed_at_ms.saturating_sub(previous.from_ms) > MAX_ANCHOR_AGE
    {
        return Some(CapacityEventKind::Discontinuity);
    }
    None
}
