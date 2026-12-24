use super::{Connection, Result, TelemetryDb};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{MutexGuard, TryLockError};
pub(super) use zenith_relay_core::usage::StoreWriter;

/// Set and clear the label while holding the existing mutex. No extra lock,
/// SQL, identifiers or diagnostic callbacks on the write path.
pub(super) struct Writer<'a> {
    connection: MutexGuard<'a, Connection>,
    active: &'a AtomicU8,
}

impl Deref for Writer<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.connection
    }
}

impl DerefMut for Writer<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.connection
    }
}

impl Drop for Writer<'_> {
    fn drop(&mut self) {
        self.active
            .store(StoreWriter::Other as u8, Ordering::Relaxed);
    }
}

impl TelemetryDb {
    pub(super) fn writer(&self, kind: StoreWriter) -> Result<Writer<'_>> {
        Ok(self.tag_writer(self.lock_connection()?, kind))
    }

    pub(super) fn tag_writer<'a>(
        &'a self,
        connection: MutexGuard<'a, Connection>,
        kind: StoreWriter,
    ) -> Writer<'a> {
        self.active_writer.store(kind as u8, Ordering::Relaxed);
        Writer {
            connection,
            active: &self.active_writer,
        }
    }

    fn sampled_writer(&self) -> StoreWriter {
        use StoreWriter::*;
        let tag = self.active_writer.load(Ordering::Relaxed);
        [Usage, State, Maintenance, Capacity, Affinity, Performance]
            .into_iter()
            .find(|&kind| kind as u8 == tag)
            .unwrap_or(Other)
    }

    /// A sample at contention, not attribution of the whole wait to one operation.
    pub(super) fn observed_affinity_writer(&self) -> Result<(Writer<'_>, Option<StoreWriter>)> {
        let (guard, busy) = match self.connection.try_lock() {
            Ok(guard) => (guard, None),
            Err(TryLockError::WouldBlock) => {
                let kind = self.sampled_writer();
                (self.lock_connection()?, Some(kind))
            }
            Err(TryLockError::Poisoned(error)) => return Err(super::lock_error(error)),
        };
        Ok((self.tag_writer(guard, StoreWriter::Affinity), busy))
    }
}

#[test]
fn writer_label_is_scoped_to_the_guard_even_on_sql_errors() {
    use StoreWriter::*;
    let db = TelemetryDb::open(std::path::Path::new(":memory:")).unwrap();
    for kind in [Usage, State, Maintenance, Capacity, Affinity, Performance] {
        let guard = db.writer(kind).unwrap();
        assert_eq!(db.sampled_writer(), kind);
        assert!(guard.execute("DELETE FROM synthetic_missing", []).is_err());
        drop(guard);
        assert_eq!(db.sampled_writer(), Other);
    }
    let (_guard, busy) = db.observed_affinity_writer().unwrap();
    assert_eq!(busy, None);
    assert_eq!(db.sampled_writer(), Affinity);
}
