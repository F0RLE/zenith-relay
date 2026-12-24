use super::*;

pub(in crate::local_pool::profiles::repair) fn collect_history_databases(
    root: &Path,
    seen: &mut HashSet<PathBuf>,
) -> Result<Vec<PathBuf>, String> {
    let mut candidates = Vec::new();
    // Codex versions and Desktop catalogs use different database filenames.
    // Discover both supported locations; scan_database checks their schema and
    // only selects rows associated with this profile's inspected rollouts.
    for directory in [root.to_path_buf(), root.join("sqlite")] {
        if !directory.is_dir() {
            continue;
        }
        for directory_entry in fs::read_dir(&directory).map_err(io_error)? {
            let directory_entry = directory_entry.map_err(io_error)?;
            let path = directory_entry.path();
            let metadata = fs::symlink_metadata(&path).map_err(io_error)?;
            if metadata.is_file()
                && !metadata.file_type().is_symlink()
                && is_sqlite_database_path(&path)
            {
                candidates.push(path);
            }
        }
    }
    candidates.sort();

    let mut databases = Vec::new();
    for path in candidates {
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(io_error(error)),
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            continue;
        }
        let path = canonical_child(root, &path)?;
        if !seen.insert(path.clone()) {
            continue;
        }
        if databases.len() >= MAX_DATABASE_FILES {
            return Err("repair history database limit exceeded".to_string());
        }
        databases.push(path);
    }
    Ok(databases)
}

pub(in crate::local_pool::profiles::repair) fn is_sqlite_database_path(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|extension| extension.to_str()),
        Some(extension)
            if extension.eq_ignore_ascii_case("db")
                || extension.eq_ignore_ascii_case("sqlite")
                || extension.eq_ignore_ascii_case("sqlite3")
    )
}

pub(in crate::local_pool::profiles::repair) fn table_columns(
    connection: &Connection,
    table: &str,
) -> Result<HashSet<String>, String> {
    let mut statement = connection
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(db_error)?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(db_error)?
        .collect::<Result<HashSet<_>, _>>()
        .map_err(db_error)?;
    Ok(columns)
}

pub(in crate::local_pool::profiles::repair) fn profile_root_for_path(
    profile_roots: &[String],
    path: &Path,
) -> Result<PathBuf, String> {
    let path = portable_canonicalize(path)?;
    profile_roots
        .iter()
        .map(|root| PathBuf::from(portable_path_value(root)))
        .find(|root| path.starts_with(root))
        .ok_or_else(|| "repair preview path escaped its profile".to_string())
}

pub(in crate::local_pool::profiles::repair) fn canonical_rollout_path(
    profile_root: &Path,
    rollout_path: &str,
) -> Option<String> {
    let path = PathBuf::from(portable_path_value(rollout_path));
    let path = if path.is_absolute() {
        path
    } else {
        profile_root.join(path)
    };
    fs::canonicalize(path).ok().map(|path| path_string(&path))
}

pub(in crate::local_pool::profiles::repair) fn scan_database(
    profile_root: &Path,
    path: &Path,
    target: &str,
    eligible_rollout_paths: &HashSet<String>,
    eligible_thread_ids: &HashSet<String>,
) -> Result<DatabaseSnapshot, String> {
    let connection =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(db_error)?;
    let thread_columns = table_columns(&connection, "threads")?;
    let mut changes = DatabaseChanges::default();
    if ["id", "model_provider", "rollout_path"]
        .iter()
        .all(|column| thread_columns.contains(*column))
    {
        let mut statement = connection
            .prepare(
                "SELECT id, model_provider, rollout_path \
                 FROM threads \
                 WHERE COALESCE(model_provider, '') <> ?1 \
                 ORDER BY id",
            )
            .map_err(db_error)?;
        let candidates = statement
            .query_map([target], |row| {
                Ok(DatabaseThreadSnapshot {
                    id: row.get(0)?,
                    model_provider: row.get(1)?,
                    rollout_path: row.get(2)?,
                })
            })
            .map_err(db_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_error)?;
        changes.threads = candidates
            .into_iter()
            .filter(|thread| {
                canonical_rollout_path(profile_root, &thread.rollout_path)
                    .is_some_and(|canonical| eligible_rollout_paths.contains(&canonical))
            })
            .collect();
    }

    let catalog_columns = table_columns(&connection, "local_thread_catalog")?;
    if ["host_id", "thread_id", "model_provider"]
        .iter()
        .all(|column| catalog_columns.contains(*column))
    {
        changes.catalog_has_missing_candidate = catalog_columns.contains("missing_candidate");
        let missing_candidate = if changes.catalog_has_missing_candidate {
            "missing_candidate"
        } else {
            "NULL"
        };
        let query = format!(
            "SELECT host_id, thread_id, model_provider, {missing_candidate} \
             FROM local_thread_catalog \
             WHERE COALESCE(thread_id, '') <> '' \
             ORDER BY host_id, thread_id"
        );
        let mut statement = connection.prepare(&query).map_err(db_error)?;
        let candidates = statement
            .query_map([], |row| {
                Ok(DatabaseCatalogThreadSnapshot {
                    host_id: row.get(0)?,
                    thread_id: row.get(1)?,
                    model_provider: row.get(2)?,
                    missing_candidate: row.get(3)?,
                })
            })
            .map_err(db_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_error)?;
        changes.catalog_threads = candidates
            .into_iter()
            .filter(|thread| {
                eligible_thread_ids.contains(&thread.thread_id)
                    && (thread.model_provider.as_deref() != Some(target)
                        || thread.missing_candidate.unwrap_or_default() != 0)
            })
            .collect();
    }

    let mut hasher = Sha256::new();
    for thread in &changes.threads {
        hasher.update(b"threads");
        hash_text(&mut hasher, Some(&thread.id));
        hash_text(&mut hasher, thread.model_provider.as_deref());
        hash_text(&mut hasher, Some(&thread.rollout_path));
    }
    hasher.update([u8::from(changes.catalog_has_missing_candidate)]);
    for thread in &changes.catalog_threads {
        hasher.update(b"local_thread_catalog");
        hash_text(&mut hasher, thread.host_id.as_deref());
        hash_text(&mut hasher, Some(&thread.thread_id));
        hash_text(&mut hasher, thread.model_provider.as_deref());
        hasher.update([u8::from(thread.missing_candidate.is_some())]);
        hasher.update(thread.missing_candidate.unwrap_or_default().to_le_bytes());
    }
    Ok(DatabaseSnapshot {
        path: path_string(path),
        hash: hex::encode(hasher.finalize()),
        rows: changes
            .threads
            .len()
            .saturating_add(changes.catalog_threads.len()),
        changes,
    })
}

fn hash_text(hasher: &mut Sha256, text: Option<&str>) {
    let length = text.map_or(u64::MAX, |text| text.len() as u64);
    hasher.update(length.to_le_bytes());
    if let Some(text) = text {
        hasher.update(text.as_bytes());
    }
}
