use super::Store;
use crate::auth::local_accounts::pool::can_display_linked_quota;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use uuid::Uuid;
use zenith_relay_core::{
    accounts::linked_quota::{shares_quota, uses_linked_quota},
    protocol::{
        QuotaWindowUsage, WEEKLY_CAPACITY_MAX_AGE_MS, WeeklyValueCalibration, linked_weekly_ledger,
        same_weekly_capacity_cycle, settled_weekly_consumption, weekly_capacity_micro_usd,
        weekly_capacity_source,
    },
    providers::chatgpt::credit_balance_key,
    quota::QuotaWindow,
};

const MAX_RECENT_SENDS: usize = 16_384;

pub(super) struct Send {
    pub binding: Uuid,
    pub at: u64,
    pub cost: Option<u64>,
    pub revision: Option<String>,
}

#[derive(Default)]
pub(super) struct Forecasts {
    pub by_account: BTreeMap<Uuid, String>,
    pub values: BTreeMap<String, QuotaWindowUsage>,
}

#[derive(Default)]
pub(super) struct Inputs {
    by_account: BTreeMap<Uuid, String>,
    ledgers: BTreeMap<String, Ledger>,
}

#[derive(Default)]
struct Ledger {
    members: BTreeSet<Uuid>,
    source: Option<(String, QuotaWindow)>,
}

impl Inputs {
    pub(super) fn from_store(store: &Store, now: u64) -> Self {
        let mut result = Self::default();
        let accounts: HashMap<_, _> = store
            .accounts
            .iter()
            .filter(|row| row.trash.is_none())
            .map(|row| (row.id, row))
            .collect();
        for (&id, row) in &accounts {
            if !shares_quota(row.method) {
                continue;
            }
            let Some(key) = row
                .stored_credential()
                .filter(|grant| grant.has_oauth())
                .and_then(|grant| credit_balance_key(grant.provider_account_id()?))
                .map(hex::encode)
            else {
                continue;
            };
            result.by_account.insert(id, key.clone());
            let ledger = result.ledgers.entry(key).or_default();
            ledger.members.insert(row.operating.binding);
            let op = &row.operating;
            if row.state(now) == "connected"
                && can_display_linked_quota(row)
                && let Some(plan) = row.observed_plan()
                && let Some(window) = weekly_capacity_source(plan, &op.quota, now)
                && ledger
                    .source
                    .as_ref()
                    .is_none_or(|(_, previous)| window.observed_at_ms > previous.observed_at_ms)
            {
                ledger.source = Some((plan.trim().to_ascii_lowercase(), window.clone()));
            }
        }
        // Only verified native workspace IDs establish a ledger. An explicit
        // route group can attribute its SIWC usage, but never an SIWC window.
        for group in &store.routes {
            let ids: Vec<_> = group
                .account_ids
                .iter()
                .filter_map(|id| Uuid::parse_str(id).ok())
                .collect();
            let Some(key) =
                linked_weekly_ledger(ids.iter().filter_map(|id| result.by_account.get(id)))
                    .cloned()
            else {
                continue;
            };
            for id in ids {
                if let Some(row) = accounts.get(&id)
                    && uses_linked_quota(row.method)
                    && row
                        .registration
                        .as_ref()
                        .is_some_and(|grant| grant.plan_use_enabled())
                {
                    result.by_account.insert(id, key.clone());
                    result
                        .ledgers
                        .get_mut(&key)
                        .expect("known ledger")
                        .members
                        .insert(row.operating.binding);
                }
            }
        }
        result
    }
}

pub(super) struct Tracker {
    recent: VecDeque<Send>,
    covered_after: u64,
    ledgers: BTreeMap<String, Anchor>,
}

struct Anchor {
    members: BTreeSet<Uuid>,
    plan: String,
    revision: String,
    baseline: QuotaWindow,
    latest: QuotaWindow,
    sample: Option<WeeklyValueCalibration>,
}

impl Tracker {
    pub(super) fn new(started: u64) -> Self {
        Self {
            recent: VecDeque::new(),
            covered_after: started,
            ledgers: BTreeMap::new(),
        }
    }

    pub(super) fn update(
        &mut self,
        inputs: Inputs,
        pending: VecDeque<Send>,
        dropped_through: u64,
        revision: Option<&str>,
        now: u64,
    ) -> Forecasts {
        self.covered_after = self
            .covered_after
            .max(dropped_through)
            .max(now.saturating_sub(WEEKLY_CAPACITY_MAX_AGE_MS));
        for send in pending {
            if self
                .recent
                .back()
                .is_some_and(|previous| previous.at > send.at)
            {
                self.covered_after = self.covered_after.max(self.recent.back().unwrap().at);
                self.recent.clear();
            }
            self.recent.push_back(send);
        }
        while self.recent.len() > MAX_RECENT_SENDS
            || self
                .recent
                .front()
                .is_some_and(|send| send.at <= self.covered_after)
        {
            if let Some(send) = self.recent.pop_front() {
                self.covered_after = self.covered_after.max(send.at);
            }
        }
        let mut forecasts = Forecasts {
            by_account: inputs.by_account,
            values: BTreeMap::new(),
        };
        self.ledgers
            .retain(|key, _| inputs.ledgers.contains_key(key));
        let Some(revision) = revision else {
            self.ledgers.clear();
            return forecasts;
        };
        for (key, ledger) in inputs.ledgers {
            let Some((plan, window)) = ledger.source else {
                self.ledgers.remove(&key);
                continue;
            };
            let previous = self.ledgers.remove(&key);
            let mut anchor = previous
                .filter(|previous| {
                    previous.members == ledger.members
                        && previous.plan == plan
                        && previous.revision == revision
                        && same_weekly_capacity_cycle(&previous.latest, &window)
                        && (previous.latest == window
                            || previous.latest.observed_at_ms < window.observed_at_ms)
                })
                .unwrap_or_else(|| Anchor {
                    members: ledger.members,
                    plan,
                    revision: revision.to_owned(),
                    baseline: window.clone(),
                    latest: window.clone(),
                    sample: None,
                });
            if anchor.baseline.observed_at_ms < self.covered_after {
                anchor.sample = None;
                anchor.baseline = window.clone();
            } else if let Some(consumed) = settled_weekly_consumption(
                anchor.baseline.available_basis_points.unwrap_or_default(),
                anchor.baseline.observed_at_ms,
                &window,
            ) {
                anchor.sample = self.measure(&anchor, &window, consumed, revision);
                anchor.baseline = window.clone();
            }
            if let Some(calibration) = anchor
                .sample
                .as_ref()
                .filter(|sample| sample.valid_until_ms > now)
                && let Some(value) = QuotaWindowUsage::from_window(&key, &window, calibration)
            {
                forecasts.values.insert(key.clone(), value);
            }
            anchor.latest = window;
            self.ledgers.insert(key, anchor);
        }
        forecasts
    }

    fn measure(
        &self,
        anchor: &Anchor,
        window: &QuotaWindow,
        consumed: u16,
        revision: &str,
    ) -> Option<WeeklyValueCalibration> {
        let start = anchor.baseline.observed_at_ms;
        let at = window.observed_at_ms;
        let mut cost = 0_u64;
        let first = self.recent.partition_point(|send| send.at <= start);
        for send in self
            .recent
            .iter()
            .skip(first)
            .take_while(|send| send.at <= at)
        {
            if !anchor.members.contains(&send.binding) {
                continue;
            }
            if send.revision.as_deref() != Some(revision) {
                return None;
            }
            cost = cost.checked_add(send.cost?)?;
        }
        let capacity = weekly_capacity_micro_usd(cost, consumed)?;
        Some(WeeklyValueCalibration {
            profile_id: "local-observed-interval".into(),
            workload: "text".into(),
            cache_band: None,
            output_band: None,
            median_micro_usd: Some(capacity),
            low_micro_usd: capacity,
            high_micro_usd: capacity,
            account_count: 1,
            profile_count: 1,
            pricing_coverage_basis_points: 10_000,
            observed_at_ms: at,
            valid_until_ms: window
                .reset_at_ms?
                .min(start.saturating_add(WEEKLY_CAPACITY_MAX_AGE_MS)),
        })
    }
}

#[cfg(test)]
mod tests;
