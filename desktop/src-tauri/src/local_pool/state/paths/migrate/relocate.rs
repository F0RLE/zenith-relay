use super::*;
use crate::files::{read_regular_file_bounded, stage_private_write};

pub(super) fn check_directory(path: &Path) -> Result<bool> {
    match metadata_if_present(path)? {
        None => Ok(false),
        Some(metadata) if is_real_directory(&metadata) => Ok(true),
        Some(_) => Err(directory_required(path, "storage directory")),
    }
}

fn conflict(path: &Path) -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::RecoveryRequired,
        format!(
            "conflicting storage entries; both preserved: {}",
            path.display()
        ),
    )
}

/// Browser profiles and pending work are indivisible. Never merge two sets
/// of cookies, SQLite files or lock records, or follow a redirected profile.
pub(super) fn move_tree(old: &Path, new: &Path) -> Result<()> {
    if !check_directory(old)? {
        return Ok(());
    }
    ensure_storage_destination(new.parent().unwrap(), "storage destination parent")?;
    // During an in-place update WebView2 can outlive the previous process
    // briefly. Retry a sharing violation, never an unrelated I/O failure.
    for attempt in 0.. {
        if check_directory(new)? {
            return Err(conflict(new));
        }
        match fs::rename(old, new) {
            Ok(()) => break,
            Err(error)
                if cfg!(windows)
                    && attempt < 20
                    && matches!(error.raw_os_error(), Some(5 | 32 | 33)) =>
            {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(error) => return Err(io_error(error)),
        }
    }
    Ok(())
}

pub(super) fn preferences_and_catalogs(paths: &StoragePaths) -> Result<()> {
    for (folder, destination) in [
        ("preferences", paths.application_launch_settings_file()),
        ("preferences", paths.ui_language_file()),
        ("preferences", paths.hosted_loopback_ca_file()),
        ("catalogs", paths.pricing_catalog_file()),
        ("catalogs", paths.model_metadata_catalog_file()),
    ] {
        let source = paths
            .data_root()
            .join(folder)
            .join(destination.file_name().unwrap());
        relocate_file(&source, &destination)?;
    }
    Ok(())
}

// XDG_CONFIG_HOME, XDG_CACHE_HOME and XDG_STATE_HOME may be on other
// filesystems. Publish a synced private file before retiring the original.
// A crash between these steps leaves identical copies, safe to resume.
fn relocate_file(source: &Path, destination: &Path) -> Result<()> {
    relocate_using(source, destination, |from, to| fs::rename(from, to))
}

fn relocate_using(
    source: &Path,
    destination: &Path,
    rename: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> Result<()> {
    const MAX_BYTES: u64 = 64 * 1024 * 1024;
    let Some(metadata) = metadata_if_present(source)? else {
        return Ok(());
    };
    if !is_regular_file(&metadata) {
        return Err(conflict(source));
    }
    ensure_storage_destination(destination.parent().unwrap(), "storage destination parent")?;
    if metadata_if_present(destination)?.is_none() {
        match rename(source, destination) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
                let bytes = read_regular_file_bounded(source, MAX_BYTES).map_err(io_error)?;
                stage_private_write(destination, &bytes)
                    .and_then(|stage| stage.commit())
                    .map_err(io_error)?;
            }
            Err(e) => return Err(io_error(e)),
        }
    }
    if read_regular_file_bounded(source, MAX_BYTES).map_err(io_error)?
        != read_regular_file_bounded(destination, MAX_BYTES).map_err(io_error)?
    {
        return Err(conflict(destination));
    }
    fs::remove_file(source).map_err(io_error)
}

pub(super) fn logs(old: &Path, new: &Path) -> Result<()> {
    if old == new || !check_directory(old)? {
        return Ok(());
    }
    if !check_directory(new)? {
        ensure_storage_destination(new.parent().unwrap(), "log parent")?;
        match fs::rename(old, new) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {}
            Err(e) => return Err(io_error(e)),
        }
    }
    // A pre-setup diagnostic can already have created the destination.
    // Keep unrelated files and conflicting historical logs at the old path.
    // Finish interrupted marker copies as well. Leaving the old debug marker
    // behind would re-enable detailed logging after the user turned it off.
    for marker in ["debug.enabled", "session.active"] {
        relocate_file(&old.join(marker), &new.join(marker))?;
    }
    for area in ["", "errors", "operations", "crashes"] {
        let from = old.join(area);
        let to = new.join(area);
        if !check_directory(&from)? {
            continue;
        }
        check_directory(&to)?;
        for entry in fs::read_dir(&from).map_err(io_error)? {
            let entry = entry.map_err(io_error)?;
            let target = to.join(entry.file_name());
            if area.is_empty() && entry.file_name() != "README.txt" {
                continue;
            }
            if entry.file_type().map_err(io_error)?.is_file()
                && metadata_if_present(&target)?.is_none()
            {
                relocate_file(&entry.path(), &target)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cross_device_move_retries_a_failed_private_write_without_losing_the_source() {
        let root = crate::files::test_temp_root("cross-device");
        let old = root.join("preference.json");
        let new = root.join("other-device/preference.json");
        let relocate =
            || relocate_using(&old, &new, |_, _| Err(io::ErrorKind::CrossesDevices.into()));
        fs::write(&old, "original").unwrap();
        crate::files::fail_next_atomic_write(new.clone());
        assert!(relocate().is_err());
        assert_eq!(fs::read(&old).unwrap(), b"original");
        assert!(!new.exists());
        relocate().unwrap();
        assert_eq!(fs::read(&new).unwrap(), b"original");
        assert!(!old.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn upgrades_mac_and_linux_homes_and_survives_an_empty_catalog_cache() {
        for linux in [true, false] {
            let home = crate::files::test_temp_root("storage-system");
            let paths = StoragePaths::test_system(&home, linux);
            let root = paths.root();
            let legacy = root.with_file_name("Zenith Relay");
            for (name, content) in [
                ("data/preferences/application-launch.json", "launch"),
                ("data/catalogs/models-dev.json", "models"),
                ("data/database/relay.sqlite", "database"),
                ("data/database/relay.sqlite-wal", "pending"),
                ("data/vault/secrets.enc", "fixture"),
                ("logs/errors/history.jsonl", "event"),
                ("cache/webview/EBWebView/state", "profile"),
                ("recovery/applications/example", "backup"),
            ] {
                let file = legacy.join(name);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, content).unwrap();
            }
            if linux {
                crate::platform::adopt_linux_root(root).unwrap();
            }
            migrate_to(paths.clone()).unwrap();
            assert_eq!(
                fs::read(paths.model_metadata_catalog_file()).unwrap(),
                b"models"
            );
            assert!(!paths.cache_root().starts_with(root));
            assert!(!paths.logs_root().starts_with(root));
            assert_eq!(!paths.config_root().starts_with(root), linux);
            fs::remove_dir_all(paths.cache_root()).unwrap();
            migrate_to(paths.clone()).unwrap();
            for (file, content) in [
                (paths.application_launch_settings_file(), "launch"),
                (paths.database_file(), "database"),
                (paths.database_root().join("relay.sqlite-wal"), "pending"),
                (paths.vault_root().join("secrets.enc"), "fixture"),
                (paths.error_logs_root().join("history.jsonl"), "event"),
                (paths.webview_root().join("EBWebView/state"), "profile"),
                (paths.recovery_root().join("applications/example"), "backup"),
            ] {
                assert_eq!(fs::read_to_string(file).unwrap(), content);
            }
            fs::remove_dir_all(home).unwrap();
        }
    }

    #[test]
    fn merges_old_logs_without_replacing_new_startup_diagnostics() {
        let root = crate::files::test_temp_root("relocated-logs");
        let old = root.join("logs");
        let new = root.join("state");
        for dir in [&old, &new] {
            fs::create_dir_all(dir.join("errors")).unwrap();
        }
        fs::write(old.join("debug.enabled"), "").unwrap();
        fs::write(new.join("debug.enabled"), "").unwrap();
        fs::write(old.join("errors/today.jsonl"), "old").unwrap();
        fs::write(new.join("errors/today.jsonl"), "new").unwrap();
        fs::write(old.join("errors/yesterday.jsonl"), "older").unwrap();
        logs(&old, &new).unwrap();
        assert!(new.join("debug.enabled").is_file());
        fs::remove_file(new.join("debug.enabled")).unwrap();
        logs(&old, &new).unwrap();
        assert!(!new.join("debug.enabled").exists());
        assert_eq!(fs::read(new.join("errors/today.jsonl")).unwrap(), b"new");
        assert_eq!(fs::read(old.join("errors/today.jsonl")).unwrap(), b"old");
        assert_eq!(
            fs::read(new.join("errors/yesterday.jsonl")).unwrap(),
            b"older"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn upgrades_current_profiles_without_adopting_abandoned_sign_ins() {
        let root = crate::files::test_temp_root("storage-upgrade");
        let moves = [
            (
                "data/preferences/ui-language.json",
                "config/ui-language.json",
            ),
            (
                "data/preferences/hosted-loopback-ca.json",
                "config/hosted-loopback-ca.json",
            ),
            (
                "data/preferences/application-launch.json",
                "config/application-launch.json",
            ),
            (
                "data/catalogs/models-dev.json",
                "cache/catalogs/models-dev.json",
            ),
            (
                "cache/webview/EBWebView/state",
                "profiles/desktop/EBWebView/state",
            ),
            (
                "data/hosted-webviews/site/state",
                "profiles/hosted/site/state",
            ),
            ("cache/imports/pending", "temp/imports/pending"),
            ("cache/oauth_pending/pending", "temp/oauth_pending/pending"),
            ("cache/locks/lease", "temp/locks/lease"),
            ("cache/repair_previews/item", "temp/repair_previews/item"),
        ];
        for (old, _) in moves {
            fs::create_dir_all(root.join(old).parent().unwrap()).unwrap();
            fs::write(root.join(old), old).unwrap();
        }
        fs::create_dir_all(root.join("cache/sign-in/unused")).unwrap();
        migrate_storage_layout(&root).unwrap();
        migrate_storage_layout(&root).unwrap();
        for (old, new) in moves {
            assert_eq!(fs::read_to_string(root.join(new)).unwrap(), old);
            assert!(!root.join(old).exists());
        }
        assert!(root.join("cache/sign-in/unused").is_dir());
        assert!(!root.join("temp/sign-in").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resumes_a_copied_setting_but_never_overwrites_a_different_one_or_merges_profiles() {
        let root = crate::files::test_temp_root("storage-conflict");
        let old = root.join("data/preferences/ui-language.json");
        let new = root.join("config/ui-language.json");
        fs::create_dir_all(old.parent().unwrap()).unwrap();
        fs::create_dir_all(new.parent().unwrap()).unwrap();
        fs::write(&old, "one").unwrap();
        fs::write(&new, "two").unwrap();
        assert_eq!(
            migrate_storage_layout(&root).unwrap_err().code,
            ErrorCode::RecoveryRequired
        );
        assert_eq!(fs::read(&old).unwrap(), b"one");
        assert_eq!(fs::read(&new).unwrap(), b"two");
        fs::write(&new, "one").unwrap();
        fs::create_dir_all(root.join("cache/webview/first")).unwrap();
        fs::create_dir_all(root.join("profiles/desktop/second")).unwrap();
        assert_eq!(
            migrate_storage_layout(&root).unwrap_err().code,
            ErrorCode::RecoveryRequired
        );
        assert!(!old.exists());
        assert!(root.join("cache/webview/first").is_dir());
        assert!(root.join("profiles/desktop/second").is_dir());
        fs::remove_dir_all(root).unwrap();
    }
}
