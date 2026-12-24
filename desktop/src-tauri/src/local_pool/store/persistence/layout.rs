use super::{LEGACY_STATE_FILES, MAX_LEGACY_JSON_BYTES, PersistedState, SQLITE_SIDECAR_SUFFIXES};
use crate::files::{self, EnsureDirectoryError};
use crate::local_pool::error::{ErrorCode, LocalPoolError, Result};
use crate::local_pool::models::CURRENT_SCHEMA_VERSION;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};
use std::{fs, io};
use zenith_relay_core::path_with_suffix as companion_path;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyMetadata {
    schema_version: u32,
}

pub(super) fn load_legacy_state(root: &Path) -> Result<Option<PersistedState>> {
    let metadata_path = root.join("metadata.json");
    let metadata_bytes =
        files::read_optional_regular_file_bounded(&metadata_path, MAX_LEGACY_JSON_BYTES)
            .map_err(|error| legacy_read_error(&metadata_path, error))?;
    let Some(metadata_bytes) = metadata_bytes else {
        for file_name in LEGACY_STATE_FILES.iter().skip(1) {
            if files::symlink_metadata_if_present(&root.join(file_name))
                .map_err(legacy_io_error)?
                .is_some()
            {
                return Err(LocalPoolError::new(
                    ErrorCode::RecoveryRequired,
                    "legacy local data exist but metadata.json is missing",
                ));
            }
        }
        return Ok(None);
    };
    let metadata: LegacyMetadata = decode_legacy_json(&metadata_path, &metadata_bytes)?;
    if metadata.schema_version != CURRENT_SCHEMA_VERSION {
        return Err(LocalPoolError::new(
            ErrorCode::UnsupportedSchema,
            format!(
                "legacy local data schema {} is unsupported; expected {CURRENT_SCHEMA_VERSION}",
                metadata.schema_version
            ),
        ));
    }
    Ok(Some(PersistedState {
        gateway: read_legacy_json(&root.join("settings.json"))?,
        sources: read_legacy_json(&root.join("connections.json"))?,
        accounts: read_legacy_json(&root.join("accounts.json"))?,
        account_trash: Vec::new(),
        keys: read_legacy_json(&root.join("pool-keys.json"))?,
        automations: read_legacy_json(&root.join("automations.json"))?,
        refresh_revisions: None,
        source_refresh_revisions: None,
    }))
}

pub(in crate::local_pool::store) fn read_legacy_json<T: DeserializeOwned>(
    path: &Path,
) -> Result<T> {
    let bytes = files::read_regular_file_bounded(path, MAX_LEGACY_JSON_BYTES)
        .map_err(|error| legacy_read_error(path, error))?;
    decode_legacy_json(path, &bytes)
}

fn legacy_read_error(path: &Path, error: io::Error) -> LocalPoolError {
    if error.kind() == io::ErrorKind::InvalidData {
        LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            format!("legacy local state file is unsafe: {}", path.display()),
        )
    } else {
        legacy_io_error(error)
    }
}

fn decode_legacy_json<T: DeserializeOwned>(path: &Path, bytes: &[u8]) -> Result<T> {
    let content = std::str::from_utf8(bytes)
        .map_err(|error| legacy_io_error(io::Error::new(io::ErrorKind::InvalidData, error)))?;
    serde_json::from_str(content).map_err(|error| {
        LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            format!(
                "legacy local state is invalid in {}: {error}",
                path.display()
            ),
        )
    })
}

pub(in crate::local_pool::store) fn cleanup_legacy_state_files(root: &Path) -> Result<()> {
    for file_name in LEGACY_STATE_FILES {
        if let Some(path) =
            regular_file_if_present(&root.join(file_name), "legacy local state path")?
        {
            fs::remove_file(path).map_err(legacy_io_error)?;
        }
    }
    Ok(())
}

pub(super) fn ensure_storage_directory(path: &Path) -> Result<()> {
    files::ensure_real_directory(path).map_err(|error| match error {
        EnsureDirectoryError::Create(error) => LocalPoolError::new(
            ErrorCode::Io,
            format!("failed to create local pool store: {error}"),
        ),
        EnsureDirectoryError::Inspect(error) => legacy_io_error(error),
        EnsureDirectoryError::NotRealDirectory => LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            format!("local pool storage directory is unsafe: {}", path.display()),
        ),
    })
}

/// The database used to live next to catalogs and vault files. Move it before
/// opening SQLite so its sidecars stay with the database and an interrupted
/// migration never selects one of two competing copies.
pub(in crate::local_pool::store) fn migrate_database_file(
    data_root: &Path,
    database_root: &Path,
) -> Result<()> {
    let target = database_root.join("relay.sqlite");
    let legacy_paths = [
        data_root.join("relay.sqlite"),
        data_root.join("usage.sqlite"),
    ];
    let sources = legacy_paths
        .iter()
        .filter_map(|path| regular_file_if_present(path, "legacy Relay database").transpose())
        .collect::<Result<Vec<_>>>()?;
    if sources.len() > 1 {
        return Err(LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            "multiple legacy Relay databases exist; recovery is required before migration",
        ));
    }
    let target_exists = regular_file_if_present(&target, "categorized Relay database")?.is_some();
    match (sources.first(), target_exists) {
        (Some(source), true) => Err(LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            format!(
                "both legacy and categorized Relay databases exist: {} and {}",
                source.display(),
                target.display()
            ),
        )),
        (Some(source), false) => move_database_and_sidecars(source, &legacy_paths, &target),
        (None, true) => complete_database_sidecar_move(&legacy_paths, &target),
        (None, false) => {
            if legacy_sidecar_exists(&legacy_paths)? {
                return Err(LocalPoolError::new(
                    ErrorCode::RecoveryRequired,
                    "legacy Relay database sidecars exist without a database file",
                ));
            }
            Ok(())
        }
    }
}

fn move_database_and_sidecars(
    source: &Path,
    legacy_paths: &[PathBuf],
    target: &Path,
) -> Result<()> {
    for other in legacy_paths.iter().filter(|path| path.as_path() != source) {
        for suffix in SQLITE_SIDECAR_SUFFIXES {
            let sidecar = companion_path(other, suffix);
            if regular_file_if_present(&sidecar, "legacy Relay database sidecar")?.is_some() {
                return Err(LocalPoolError::new(
                    ErrorCode::RecoveryRequired,
                    format!(
                        "legacy Relay database sidecar belongs to a different database: {}",
                        sidecar.display()
                    ),
                ));
            }
        }
    }
    for suffix in SQLITE_SIDECAR_SUFFIXES {
        let source_companion = companion_path(source, suffix);
        let target_companion = companion_path(target, suffix);
        regular_file_if_present(&source_companion, "legacy Relay database sidecar")?;
        if regular_file_if_present(&target_companion, "categorized Relay database sidecar")?
            .is_some()
        {
            return Err(LocalPoolError::new(
                ErrorCode::RecoveryRequired,
                format!(
                    "categorized Relay database sidecar exists before its database: {}",
                    target_companion.display()
                ),
            ));
        }
    }
    fs::rename(source, target).map_err(legacy_io_error)?;
    for suffix in SQLITE_SIDECAR_SUFFIXES {
        let source_companion = companion_path(source, suffix);
        if regular_file_if_present(&source_companion, "legacy Relay database sidecar")?.is_some() {
            fs::rename(&source_companion, companion_path(target, suffix))
                .map_err(legacy_io_error)?;
        }
    }
    Ok(())
}

/// A crash after moving the database but before its sidecars leaves a
/// recoverable split layout. Finish only that exact move; a second copy is a
/// conflict, never a reason to discard either sidecar.
fn complete_database_sidecar_move(legacy_paths: &[PathBuf], target: &Path) -> Result<()> {
    for suffix in SQLITE_SIDECAR_SUFFIXES {
        let candidates = legacy_paths
            .iter()
            .map(|path| companion_path(path, suffix))
            .filter_map(|path| {
                regular_file_if_present(&path, "legacy Relay database sidecar").transpose()
            })
            .collect::<Result<Vec<_>>>()?;
        if candidates.len() > 1 {
            return Err(LocalPoolError::new(
                ErrorCode::RecoveryRequired,
                "multiple legacy Relay database sidecars exist; recovery is required",
            ));
        }
        let Some(source) = candidates.first() else {
            continue;
        };
        let destination = companion_path(target, suffix);
        if regular_file_if_present(&destination, "categorized Relay database sidecar")?.is_some() {
            return Err(LocalPoolError::new(
                ErrorCode::RecoveryRequired,
                format!(
                    "both legacy and categorized Relay database sidecars exist: {} and {}",
                    source.display(),
                    destination.display()
                ),
            ));
        }
        fs::rename(source, destination).map_err(legacy_io_error)?;
    }
    Ok(())
}

fn legacy_sidecar_exists(legacy_paths: &[PathBuf]) -> Result<bool> {
    for path in legacy_paths {
        for suffix in SQLITE_SIDECAR_SUFFIXES {
            if regular_file_if_present(
                &companion_path(path, suffix),
                "legacy Relay database sidecar",
            )?
            .is_some()
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn regular_file_if_present(path: &Path, description: &str) -> Result<Option<PathBuf>> {
    match files::symlink_metadata_if_present(path).map_err(legacy_io_error)? {
        Some(metadata) if metadata.is_file() && !files::is_link_or_reparse_point(&metadata) => {
            Ok(Some(path.to_path_buf()))
        }
        Some(_) => Err(LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            format!("{description} is unsafe: {}", path.display()),
        )),
        None => Ok(None),
    }
}

fn legacy_io_error(error: io::Error) -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::Io,
        format!("local data migration failed: {error}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_absent_legacy_layout_can_start_fresh() {
        let root = crate::files::test_temp_root("legacy-layout");
        assert!(load_legacy_state(&root).unwrap().is_none());

        let settings = root.join("settings.json");
        fs::write(&settings, b"{}").unwrap();
        assert!(matches!(
            load_legacy_state(&root),
            Err(LocalPoolError {
                code: ErrorCode::RecoveryRequired,
                ..
            })
        ));
        assert_eq!(fs::read(&settings).unwrap(), b"{}");
        fs::remove_file(settings).unwrap();

        fs::create_dir(root.join("metadata.json")).unwrap();
        assert!(matches!(
            load_legacy_state(&root),
            Err(LocalPoolError {
                code: ErrorCode::RecoveryRequired,
                ..
            })
        ));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_json_keeps_io_and_recovery_errors_distinct() {
        let root = crate::files::test_temp_root("legacy-json-read");
        let path = root.join("settings.json");
        let read = || read_legacy_json::<serde_json::Value>(&path);
        assert_eq!(read().unwrap_err().code, ErrorCode::Io);
        fs::write(&path, [0xff]).unwrap();
        assert_eq!(read().unwrap_err().code, ErrorCode::Io);
        fs::write(&path, b"{").unwrap();
        assert_eq!(read().unwrap_err().code, ErrorCode::RecoveryRequired);
        fs::File::create(&path)
            .unwrap()
            .set_len(MAX_LEGACY_JSON_BYTES + 1)
            .unwrap();
        assert_eq!(read().unwrap_err().code, ErrorCode::RecoveryRequired);
        fs::remove_dir_all(root).unwrap();
    }
}
