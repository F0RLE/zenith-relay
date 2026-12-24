use super::*;
use crate::local_pool::models::WeeklyCapacityCoverage;

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WeeklyCapacityQuery {
    pub from_ms: Option<u64>,
    pub to_ms: Option<u64>,
    pub bucket_ms: Option<u64>,
    pub account_id: Option<String>,
    #[serde(skip)]
    pub linked_ids: Vec<String>,
}

impl WeeklyCapacityQuery {
    fn includes_account(&self, ids: &[String]) -> bool {
        self.account_id.as_ref().is_none_or(|id| ids.contains(id))
            || self.linked_ids.iter().any(|id| ids.contains(id))
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WeeklyCapacityReport {
    pub generated_at_ms: u64,
    pub summaries: Vec<WeeklyCapacitySummary>,
    pub models: Vec<WeeklyCapacityModel>,
    pub groups: Vec<WeeklyCapacityGroup>,
    pub events: Vec<WeeklyCapacityEvent>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WeeklyCapacityPoint {
    pub at_ms: u64,
    pub observed_at_ms: u64,
    pub sample_start_ms: u64,
    pub valid_until_ms: u64,
    pub median_micro_usd: u64,
    pub low_micro_usd: u64,
    pub high_micro_usd: u64,
    pub account_count: usize,
    pub consumed_basis_points: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WeeklyCapacityGroup {
    pub id: String,
    pub plan: String,
    pub workload: String,
    pub cache_band: u8,
    pub output_band: u8,
    pub pricing_revision: String,
    pub points: Vec<WeeklyCapacityPoint>,
    pub current: Option<WeeklyCapacityPoint>,
    pub stale: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WeeklyCapacitySummary {
    pub plan: String,
    pub points: Vec<WeeklyCapacityPoint>,
    pub current: Option<WeeklyCapacityPoint>,
    pub stale: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WeeklyCapacityModel {
    pub model: String,
    #[serde(flatten)]
    pub summary: WeeklyCapacitySummary,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WeeklyCapacityEvent {
    pub at_ms: u64,
    pub plan: String,
    pub kind: CapacityEventKind,
    pub count: usize,
}

impl TelemetryDb {
    pub(crate) fn weekly_capacity_report(
        &self,
        query: WeeklyCapacityQuery,
        now_ms: u64,
        observations: &[CapacityObservation<'_>],
        coverage: &WeeklyCapacityCoverage,
    ) -> Result<WeeklyCapacityReport> {
        let retained_since = now_ms.saturating_sub(HISTORY_RETENTION_MS);
        let from = query
            .from_ms
            .unwrap_or(retained_since)
            .clamp(retained_since, now_ms);
        let to = query.to_ms.unwrap_or(now_ms).clamp(from, now_ms);
        let bucket = if query.bucket_ms == Some(DAY_MS) {
            DAY_MS
        } else {
            HOUR_MS
        };
        let (rows, current) = {
            // Persisted capacity shares the WAL reader; usage-revision and
            // in-memory totals synchronization belongs to usage reports.
            let connection = self.lock_snapshot_connection()?;
            let mut statement = connection.prepare(
                "SELECT payload_json FROM weekly_capacity_history WHERE observed_at_ms >= ?1 AND observed_at_ms <= ?2
                 ORDER BY observed_at_ms DESC LIMIT ?3",
            ).map_err(db_error)?;
            let rows = statement
                .query_map(
                    params![sql_u64(from), sql_u64(to), MAX_HISTORY as i64],
                    |row| row.get::<_, String>(0),
                )
                .map_err(db_error)?;
            let mut values = Vec::new();
            for row in rows {
                let value: Measurement =
                    serde_json::from_str(&row.map_err(db_error)?).map_err(json_error)?;
                if query.includes_account(&value.account_ids)
                    && coverage
                        .relay_only_since(&value.ledger)
                        .is_some_and(|since| value.from_ms > since)
                {
                    values.push(value);
                }
            }
            let current = if to == now_ms && !observations.is_empty() {
                let scoped = observations
                    .iter()
                    .filter(|obs| query.includes_account(obs.account_ids));
                projection::calibrated_samples(&connection, scoped)?
                    .into_values()
                    .map(|(_, sample)| sample)
                    .collect()
            } else {
                Vec::new()
            };
            (values, current)
        };
        Ok(build_report(&rows, &current, from, to, bucket, now_ms))
    }
}

pub(super) fn point(at_ms: u64, values: &[&Measurement]) -> Option<WeeklyCapacityPoint> {
    if values.is_empty() {
        return None;
    }
    let mut costs = values
        .iter()
        .filter_map(|value| value.micro_usd)
        .collect::<Vec<_>>();
    if costs.is_empty() {
        return None;
    }
    costs.sort_unstable();
    let middle = costs.len() / 2;
    let median = if costs.len() % 2 == 0 {
        ((u128::from(costs[middle - 1]) + u128::from(costs[middle])) / 2) as u64
    } else {
        costs[middle]
    };
    Some(WeeklyCapacityPoint {
        at_ms,
        observed_at_ms: values
            .iter()
            .map(|value| value.at_ms)
            .max()
            .unwrap_or(at_ms),
        sample_start_ms: values
            .iter()
            .map(|value| value.from_ms)
            .min()
            .unwrap_or(at_ms),
        valid_until_ms: values
            .iter()
            .map(|value| {
                value
                    .reset_at_ms
                    .min(value.from_ms.saturating_add(MAX_ANCHOR_AGE))
            })
            .min()
            .unwrap_or(at_ms),
        median_micro_usd: median,
        low_micro_usd: costs[(costs.len() - 1) / 10],
        high_micro_usd: costs[((costs.len() - 1) * 9).div_ceil(10)],
        account_count: costs.len(),
        consumed_basis_points: values.iter().map(|value| u64::from(value.consumed)).sum(),
    })
}

#[derive(Default)]
struct SeriesSamples<'a> {
    history: Vec<&'a Measurement>,
    current: Vec<&'a Measurement>,
}

impl<'a> SeriesSamples<'a> {
    fn add(&mut self, value: &'a Measurement, current: bool) {
        if current {
            self.current.push(value);
        } else {
            self.history.push(value);
        }
    }
}

fn build_report(
    rows: &[Measurement],
    calibrated: &[Measurement],
    from: u64,
    to: u64,
    bucket: u64,
    now: u64,
) -> WeeklyCapacityReport {
    let mut groups = BTreeMap::<_, SeriesSamples<'_>>::new();
    let mut plans = BTreeMap::<_, SeriesSamples<'_>>::new();
    let mut models = BTreeMap::<_, SeriesSamples<'_>>::new();
    let mut events =
        BTreeMap::<(u64, String, CapacityEventKind), std::collections::BTreeSet<&str>>::new();
    for (value, current) in rows
        .iter()
        .map(|v| (v, false))
        .chain(calibrated.iter().map(|v| (v, true)))
    {
        if let Some(kind) = value.event {
            if !current && (from..=to).contains(&value.at_ms) {
                let at = from + (value.at_ms - from) / bucket * bucket;
                events
                    .entry((at, value.plan.clone(), kind))
                    .or_default()
                    .insert(&value.ledger);
            }
            continue;
        }
        if value.pricing_coverage_basis_points != 10_000
            || value.micro_usd.is_none()
            || (!current && !(from..=to).contains(&value.at_ms))
        {
            continue;
        }
        let Some(workload) = &value.workload else {
            continue;
        };
        let plan = value.plan.as_str();
        plans.entry(plan).or_default().add(value, current);
        groups
            .entry((plan, workload.key.as_str(), value.pricing_revision.as_str()))
            .or_default()
            .add(value, current);
        if let Some(model) = workload.single_model() {
            models.entry((plan, model)).or_default().add(value, current);
        }
    }
    let mut result = Vec::new();
    for ((plan, key, revision), samples) in groups {
        let Some(workload) = samples
            .history
            .first()
            .or(samples.current.first())
            .and_then(|v| v.workload.as_ref())
        else {
            continue;
        };
        let summary = summarize_measurements(plan, &samples, from, bucket, now);
        result.push(WeeklyCapacityGroup {
            id: fingerprint(&format!("{plan}\0{key}\0{revision}")),
            plan: plan.to_owned(),
            workload: workload.label.clone(),
            cache_band: workload.cache_band,
            output_band: workload.output_band,
            pricing_revision: revision.to_owned(),
            points: summary.points,
            current: summary.current,
            stale: summary.stale,
        });
    }
    // Bound actual plan/model choices, not the number of price changes that fit in history.
    let mut summaries = plans
        .into_iter()
        .map(|(plan, samples)| summarize_measurements(plan, &samples, from, bucket, now))
        .collect::<Vec<_>>();
    summaries.sort_by_key(|s| report_order(s.current.as_ref(), &s.points));
    summaries.truncate(32);
    // Combine raw single-model observations, not already-aggregated workload
    // medians. Mixed-model intervals remain in the all-model plan summary.
    let mut models = models
        .into_iter()
        .map(|((plan, model), samples)| WeeklyCapacityModel {
            model: model.to_owned(),
            summary: summarize_measurements(plan, &samples, from, bucket, now),
        })
        .collect::<Vec<_>>();
    models.sort_by_key(|m| report_order(m.summary.current.as_ref(), &m.summary.points));
    models.truncate(32);
    result.sort_by_key(|g| report_order(g.current.as_ref(), &g.points));
    result.truncate(32);
    WeeklyCapacityReport {
        generated_at_ms: now,
        summaries,
        models,
        groups: result,
        events: events
            .into_iter()
            .map(|((at_ms, plan, kind), ledgers)| WeeklyCapacityEvent {
                at_ms,
                plan,
                kind,
                count: ledgers.len(),
            })
            .collect(),
    }
}

fn report_order(
    current: Option<&WeeklyCapacityPoint>,
    history: &[WeeklyCapacityPoint],
) -> std::cmp::Reverse<(bool, u64)> {
    std::cmp::Reverse((
        current.is_some(),
        current
            .into_iter()
            .chain(history.last())
            .map(|point| point.observed_at_ms)
            .max()
            .unwrap_or(0),
    ))
}

fn summarize_measurements(
    plan: &str,
    samples: &SeriesSamples<'_>,
    from: u64,
    bucket: u64,
    now: u64,
) -> WeeklyCapacitySummary {
    let mut buckets = BTreeMap::<u64, Vec<&Measurement>>::new();
    for &value in &samples.history {
        let at = from + (value.at_ms - from) / bucket * bucket;
        buckets.entry(at).or_default().push(value);
    }
    let mut current: Vec<_> = samples
        .current
        .iter()
        .copied()
        .filter(|v| {
            v.at_ms <= now && v.reset_at_ms > now && v.from_ms.saturating_add(MAX_ANCHOR_AGE) > now
        })
        .collect();
    let fresh = |v: &&Measurement| v.from_ms.saturating_add(DAY_MS) > now;
    let stale = !current.iter().any(fresh);
    if !stale {
        current.retain(fresh);
    }
    WeeklyCapacitySummary {
        plan: plan.to_owned(),
        points: buckets
            .into_iter()
            .filter_map(|(at, values)| comparable_point(at, &values))
            .collect(),
        current: comparable_point(now, &current),
        stale,
    }
}

/// A day/hour retains its last observed price revision, never a median of incompatible prices.
fn comparable_point(at: u64, values: &[&Measurement]) -> Option<WeeklyCapacityPoint> {
    let latest = values
        .iter()
        .max_by_key(|v| (v.at_ms, v.pricing_revision.as_str()))?;
    let mut ledgers = HashMap::new();
    for &value in values
        .iter()
        .filter(|v| v.pricing_revision == latest.pricing_revision)
    {
        keep_latest(&mut ledgers, value);
    }
    point(at, &ledgers.into_values().collect::<Vec<_>>())
}

fn keep_latest<'a>(values: &mut HashMap<&'a str, &'a Measurement>, value: &'a Measurement) {
    let entry = values.entry(&value.ledger).or_insert(value);
    if value.at_ms > entry.at_ms {
        *entry = value;
    }
}

#[cfg(test)]
mod tests;
