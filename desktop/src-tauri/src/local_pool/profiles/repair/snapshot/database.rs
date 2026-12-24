use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    Apply,
    Rollback,
}

impl Direction {
    fn values<T>(self, previous: T, applied: T) -> (T, T) {
        match self {
            Self::Apply => (previous, applied),
            Self::Rollback => (applied, previous),
        }
    }
}

pub(super) fn update_database(
    path: &Path,
    changes: &DatabaseChanges,
    target: &str,
    direction: Direction,
) -> Result<usize, String> {
    let mut connection =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(db_error)?;
    connection
        .busy_timeout(std::time::Duration::from_secs(5))
        .map_err(db_error)?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error)?;

    let mut changed = 0;
    if !changes.threads.is_empty() {
        let columns = scan::table_columns(&transaction, "threads")?;
        require_columns(&columns, &["id", "model_provider", "rollout_path"])?;
        let mut statement = transaction
            .prepare(
                "UPDATE threads SET model_provider = ?1 \
                 WHERE id = ?2 AND rollout_path = ?3 AND model_provider IS ?4",
            )
            .map_err(db_error)?;
        for thread in &changes.threads {
            let (from, to) = direction.values(thread.model_provider.as_deref(), Some(target));
            changed += statement
                .execute(rusqlite::params![to, thread.id, thread.rollout_path, from])
                .map_err(db_error)?;
        }
    }

    if !changes.catalog_threads.is_empty() {
        let columns = scan::table_columns(&transaction, "local_thread_catalog")?;
        require_columns(&columns, &["host_id", "thread_id", "model_provider"])?;
        let has_missing = changes.catalog_has_missing_candidate;
        if has_missing {
            require_columns(&columns, &["missing_candidate"])?;
        }
        let mut statement = transaction
            .prepare(if has_missing {
                "UPDATE local_thread_catalog SET model_provider = ?1, missing_candidate = ?5 \
                 WHERE host_id IS ?2 AND thread_id = ?3 AND model_provider IS ?4 \
                   AND missing_candidate IS ?6"
            } else {
                "UPDATE local_thread_catalog SET model_provider = ?1 \
                 WHERE host_id IS ?2 AND thread_id = ?3 AND model_provider IS ?4"
            })
            .map_err(db_error)?;
        let mut catalog_changed = 0;
        for thread in &changes.catalog_threads {
            let (from, to) = direction.values(thread.model_provider.as_deref(), Some(target));
            let count = if has_missing {
                let (from_missing, to_missing) =
                    direction.values(thread.missing_candidate, Some(0));
                statement.execute(rusqlite::params![
                    to,
                    thread.host_id,
                    thread.thread_id,
                    from,
                    to_missing,
                    from_missing
                ])
            } else {
                statement.execute(rusqlite::params![
                    to,
                    thread.host_id,
                    thread.thread_id,
                    from
                ])
            };
            catalog_changed += count.map_err(db_error)?;
        }
        changed += catalog_changed;
        // Undo changes the visible catalog too. Publish a fresh revision for readers.
        bump_catalog_revision(&transaction, catalog_changed)?;
    }

    let expected = changes.threads.len() + changes.catalog_threads.len();
    if direction == Direction::Apply && changed != expected {
        return Err("ChatGPT history database changed during repair".to_string());
    }
    transaction.commit().map_err(db_error)?;
    Ok(changed)
}

fn require_columns(columns: &HashSet<String>, required: &[&str]) -> Result<(), String> {
    if required.iter().all(|column| columns.contains(*column)) {
        Ok(())
    } else {
        Err("ChatGPT history database schema changed during repair".to_string())
    }
}

fn bump_catalog_revision(
    transaction: &rusqlite::Transaction<'_>,
    changed_rows: usize,
) -> Result<(), String> {
    if changed_rows == 0 {
        return Ok(());
    }
    let columns = scan::table_columns(transaction, "local_thread_catalog_metadata")?;
    if !columns.contains("catalog_revision") {
        return Ok(());
    }
    let updated = transaction
        .execute(
            "UPDATE local_thread_catalog_metadata \
             SET catalog_revision = COALESCE(catalog_revision, 0) + ?1",
            [changed_rows as i64],
        )
        .map_err(db_error)?;
    if updated == 0 && columns.contains("id") {
        transaction
            .execute(
                "INSERT INTO local_thread_catalog_metadata (id, catalog_revision) VALUES (1, ?1)",
                [changed_rows as i64],
            )
            .map_err(db_error)?;
    }
    Ok(())
}
