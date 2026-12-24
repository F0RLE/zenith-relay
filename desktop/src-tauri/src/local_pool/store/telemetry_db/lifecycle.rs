use super::*;
use std::time::Duration;

pub(super) const DATABASE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

fn connection_cache_budget(connection: &Connection) -> Option<usize> {
    let cache_size: i64 = connection
        .query_row("PRAGMA cache_size", [], |row| row.get(0))
        .ok()?;
    if cache_size < 0 {
        usize::try_from(cache_size.unsigned_abs())
            .ok()?
            .checked_mul(1024)
    } else {
        let page_size: u32 = connection
            .query_row("PRAGMA page_size", [], |row| row.get(0))
            .ok()?;
        usize::try_from(cache_size)
            .ok()?
            .checked_mul(usize::try_from(page_size).ok()?)
    }
}

impl TelemetryDb {
    /// Configured pager memory budget.
    pub(crate) fn memory_cache_budget(&self) -> Option<usize> {
        let writer = self.connection.try_lock().ok()?;
        let writer_budget = connection_cache_budget(&writer)?;
        let reader_budget = if let Some(reader) = &self.report_connection {
            let reader = reader.try_lock().ok()?;
            connection_cache_budget(&reader)?
        } else {
            0
        };
        writer_budget.checked_add(reader_budget)
    }

    pub fn open(path: &Path) -> Result<Self> {
        let started = Instant::now();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(io_error)?;
        }
        let mut connection = Connection::open(path).map_err(db_error)?;
        // Six fixed write-path statements fit here. Do not retain dynamically
        // generated report SQL or grow a cache with the length of the history.
        connection.set_prepared_statement_cache_capacity(8);
        // This file is read by the usage UI while terminal requests append logs.
        // WAL avoids creating and deleting a rollback journal for every request;
        // FULL keeps the same crash durability for the shared local state.
        connection
            .execute_batch(
                "PRAGMA journal_mode = WAL;\
                 PRAGMA synchronous = FULL;\
                 PRAGMA wal_autocheckpoint = 1000;\
                 PRAGMA cache_size = -32768;\
                 PRAGMA temp_store = MEMORY;",
            )
            .map_err(db_error)?;
        connection
            .busy_timeout(DATABASE_BUSY_TIMEOUT)
            .map_err(db_error)?;
        migrate_schema(&mut connection)?;
        // Retention reads before writing. Acquire the writer reservation first:
        // a finishing background sample on another connection must not turn
        // that read snapshot into an un-upgradable SQLITE_BUSY_SNAPSHOT.
        let retention = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_error)?;
        super::maintenance::archive_usage(&retention)?;
        super::diagnostics::compact(&retention)?;
        retention.commit().map_err(db_error)?;
        let report_connection = connection.path().filter(|path| !path.is_empty()).map(|path| {
            let reader = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(db_error)?;
            reader.set_prepared_statement_cache_capacity(0);
            reader.execute_batch("PRAGMA query_only = ON; PRAGMA cache_size = -24576; PRAGMA temp_store = MEMORY;")
                .map_err(db_error)?;
            reader.busy_timeout(DATABASE_BUSY_TIMEOUT)
                .map_err(db_error)?;
            connection.execute_batch("PRAGMA cache_size = -8192;").map_err(db_error)?;
            Ok::<_, LocalPoolError>(Mutex::new(reader))
        }).transpose()?;
        Ok(Self {
            connection: Mutex::new(connection),
            active_writer: Default::default(),
            report_connection,
            usage_revision: AtomicU64::new(0),
            api_equivalent_cache: Mutex::new(None),
            usage_filter_options_cache: Mutex::new(None),
            #[cfg(test)]
            usage_filter_option_reads: AtomicU64::new(0),
            usage_totals_cache: Mutex::new(None),
            usage_report_cache: Mutex::default(),
            #[cfg(test)]
            usage_report_builds: AtomicU64::new(0),
            open_duration_ms: started.elapsed().as_secs_f64() * 1_000.0,
            capacity_seen: Mutex::new(HashMap::new()),
            capacity_revision: AtomicU64::new(0),
        })
    }

    pub(super) fn remember_usage_totals(
        &self,
        connection: &super::reader::ReportRead<'_>,
        totals: &UsageTotals,
    ) -> Result<()> {
        // Fence publication with the writer: its revision advances after its cache update.
        let _writer = self
            .report_connection
            .as_ref()
            .map(|_| self.lock_connection())
            .transpose()?;
        if self
            .usage_revision
            .load(std::sync::atomic::Ordering::Acquire)
            == connection.revision
        {
            self.usage_totals_cache
                .lock()
                .map_err(lock_error)?
                .replace(totals.clone());
        }
        Ok(())
    }

    pub(super) fn update_cached_usage_totals(
        &self,
        project_change: impl FnOnce() -> (UsageTotals, UsageTotals),
    ) -> Result<()> {
        let mut cache = self.usage_totals_cache.lock().map_err(lock_error)?;
        let Some(totals) = cache.as_mut() else {
            return Ok(());
        };
        let (previous, incoming) = project_change();
        apply_usage_totals_delta(totals, &previous, false);
        apply_usage_totals_delta(totals, &incoming, true);
        Ok(())
    }

    pub(super) fn clear_cached_usage_totals(&self) -> Result<()> {
        self.usage_totals_cache.lock().map_err(lock_error)?.take();
        Ok(())
    }

    pub fn open_duration_ms(&self) -> f64 {
        self.open_duration_ms
    }
}
