use super::*;
use crate::local_pool::error::{ErrorCode, LocalPoolError};
use std::convert::Infallible;
use zenith_relay_core::{ApiEquivalentUsage, ObservedUsageSums};

pub(super) const BUCKET_START_SQL: &str = "? + ((unixepoch(created_at) * 1000 - ?) / ?) * ?";

pub(super) type BucketParameters = [SqlValue; 4];

pub(super) fn bucket_parameters(start_ms: u64, width_ms: u64) -> BucketParameters {
    let value = |value| SqlValue::Integer(sql_u64(value));
    [
        value(start_ms),
        value(start_ms),
        value(width_ms),
        value(width_ms),
    ]
}

pub(super) struct GroupBucket {
    pub start_ms: i64,
    pub model_present: bool,
}

/// Preserve SQL SUM's signed values and NULLs until every member of the
/// target group has been merged and its price and coverage can be calculated.
#[derive(Default)]
pub(super) struct GroupCounts(Vec<Option<i64>>);

impl GroupCounts {
    fn new(columns: usize) -> Self {
        Self(vec![None; columns])
    }

    pub(super) fn empty_like(&self) -> Self {
        Self::new(self.0.len())
    }

    pub(super) fn merge(&mut self, other: &Self) -> Result<()> {
        if self.0.is_empty() {
            self.0.clone_from(&other.0);
            return Ok(());
        }
        for (sum, value) in self.0.iter_mut().zip(&other.0) {
            if let Some(value) = value {
                *sum = Some(sum.unwrap_or_default().checked_add(*value).ok_or_else(|| {
                    LocalPoolError::new(ErrorCode::Io, "Usage aggregate overflow")
                })?);
            }
        }
        Ok(())
    }

    pub(super) fn totals(&self, offset: usize) -> UsageTotals {
        if self.0.is_empty() {
            return UsageTotals::default();
        }
        UsageTotals::from_sql_counts::<Infallible>(|column| Ok(self.count(offset + column)))
            .unwrap()
    }

    pub(super) fn count(&self, offset: usize) -> i64 {
        self.0[offset].unwrap_or_default()
    }

    pub(super) fn pricing_usage(
        &self,
        price_class: &str,
        context_band: &str,
    ) -> ApiEquivalentUsage {
        let sums = ObservedUsageSums::from_priced_aggregate::<Infallible>(
            |column| Ok(self.0[column]),
            |column| Ok(self.count(column)),
        )
        .unwrap();
        ApiEquivalentUsage::from_observed_sums(sums).with_aggregate_rates(price_class, context_band)
    }
}

/// Bucket queries order by the period keys first. Keep only the current
/// period group in memory while emitting its finer groups to the timeline.
pub(super) fn read_group_counts<'a, const KEYS: usize>(
    connection: &Connection,
    sql: &str,
    parameters: impl IntoIterator<Item = &'a SqlValue>,
    bucketed: bool,
    mut visit: impl FnMut(&[String; KEYS], Option<GroupBucket>, &GroupCounts) -> Result<()>,
) -> Result<()> {
    let mut statement = connection.prepare(sql).map_err(db_error)?;
    let offset = KEYS + 2;
    let mut counts = GroupCounts::new(statement.column_count() - offset);
    let mut period = counts.empty_like();
    let mut period_key = None;
    let mut rows = statement
        .query(params_from_iter(parameters))
        .map_err(db_error)?;
    while let Some(row) = rows.next().map_err(db_error)? {
        let mut key = std::array::from_fn(|_| String::new());
        for (column, value) in key.iter_mut().enumerate() {
            *value = row.get(column).map_err(db_error)?;
        }
        for (column, value) in counts.0.iter_mut().enumerate() {
            *value = row.get(offset + column).map_err(db_error)?;
        }
        if !bucketed {
            visit(&key, None, &counts)?;
            continue;
        }
        if let Some(previous) = &period_key
            && previous != &key
        {
            visit(previous, None, &period)?;
            period.0.fill(None);
        }
        let bucket = GroupBucket {
            start_ms: row.get(KEYS).map_err(db_error)?,
            model_present: row.get(KEYS + 1).map_err(db_error)?,
        };
        visit(&key, Some(bucket), &counts)?;
        period.merge(&counts)?;
        period_key = Some(key);
    }
    if let Some(key) = period_key {
        visit(&key, None, &period)?;
    }
    Ok(())
}
