use super::super::super::store::migrate_database_layout;
use crate::{
    files::{
        EnsureDirectoryError, ensure_real_directory, is_real_directory, symlink_metadata_if_present,
    },
    local_pool::error::{ErrorCode, LocalPoolError, Result},
    storage_paths::StoragePaths,
};
use std::{fs, io, path::Path};

mod relocate;

const APPLICATIONS_DIR: &str = "applications";
const CHATGPT_DIR: &str = "chatgpt";
const OPERATIONS_DIR: &str = "operations";
const HISTORY_REPAIR_DIR: &str = "history-repair";
const LEGACY_KEYRING_MIGRATION_MARKER: &str = ".legacy-keyring-migrated-v1";
const LEGACY_WEBVIEW_DIRECTORY: &str = "com.zenith.codex";

/// Moves Relay-owned artifacts from previous flat layouts into the current
/// categorized layout. Existing recovery entries win; a conflicting durable
/// file aborts the migration rather than choosing one copy and losing state.
/// Only the known legacy locations and Relay's resolved OS folders participate.
pub(crate) fn migrate_storage_layout(root: &Path) -> Result<()> {
    migrate_to(StoragePaths::from_root(root))
}

fn migrate_to(paths: StoragePaths) -> Result<()> {
    let root = paths.root();
    migrate_database_layout(root)?;
    let old_cache = root.join("cache");
    for directory in [
        old_cache.clone(),
        paths.data_root().join("preferences"),
        paths.data_root().join("catalogs"),
        paths.profiles_root(),
        paths.transient_root(),
        paths.config_root(),
        paths.cache_root(),
        paths.catalog_root(),
        paths.recovery_root(),
    ] {
        relocate::check_directory(&directory)?;
    }
    migrate_recovery_layout(&paths)?;
    migrate_durable_files(&paths)?;
    relocate::preferences_and_catalogs(&paths)?;
    // Old diagnostics are optional. An unreadable log must not lock the user
    // out of a healthy database. Never unlink an unpublished source.
    let _ = relocate::logs(&root.join("logs"), &paths.logs_root());
    relocate::move_tree(&old_cache.join("webview"), &paths.webview_root())?;
    relocate::move_tree(
        &paths.data_root().join("hosted-webviews"),
        &paths.hosted_webviews_root(),
    )?;
    for name in ["imports", "oauth_pending", "repair_previews", "locks"] {
        relocate::move_tree(&old_cache.join(name), &paths.transient_root().join(name))?;
    }
    // Previous sign-in profiles are never reopened or adopted.
    migrate_webview_layout(&old_cache, &paths)?;
    migrate_directory(
        &old_cache.join("deployments"),
        &paths.exports_root().join("deployments"),
    )?;
    Ok(())
}

fn migrate_recovery_layout(paths: &StoragePaths) -> Result<()> {
    let recovery = paths.recovery_root();
    migrate_directory(
        &recovery.join("profiles"),
        &recovery.join(APPLICATIONS_DIR).join(CHATGPT_DIR),
    )?;
    migrate_directory(
        &recovery.join("client-config"),
        &recovery
            .join(APPLICATIONS_DIR)
            .join(CHATGPT_DIR)
            .join("client-config"),
    )?;
    migrate_directory(
        &recovery.join("history-repair"),
        &recovery.join(OPERATIONS_DIR).join(HISTORY_REPAIR_DIR),
    )?;
    Ok(())
}

fn migrate_durable_files(paths: &StoragePaths) -> Result<()> {
    for (source, destination) in [
        (
            paths.data_root().join("secrets.enc"),
            paths.vault_root().join("secrets.enc"),
        ),
        (
            paths.data_root().join("secrets.enc.bak"),
            paths.vault_root().join("secrets.enc.bak"),
        ),
        (
            paths.data_root().join("litellm-prices.json"),
            paths.data_root().join("catalogs/litellm-prices.json"),
        ),
        (
            paths.data_root().join("models-dev.json"),
            paths.data_root().join("catalogs/models-dev.json"),
        ),
    ] {
        migrate_regular_file(&source, &destination)?;
    }
    migrate_keyring_marker(paths)
}

fn migrate_keyring_marker(paths: &StoragePaths) -> Result<()> {
    let marker_path = paths.data_root().join(LEGACY_KEYRING_MIGRATION_MARKER);
    let Some(marker_metadata) = metadata_if_present(&marker_path)? else {
        return Ok(());
    };
    if !is_regular_file(&marker_metadata) || marker_metadata.len() != 0 {
        return Err(LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            format!(
                "legacy keyring migration marker is unsafe: {}",
                marker_path.display()
            ),
        ));
    }

    let destination = paths.keyring_migration_marker();
    match metadata_if_present(&destination)? {
        Some(metadata) if is_regular_file(&metadata) => {
            fs::remove_file(&marker_path).map_err(io_error)
        }
        Some(_) => Err(LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            format!(
                "keyring migration marker destination is unsafe: {}",
                destination.display()
            ),
        )),
        None => rename_with_parent(&marker_path, &destination),
    }
}

fn migrate_webview_layout(old_cache: &Path, paths: &StoragePaths) -> Result<()> {
    let source = old_cache.join(LEGACY_WEBVIEW_DIRECTORY);
    let Some(source_metadata) = metadata_if_present(&source)? else {
        return Ok(());
    };
    if !is_real_directory(&source_metadata) {
        return Err(LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            format!("legacy storage path is unsafe: {}", source.display()),
        ));
    }
    let destination = paths.webview_root();
    match metadata_if_present(&destination)? {
        Some(metadata) if is_real_directory(&metadata) => Ok(()),
        Some(_) => Err(LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            format!("storage destination is unsafe: {}", destination.display()),
        )),
        None => rename_with_parent(&source, &destination),
    }
}

fn migrate_directory(source: &Path, destination: &Path) -> Result<()> {
    let Some(source_metadata) = metadata_if_present(source)? else {
        return Ok(());
    };
    if !is_real_directory(&source_metadata) {
        return Err(directory_required(source, "legacy storage path"));
    }
    ensure_storage_destination(destination, "storage destination")?;
    for directory_entry in fs::read_dir(source).map_err(io_error)? {
        let directory_entry = directory_entry.map_err(io_error)?;
        let source_entry = directory_entry.path();
        let destination_entry = destination.join(directory_entry.file_name());
        if destination_entry.exists() {
            continue;
        }
        fs::rename(&source_entry, &destination_entry).map_err(io_error)?;
    }
    if fs::read_dir(source).map_err(io_error)?.next().is_none() {
        fs::remove_dir(source).map_err(io_error)?;
    }
    Ok(())
}

fn migrate_regular_file(source: &Path, destination: &Path) -> Result<()> {
    let Some(source_metadata) = metadata_if_present(source)? else {
        return Ok(());
    };
    if !is_regular_file(&source_metadata) {
        return Err(LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            format!("legacy storage file is unsafe: {}", source.display()),
        ));
    }
    if metadata_if_present(destination)?.is_some() {
        return Err(LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            format!(
                "both legacy and categorized storage files exist: {} and {}",
                source.display(),
                destination.display()
            ),
        ));
    }
    rename_with_parent(source, destination)
}

fn rename_with_parent(source: &Path, destination: &Path) -> Result<()> {
    let parent = destination.parent().ok_or_else(|| {
        LocalPoolError::new(
            ErrorCode::Io,
            format!("storage path has no parent: {}", destination.display()),
        )
    })?;
    ensure_storage_destination(parent, "storage destination parent")?;
    fs::rename(source, destination).map_err(io_error)
}

fn ensure_storage_destination(path: &Path, description: &str) -> Result<()> {
    ensure_real_directory(path).map_err(|error| match error {
        EnsureDirectoryError::NotRealDirectory => directory_required(path, description),
        EnsureDirectoryError::Create(error) | EnsureDirectoryError::Inspect(error) => {
            io_error(error)
        }
    })
}

fn directory_required(path: &Path, description: &str) -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::RecoveryRequired,
        format!("{description} must be a real directory: {}", path.display()),
    )
}

fn is_regular_file(metadata: &fs::Metadata) -> bool {
    metadata.is_file() && !crate::files::is_link_or_reparse_point(metadata)
}

fn metadata_if_present(path: &Path) -> Result<Option<fs::Metadata>> {
    symlink_metadata_if_present(path).map_err(io_error)
}

fn io_error(error: io::Error) -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::Io,
        format!("storage layout migration failed: {error}"),
    )
}

#[cfg(test)]
mod tests {
    use super::{ErrorCode, LEGACY_KEYRING_MIGRATION_MARKER, StoragePaths, migrate_storage_layout};
    use std::fs;

    #[test]
    fn migrates_legacy_recovery_directories_without_overwriting_conflicts() {
        let root = temp_root("legacy-recovery");
        let legacy = root.join("recovery").join("profiles");
        let current_layout = root.join("recovery").join("applications").join("chatgpt");
        fs::create_dir_all(&legacy).unwrap();
        fs::create_dir_all(&current_layout).unwrap();
        fs::write(legacy.join("moved.json"), "legacy").unwrap();
        fs::write(legacy.join("conflict.json"), "legacy-value").unwrap();
        fs::write(current_layout.join("conflict.json"), "current-value").unwrap();

        migrate_storage_layout(&root).unwrap();

        assert_eq!(
            fs::read_to_string(current_layout.join("moved.json")).unwrap(),
            "legacy"
        );
        assert_eq!(
            fs::read_to_string(current_layout.join("conflict.json")).unwrap(),
            "current-value"
        );
        assert!(legacy.join("conflict.json").exists());
        migrate_storage_layout(&root).unwrap();
        assert!(legacy.join("conflict.json").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn file_in_place_of_migration_directory_preserves_legacy_data() {
        let root = temp_root("recovery-destination-file");
        let legacy = root.join("recovery/profiles");
        let destination = root.join("recovery/applications/chatgpt");
        fs::create_dir_all(&legacy).unwrap();
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        fs::write(legacy.join("profile.json"), "legacy").unwrap();
        fs::write(&destination, "conflict").unwrap();

        let error = migrate_storage_layout(&root).unwrap_err();
        assert_eq!(error.code, ErrorCode::RecoveryRequired);
        assert_eq!(
            fs::read_to_string(legacy.join("profile.json")).unwrap(),
            "legacy"
        );
        assert_eq!(fs::read_to_string(destination).unwrap(), "conflict");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn migrates_relay_owned_files_into_separate_categories() {
        let root = temp_root("categorized");
        let data_dir = root.join("data");
        let cache = root.join("cache");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(cache.join("com.zenith.codex")).unwrap();
        fs::create_dir_all(cache.join("deployments").join("deployment-a")).unwrap();
        fs::write(data_dir.join("secrets.enc"), "synthetic-encrypted-data").unwrap();
        fs::write(data_dir.join("secrets.enc.bak"), "synthetic-backup").unwrap();
        fs::write(data_dir.join("litellm-prices.json"), "prices").unwrap();
        fs::write(data_dir.join("models-dev.json"), "metadata").unwrap();
        fs::write(data_dir.join(".legacy-keyring-migrated-v1"), "").unwrap();
        fs::write(cache.join("com.zenith.codex").join("profile"), "webview").unwrap();
        fs::write(
            cache
                .join("deployments")
                .join("deployment-a")
                .join("compose.yaml"),
            "bundle",
        )
        .unwrap();

        migrate_storage_layout(&root).unwrap();

        assert_eq!(
            fs::read_to_string(root.join("data/vault/secrets.enc")).unwrap(),
            "synthetic-encrypted-data"
        );
        assert!(root.join("data/vault/secrets.enc.bak").exists());
        assert!(root.join("cache/catalogs/litellm-prices.json").exists());
        assert!(root.join("cache/catalogs/models-dev.json").exists());
        assert!(root.join("data/migrations/keyring-v1.complete").exists());
        assert!(!root.join("data/.legacy-keyring-migrated-v1").exists());
        assert!(root.join("profiles/desktop/profile").exists());
        assert!(!root.join("cache/com.zenith.codex").exists());
        assert!(
            root.join("exports/deployments/deployment-a/compose.yaml")
                .exists()
        );
        assert!(!root.join("cache/deployments").exists());

        migrate_storage_layout(&root).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn preserves_both_copies_when_a_durable_migration_conflicts() {
        let root = temp_root("conflict");
        let data_dir = root.join("data");
        fs::create_dir_all(data_dir.join("catalogs")).unwrap();
        fs::write(data_dir.join("litellm-prices.json"), "legacy").unwrap();
        fs::write(data_dir.join("catalogs/litellm-prices.json"), "current").unwrap();

        let error = migrate_storage_layout(&root).unwrap_err();
        assert_eq!(error.code, ErrorCode::RecoveryRequired);
        assert_eq!(
            fs::read_to_string(data_dir.join("litellm-prices.json")).unwrap(),
            "legacy"
        );
        assert_eq!(
            fs::read_to_string(data_dir.join("catalogs/litellm-prices.json")).unwrap(),
            "current"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn existing_webview_directory_wins_but_a_non_directory_blocks_migration() {
        let root = temp_root("webview-conflict");
        let paths = StoragePaths::from_root(&root);
        let legacy = paths.cache_root().join(super::LEGACY_WEBVIEW_DIRECTORY);
        let current = paths.webview_root();
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("profile"), "legacy").unwrap();
        fs::create_dir_all(current.parent().unwrap()).unwrap();
        fs::write(&current, "not a directory").unwrap();

        let error = migrate_storage_layout(&root).unwrap_err();
        assert_eq!(error.code, ErrorCode::RecoveryRequired);
        assert_eq!(fs::read_to_string(&current).unwrap(), "not a directory");

        fs::remove_file(&current).unwrap();
        fs::create_dir(&current).unwrap();
        fs::write(current.join("profile"), "current").unwrap();
        migrate_storage_layout(&root).unwrap();
        assert_eq!(
            fs::read_to_string(legacy.join("profile")).unwrap(),
            "legacy"
        );
        assert_eq!(
            fs::read_to_string(current.join("profile")).unwrap(),
            "current"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_an_empty_legacy_keyring_marker_can_be_removed_as_redundant() {
        let root = temp_root("marker-conflict");
        let paths = StoragePaths::from_root(&root);
        let legacy = paths.data_root().join(LEGACY_KEYRING_MIGRATION_MARKER);
        let current = paths.keyring_migration_marker();
        fs::create_dir_all(current.parent().unwrap()).unwrap();
        fs::write(&legacy, "unexpected contents").unwrap();
        fs::write(&current, "current").unwrap();

        let error = migrate_storage_layout(&root).unwrap_err();
        assert_eq!(error.code, ErrorCode::RecoveryRequired);
        assert_eq!(fs::read_to_string(&legacy).unwrap(), "unexpected contents");

        fs::write(&legacy, "").unwrap();
        migrate_storage_layout(&root).unwrap();
        assert!(!legacy.exists());
        assert_eq!(fs::read_to_string(&current).unwrap(), "current");
        fs::remove_dir_all(root).unwrap();
    }

    fn temp_root(label: &str) -> std::path::PathBuf {
        crate::files::test_temp_root(&format!("layout-{label}"))
    }
}
