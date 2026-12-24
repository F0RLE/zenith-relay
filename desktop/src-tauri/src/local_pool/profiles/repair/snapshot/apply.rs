use super::database::{Direction, update_database};
use super::rollout::{rewrite_rollout, rollback_rollout};
use super::*;

pub(in crate::local_pool::profiles::repair) fn create_backup(
    directory: &Path,
    backup_id: &str,
    snapshot: &RepairSnapshot,
) -> Result<RepairManifest, String> {
    create_backup_with_space(directory, backup_id, snapshot, |path| {
        fs4::available_space(path)
    })
}

pub(in crate::local_pool::profiles::repair) fn create_backup_with_space(
    directory: &Path,
    backup_id: &str,
    snapshot: &RepairSnapshot,
    available_space: impl Fn(&Path) -> std::io::Result<u64>,
) -> Result<RepairManifest, String> {
    let rollout_entries = snapshot
        .rollout_files
        .iter()
        .enumerate()
        .map(|(index, file)| BackupEntry {
            original_path: file.path.clone(),
            backup_path: path_string(&PathBuf::from("rollouts").join(format!("{index}.jsonl"))),
            sqlite: false,
            rollout_hash: Some(file.hash.clone()),
            database_changes: None,
        });
    let database_entries = snapshot
        .databases
        .iter()
        .enumerate()
        .map(|(index, database)| BackupEntry {
            original_path: database.path.clone(),
            backup_path: path_string(&PathBuf::from("databases").join(format!("{index}.sqlite"))),
            sqlite: true,
            rollout_hash: None,
            database_changes: Some(database.changes.clone()),
        });
    let manifest = RepairManifest {
        version: SNAPSHOT_VERSION,
        backup_id: backup_id.to_string(),
        target_provider: Some(snapshot.target_provider.clone()),
        profile_roots: snapshot.profile_roots.clone(),
        entries: rollout_entries.chain(database_entries).collect(),
        created_at_ms: now_ms(),
    };
    let bytes = serde_json::to_vec(&manifest)
        .map_err(|_| "repair backup manifest serialization failed".to_string())?;
    if bytes.len() as u64 > MAX_REPAIR_MANIFEST_BYTES {
        return Err("repair backup manifest is too large".to_string());
    }
    let backup_root = directory
        .parent()
        .ok_or_else(|| "repair backup path is invalid".to_string())?;
    super::space::check_backup_space(backup_root, &manifest, bytes.len(), &available_space)?;
    fs::create_dir_all(backup_root).map_err(io_error)?;
    fs::create_dir(directory).map_err(io_error)?;
    if let Err(error) = write_backup(directory, &manifest, &bytes, &available_space) {
        return Err(match fs::remove_dir_all(directory) {
            Ok(()) => error,
            Err(cleanup) => format!("{error}; incomplete backup cleanup failed: {cleanup}"),
        });
    }
    Ok(manifest)
}

fn write_backup(
    directory: &Path,
    manifest: &RepairManifest,
    manifest_bytes: &[u8],
    available_space: &impl Fn(&Path) -> std::io::Result<u64>,
) -> Result<(), String> {
    for entry in &manifest.entries {
        let target = directory.join(&entry.backup_path);
        fs::create_dir_all(target.parent().unwrap()).map_err(io_error)?;
        if entry.sqlite {
            Connection::open_with_flags(&entry.original_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(db_error)?
                .backup(rusqlite::MAIN_DB, &target, rusqlite::backup::NO_PROGRESS)
                .map_err(db_error)?;
        } else {
            fs::copy(&entry.original_path, &target).map_err(io_error)?;
        }
        sync_file(&target)?;
    }
    // Measure again after copying so shared volumes account for the space
    // now occupied by the backup. Publish only a usable recovery point.
    super::space::check_staging_space(directory, manifest, available_space)?;
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(directory.join("manifest.json"))
        .map_err(io_error)?;
    file.write_all(manifest_bytes).map_err(io_error)?;
    file.sync_all().map_err(io_error)
}

pub(in crate::local_pool::profiles::repair) fn apply_snapshot(
    snapshot: &RepairSnapshot,
    applied_entries: &mut usize,
    mut checkpoint: impl FnMut(usize, bool) -> Result<(), String>,
) -> Result<(), String> {
    for rollout in &snapshot.rollout_files {
        checkpoint(*applied_entries, true)?;
        rewrite_rollout(rollout, &snapshot.target_provider)?;
        *applied_entries += 1;
        checkpoint(*applied_entries, false)?;
    }
    for database in &snapshot.databases {
        checkpoint(*applied_entries, true)?;
        update_database(
            Path::new(&database.path),
            &database.changes,
            &snapshot.target_provider,
            Direction::Apply,
        )?;
        *applied_entries += 1;
        checkpoint(*applied_entries, false)?;
    }
    Ok(())
}

pub(in crate::local_pool::profiles::repair) fn restore_manifest(
    manifest: &RepairManifest,
    directory: &Path,
    applied_entries: usize,
) -> Result<usize, String> {
    let target = manifest
        .target_provider
        .as_deref()
        .ok_or_else(|| "repair backup is missing rollback metadata".to_string())?;
    validate_target_provider(target)?;
    let entries = &manifest.entries[..applied_entries];
    let paths = resolve_manifest_entries(&manifest.profile_roots, entries, directory)?;
    if entries.iter().any(|entry| {
        if entry.sqlite {
            entry.database_changes.is_none()
        } else {
            entry.rollout_hash.is_none()
        }
    }) {
        return Err("repair backup is missing rollback metadata".to_string());
    }

    let mut restored = 0;
    // Unwind in reverse order. A database transaction that failed to commit
    // during apply is outside this set, as are the entries after it.
    for (entry, backup) in entries.iter().zip(paths).rev() {
        let original = Path::new(&entry.original_path);
        let changed = if entry.sqlite {
            update_database(
                original,
                entry.database_changes.as_ref().unwrap(),
                target,
                Direction::Rollback,
            )? > 0
        } else {
            rollback_rollout(
                original,
                &backup,
                entry.rollout_hash.as_deref().unwrap(),
                target,
            )?
        };
        restored += usize::from(changed);
    }
    Ok(restored)
}

pub(in crate::local_pool::profiles::repair) fn validate_manifest_paths(
    manifest: &RepairManifest,
    directory: &Path,
) -> Result<(), String> {
    resolve_manifest_entries(&manifest.profile_roots, &manifest.entries, directory).map(|_| ())
}

fn resolve_manifest_entries(
    profile_roots: &[String],
    entries: &[BackupEntry],
    directory: &Path,
) -> Result<Vec<PathBuf>, String> {
    let directory = portable_canonicalize(directory)?;
    let roots = profile_roots
        .iter()
        .map(|path| PathBuf::from(portable_path_value(path)))
        .collect::<Vec<_>>();
    entries
        .iter()
        .map(|entry| {
            let original = portable_canonicalize(Path::new(&entry.original_path))?;
            if !roots.iter().any(|root| original.starts_with(root)) {
                return Err("repair manifest path escaped its profile".to_string());
            }
            resolve_backup_file(&directory, &entry.backup_path)
        })
        .collect()
}

fn resolve_backup_file(directory: &Path, relative: &str) -> Result<PathBuf, String> {
    let relative = Path::new(relative);
    if relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        return Err("repair backup path is invalid".to_string());
    }
    let backup = canonical_child(directory, &directory.join(relative))?;
    if !backup.is_file() {
        return Err("repair backup file is missing".to_string());
    }
    Ok(backup)
}
