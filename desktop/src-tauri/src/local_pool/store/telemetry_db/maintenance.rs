use super::{lifecycle::DATABASE_BUSY_TIMEOUT, *};
use rusqlite::{Transaction, TransactionBehavior};
use std::{
    sync::{LazyLock, atomic::Ordering},
    time::Duration,
};

const USAGE_RETENTION_SECS: i64 = 30 * 86_400;
const MAINTENANCE_RETRY: Duration = Duration::from_secs(60);
const MAX_MAINTENANCE_IDLE: Duration = Duration::from_secs(60 * 60);

pub(super) fn archive_usage(transaction: &Transaction<'_>) -> Result<u64> {
    transaction
        .execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS usage_retention_batch(request_id TEXT PRIMARY KEY);
             DELETE FROM usage_retention_batch;",
        )
        .map_err(db_error)?;
    let captured = transaction
        .execute(
            "INSERT INTO usage_retention_batch(request_id)
             SELECT request_id FROM request_logs
             WHERE created_at < datetime(unixepoch('now') - ?1, 'unixepoch')
             ORDER BY created_at, id LIMIT 256",
            [USAGE_RETENTION_SECS],
        )
        .map_err(db_error)?;
    if captured > 0 {
        transaction
            .execute_batch(&ARCHIVE_USAGE_SQL)
            .map_err(db_error)?;
    }
    Ok(captured as u64)
}

// Roll up and delete the exact same batch within the caller's transaction.
static ARCHIVE_USAGE_SQL: LazyLock<String> = LazyLock::new(|| {
    let rows = usage::unrecorded_candidate_rollups_sql(
        " AND request_id IN (SELECT request_id FROM usage_retention_batch)",
    );
    let upsert = record::candidate_rollup_upsert_sql(&rows);
    format!(
        "{upsert};
         DELETE FROM request_logs WHERE request_id IN (SELECT request_id FROM usage_retention_batch);
         DELETE FROM usage_retention_batch;"
    )
});

impl TelemetryDb {
    pub(crate) fn maintenance_revision(&self) -> (u64, u64) {
        (
            self.usage_revision.load(Ordering::Acquire),
            self.capacity_revision.load(Ordering::Acquire),
        )
    }

    /// Indexed retention deadlines; new usage/capacity revisions wake the host sooner.
    pub(crate) fn next_maintenance_delay(&self) -> Result<Duration> {
        let connection = match self.connection.try_lock() {
            Ok(connection) => connection,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(MAINTENANCE_RETRY),
            Err(std::sync::TryLockError::Poisoned(error)) => return Err(lock_error(error)),
        };
        let earliest: Option<i64> = connection.query_row(
            "SELECT MIN(deadline) FROM (
                SELECT (SELECT unixepoch(created_at) * 1000 + ?1 FROM request_logs ORDER BY created_at, id LIMIT 1) AS deadline
                UNION ALL SELECT MIN(observed_at_ms) + ?2 FROM weekly_capacity_history
                UNION ALL SELECT MIN(observed_at_ms) + ?3 FROM weekly_capacity_anchors
             )",
            params![
                USAGE_RETENTION_SECS * 1000,
                sql_u64(weekly_capacity::HISTORY_RETENTION_MS),
                sql_u64(weekly_capacity::MAX_ANCHOR_AGE),
            ],
            |row| row.get(0),
        ).map_err(db_error)?;
        let earliest = earliest
            .into_iter()
            .chain(diagnostics::next_compaction_deadline(&connection)?)
            .min();
        let now = zenith_relay_core::unix_time_ms();
        Ok(earliest.map_or(MAX_MAINTENANCE_IDLE, |deadline| {
            Duration::from_millis(u64::try_from(deadline).unwrap_or(0).saturating_sub(now))
                .clamp(MAINTENANCE_RETRY, MAX_MAINTENANCE_IDLE)
        }))
    }

    /// One bounded transaction, never queue maintenance behind a live writer.
    /// Repeated calls drain an old backlog without a long startup transaction.
    pub(crate) fn maintain_usage(&self) -> Result<u64> {
        let connection = match self.connection.try_lock() {
            Ok(connection) => connection,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(0),
            Err(std::sync::TryLockError::Poisoned(error)) => return Err(lock_error(error)),
        };
        let connection = self.tag_writer(connection, super::writer::StoreWriter::Maintenance);
        // Reserve the writer before taking a retention snapshot, without
        // holding the local mutex while waiting for another SQLite connection.
        connection.busy_timeout(Duration::ZERO).map_err(db_error)?;
        let transaction = Transaction::new_unchecked(&connection, TransactionBehavior::Immediate);
        connection
            .busy_timeout(DATABASE_BUSY_TIMEOUT)
            .map_err(db_error)?;
        let transaction = match transaction {
            Ok(transaction) => transaction,
            Err(error) if error.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy) => {
                return Ok(0);
            }
            Err(error) => return Err(db_error(error)),
        };
        let removed = archive_usage(&transaction)?;
        let compacted = diagnostics::compact(&transaction)?;
        let now_ms = zenith_relay_core::unix_time_ms() / 1000 * 1000;
        let capacity_removed = weekly_capacity::prune_expired(&transaction, now_ms)? as u64;
        transaction.commit().map_err(db_error)?;
        if capacity_removed > 0 {
            self.mark_weekly_capacity_changed();
        }
        if removed > 0 || compacted > 0 {
            self.clear_cached_usage_totals()?;
            self.invalidate_usage_cache();
        }
        Ok(removed + capacity_removed + compacted)
    }
}
