use super::{MAX_RESPONSE_AFFINITY_ROWS, TelemetryDb, db_error, sql_u64, writer::StoreWriter};
use crate::local_pool::error::Result;
use rusqlite::{OptionalExtension, params};
use std::time::Instant;
use zenith_relay_core::usage::AffinityBatchTiming;
use zenith_relay_core::{
    RESPONSE_AFFINITY_DELETE_CANDIDATE_SQL, RESPONSE_AFFINITY_DELETE_EXPIRED_SQL,
    RESPONSE_AFFINITY_DELETE_SQL, RESPONSE_AFFINITY_FIND_SQL, RESPONSE_AFFINITY_UPSERT_SQL,
    ResponseAffinityBinding,
};

impl TelemetryDb {
    pub fn affinity_bindings(&self, now_ms: u64) -> Result<Vec<ResponseAffinityBinding>> {
        let connection = self.writer(StoreWriter::Affinity)?;
        connection
            .execute(RESPONSE_AFFINITY_DELETE_EXPIRED_SQL, [sql_u64(now_ms)])
            .map_err(db_error)?;
        let mut statement = connection
            .prepare(
                "SELECT response_key, candidate_id, expires_at_ms
                 FROM response_affinity
                 ORDER BY updated_at_ms DESC, response_key DESC
                 LIMIT ?1",
            )
            .map_err(db_error)?;
        let bindings = statement
            .query_map(
                [MAX_RESPONSE_AFFINITY_ROWS as i64],
                affinity_binding_from_row,
            )
            .map_err(db_error)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(db_error)?;
        Ok(bindings)
    }

    pub fn find_affinity(&self, key: &str, now_ms: u64) -> Result<Option<ResponseAffinityBinding>> {
        self.lock_connection()?
            .query_row(
                RESPONSE_AFFINITY_FIND_SQL,
                params![key, sql_u64(now_ms)],
                affinity_binding_from_row,
            )
            .optional()
            .map_err(db_error)
    }

    pub fn upsert_affinity(
        &self,
        binding: &ResponseAffinityBinding,
        now_ms: u64,
    ) -> Result<std::time::Duration> {
        let started = Instant::now();
        let connection = self.writer(StoreWriter::Affinity)?;
        let wait = started.elapsed();
        write_bindings(&connection, std::slice::from_ref(binding), now_ms)?;
        Ok(wait)
    }

    pub fn upsert_affinities(
        &self,
        bindings: &[ResponseAffinityBinding],
        now_ms: u64,
    ) -> Result<std::time::Duration> {
        self.upsert_affinities_observed(bindings, now_ms, None)
    }

    pub(crate) fn upsert_affinities_observed(
        &self,
        bindings: &[ResponseAffinityBinding],
        now_ms: u64,
        phases: Option<&mut Option<AffinityBatchTiming>>,
    ) -> Result<std::time::Duration> {
        let started = Instant::now();
        let (mut connection, busy) = if phases.is_some() {
            self.observed_affinity_writer()?
        } else {
            (self.writer(StoreWriter::Affinity)?, None)
        };
        let acquired = Instant::now();
        let wait = acquired.duration_since(started);
        let transaction = connection.transaction().map_err(db_error)?;
        write_bindings(&transaction, bindings, now_ms)?;
        let commit = phases.as_ref().map(|_| Instant::now());
        transaction.commit().map_err(db_error)?;
        let elapsed = commit.map(|at| (at.duration_since(acquired), at.elapsed()));
        drop(connection);
        if let (Some(phases), Some((write, commit))) = (phases, elapsed) {
            let timing = phases.get_or_insert_default();
            timing.batches += 1;
            timing.write_us += write.as_micros() as u64;
            timing.commit_us += commit.as_micros() as u64;
            timing.first_busy_writer = timing.first_busy_writer.or(busy);
        }
        Ok(wait)
    }

    pub fn delete_affinity(&self, key: &str) -> Result<()> {
        self.writer(StoreWriter::Affinity)?
            .execute(RESPONSE_AFFINITY_DELETE_SQL, [key])
            .map(|_| ())
            .map_err(db_error)
    }

    pub fn delete_candidate_affinities(&self, candidate_id: &str) -> Result<()> {
        self.writer(StoreWriter::Affinity)?
            .execute(RESPONSE_AFFINITY_DELETE_CANDIDATE_SQL, [candidate_id])
            .map(|_| ())
            .map_err(db_error)
    }
}

fn write_bindings(
    connection: &rusqlite::Connection,
    bindings: &[ResponseAffinityBinding],
    now_ms: u64,
) -> Result<()> {
    let mut statement = connection
        .prepare_cached(RESPONSE_AFFINITY_UPSERT_SQL)
        .map_err(db_error)?;
    for binding in bindings {
        if binding.key.starts_with("messages-thread:") {
            // Two independent runtimes may have read the same empty slot.
            // Never let the second writer transfer a live thread to its route.
            connection
                .execute(
                    "INSERT INTO response_affinity(response_key,candidate_id,expires_at_ms,updated_at_ms)
                     VALUES (?1,?2,?3,?4)
                     ON CONFLICT(response_key) DO UPDATE SET
                       candidate_id=CASE WHEN expires_at_ms<=?4 THEN ?2 ELSE 'collision' END,
                       expires_at_ms=max(expires_at_ms,?3),updated_at_ms=?4
                     WHERE expires_at_ms<=?4 OR candidate_id<>?2 OR candidate_id='collision'",
                    params![
                        binding.key,
                        binding.candidate_id,
                        sql_u64(binding.expires_at_ms),
                        sql_u64(now_ms),
                    ],
                )
                .map_err(db_error)?;
            continue;
        }
        statement
            .execute(params![
                binding.key,
                binding.candidate_id,
                sql_u64(binding.expires_at_ms),
                sql_u64(now_ms),
            ])
            .map_err(db_error)?;
    }
    Ok(())
}

fn affinity_binding_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ResponseAffinityBinding> {
    Ok(ResponseAffinityBinding::from_stored_expiry(
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
    ))
}
