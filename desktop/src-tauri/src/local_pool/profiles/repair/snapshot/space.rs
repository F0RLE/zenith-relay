use super::*;
use std::collections::HashMap;

const MIB: u64 = 1024 * 1024;
// Allow for allocation overhead, changes to serialized metadata and SQLite journals.
const DISK_RESERVE: u64 = 64 * MIB;

pub(super) fn check_backup_space(
    backup_root: &Path,
    manifest: &RepairManifest,
    manifest_bytes: usize,
    available_space: &impl Fn(&Path) -> std::io::Result<u64>,
) -> Result<(), String> {
    let mut required = manifest_bytes as u64;
    for entry in &manifest.entries {
        let bytes = if entry.sqlite {
            sqlite_backup_size(Path::new(&entry.original_path))?
        } else {
            fs::metadata(&entry.original_path).map_err(io_error)?.len()
        };
        required = required.saturating_add(bytes);
    }
    let directory = existing_directory(backup_root)?;
    require_space(directory, required, "backup", available_space)
}

pub(super) fn check_staging_space(
    directory: &Path,
    manifest: &RepairManifest,
    available_space: &impl Fn(&Path) -> std::io::Result<u64>,
) -> Result<(), String> {
    let mut largest = HashMap::<&Path, u64>::new();
    for entry in &manifest.entries {
        let original = Path::new(&entry.original_path);
        let parent = original
            .parent()
            .ok_or_else(|| "repair destination path is invalid".to_string())?;
        let source_bytes = fs::metadata(original).map_err(io_error)?.len();
        let backup_bytes = fs::metadata(directory.join(&entry.backup_path))
            .map_err(io_error)?
            .len();
        let bytes = largest.entry(parent).or_default();
        *bytes = (*bytes).max(source_bytes).max(backup_bytes);
    }
    for (parent, bytes) in largest {
        require_space(parent, bytes, "rewrite", available_space)?;
    }
    Ok(())
}

fn existing_directory(path: &Path) -> Result<&Path, String> {
    for candidate in path.ancestors() {
        match fs::metadata(candidate) {
            Ok(metadata) if metadata.is_dir() => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(error)),
            Ok(_) => break,
        }
    }
    Err("repair backup directory is unavailable".to_string())
}

fn sqlite_backup_size(path: &Path) -> Result<u64, String> {
    let connection =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(db_error)?;
    // page_count includes committed pages that still live in the WAL.
    let bytes: i64 = connection
        .query_row(
            "SELECT page_count * page_size FROM pragma_page_count(), pragma_page_size()",
            [],
            |row| row.get(0),
        )
        .map_err(db_error)?;
    u64::try_from(bytes).map_err(|_| "ChatGPT history database has an invalid size".to_string())
}

fn require_space(
    directory: &Path,
    bytes: u64,
    purpose: &str,
    available_space: &impl Fn(&Path) -> std::io::Result<u64>,
) -> Result<(), String> {
    let required = bytes.saturating_add(DISK_RESERVE);
    let available = available_space(directory).map_err(io_error)?;
    if available < required {
        return Err(format!(
            "Not enough free disk space for Codex history {purpose}: {} MiB needed, {} MiB available",
            required.div_ceil(MIB),
            available / MIB
        ));
    }
    Ok(())
}
