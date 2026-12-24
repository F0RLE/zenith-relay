use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path};

use super::super::*;

pub(in crate::diagnostics) fn state() -> &'static DiagnosticState {
    STATE.get_or_init(|| DiagnosticState {
        root: Mutex::new(fallback_root()),
        write_lock: Mutex::new(super::Writers::default()),
        breadcrumb: Mutex::new(None),
    })
}

pub(in crate::diagnostics) fn root_path() -> PathBuf {
    let state = state();
    zenith_relay_core::poison::try_mutex(&state.root)
        .map(|root| root.clone())
        .unwrap_or_else(fallback_root)
}

fn fallback_root() -> PathBuf {
    // A debug override is not trusted until platform::relay_dir validates it.
    // After that, initialize() replaces this early-startup fallback.
    if cfg!(target_os = "windows") {
        absolute_environment_path(env::var_os("LOCALAPPDATA"))
            .unwrap_or_else(env::temp_dir)
            .join(crate::storage_paths::RELAY_DIRECTORY)
    } else if cfg!(target_os = "macos") {
        env::home_dir()
            .and_then(checked_absolute_path)
            .unwrap_or_else(env::temp_dir)
            .join("Library")
            .join("Application Support")
            .join(crate::storage_paths::RELAY_DIRECTORY)
    } else {
        let root = absolute_environment_path(env::var_os("XDG_DATA_HOME"))
            .or_else(|| {
                env::home_dir()
                    .and_then(checked_absolute_path)
                    .map(|home| home.join(".local/share"))
            })
            .unwrap_or_else(env::temp_dir)
            .join(crate::storage_paths::RELAY_DIRECTORY);
        // When XDG state and data coincide, an early error must not create
        // the target of the upcoming whole-directory migration.
        #[cfg(all(target_os = "linux", not(debug_assertions)))]
        if logs_root(&root).starts_with(&root) && !root.exists() {
            let legacy = root.with_file_name("Zenith Relay");
            if legacy.is_dir() {
                return legacy;
            }
        }
        root
    }
}

fn absolute_environment_path(value: Option<std::ffi::OsString>) -> Option<PathBuf> {
    // These optional text overrides apply only to early-startup diagnostics.
    // System home directories and the initialized app root remain native paths.
    let value = value?.into_string().ok()?;
    if value.contains("../") || value.contains("..\\") {
        return None;
    }
    checked_absolute_path(PathBuf::from(value))
}

fn checked_absolute_path(path: PathBuf) -> Option<PathBuf> {
    is_clean_absolute_path(&path).then_some(path)
}

fn is_clean_absolute_path(path: &Path) -> bool {
    path.is_absolute()
        && !path
            .components()
            .any(|component| component == Component::ParentDir)
}

pub(in crate::diagnostics) fn read_debug_marker(root: &Path) -> Result<bool, String> {
    debug_marker_exists(&debug_marker_path(root))
}

pub(in crate::diagnostics) fn write_debug_marker(root: &Path, enabled: bool) -> Result<(), String> {
    if !ensure_layout(root) {
        return Err("diagnostic log directory is unavailable".to_string());
    }
    let marker = debug_marker_path(root);
    match (debug_marker_exists(&marker)?, enabled) {
        (false, true) => OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(marker)
            .map(drop),
        (true, false) => fs::remove_file(marker),
        _ => Ok(()),
    }
    .map_err(|_| "diagnostic debug setting could not be saved".to_string())
}

fn debug_marker_path(root: &Path) -> PathBuf {
    logs_root(root).join(DEBUG_MARKER_FILE)
}

fn debug_marker_exists(marker: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(marker) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => Ok(true),
        Ok(_) => Err("diagnostic debug marker is unsafe".to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err("diagnostic debug setting could not be read".to_string()),
    }
}

pub(in crate::diagnostics) fn ensure_layout(root: &Path) -> bool {
    let logs = logs_root(root);
    if logs.starts_with(root) && !ensure_diagnostic_directory(root) {
        return false;
    }
    for directory in [
        logs.clone(),
        logs.join(ERRORS_DIRECTORY),
        logs.join(CRASHES_DIRECTORY),
        logs.join(OPERATIONS_DIRECTORY),
    ] {
        if !ensure_diagnostic_directory(&directory) {
            return false;
        }
    }
    let readme = logs.join("README.txt");
    let readme_is_real_file = fs::symlink_metadata(&readme)
        .is_ok_and(|metadata| metadata.is_file() && !metadata.file_type().is_symlink());
    if !readme_is_real_file {
        let content = concat!(
            "Zenith Relay diagnostics\n",
            "========================\n",
            "errors/      redacted native and renderer error events (JSONL)\n",
            "crashes/     panic reports with the last safe operation breadcrumb\n",
            "operations/  short lifecycle records useful for import/runtime debugging (JSONL)\n",
            "Memory snapshots are text records in operations/ when debug is enabled.\n",
            "They are taken at startup, debug enable, and when opening Logs/Operations; no polling.\n",
            "Memory values are bytes; unavailable is not zero. Cache budgets are not usage.\n",
            "Process working sets overlap; cache and process figures must not be added.\n",
            "last-stage-* is a bounded marker for the last interrupted operation stage.\n",
            "debug.enabled enables the detailed operation stream and is off by default.\n",
            "pool-rotation records explain admission decisions in operations/ while debug is on.\n",
            "session.active is removed on clean exit; its presence marks an interrupted run.\n",
            "\n",
            "Secrets, cookies, prompts, responses, and raw account identities are not stored here.\n",
            "Attach only the relevant redacted file when reporting a problem.\n",
        );
        let _ = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(readme)
            .and_then(|mut file| file.write_all(content.as_bytes()));
    }
    true
}

pub(super) fn ensure_diagnostic_directory(path: &Path) -> bool {
    is_clean_absolute_path(path) && crate::files::ensure_real_directory(path).is_ok()
}

// Keep checking the path boundary, but do not recreate/check every sibling
// directory and README for every event. Full layout setup belongs to startup.
pub(in crate::diagnostics::persist) fn ensure_area(root: &Path, area: &str) -> Option<PathBuf> {
    let logs = logs_root(root);
    let directory = logs.join(area);
    ((!logs.starts_with(root) || ensure_diagnostic_directory(root))
        && ensure_diagnostic_directory(&logs)
        && ensure_diagnostic_directory(&directory))
    .then_some(directory)
}

pub(super) fn regular_files(
    directory: &Path,
) -> io::Result<impl Iterator<Item = io::Result<fs::DirEntry>>> {
    Ok(fs::read_dir(directory)?.filter_map(|entry| {
        entry
            .and_then(|entry| {
                let kind = entry.file_type()?;
                Ok((kind.is_file() && !kind.is_symlink()).then_some(entry))
            })
            .transpose()
    }))
}

pub(super) fn regular_files_with_prefix(
    directory: &Path,
    prefix: &str,
) -> impl Iterator<Item = (String, PathBuf)> {
    regular_files(directory)
        .into_iter()
        .flatten()
        .filter_map(move |entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            name.starts_with(prefix).then(|| (name, entry.path()))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn diagnostic_environment_roots_reject_relative_and_parent_paths() {
        for value in [
            None,
            Some(OsString::new()),
            Some(OsString::from("relative")),
        ] {
            assert!(absolute_environment_path(value).is_none());
        }
        let root = crate::diagnostics::tests::test_root("environment-root");
        assert!(
            absolute_environment_path(Some(root.clone().into_os_string())) == Some(root.clone())
        );
        let dotted = root.join("valid..directory");
        assert!(absolute_environment_path(Some(dotted.clone().into_os_string())) == Some(dotted));
        assert!(
            absolute_environment_path(Some(root.join("..").join("outside").into_os_string()))
                .is_none()
        );
    }

    #[cfg(unix)]
    #[test]
    fn native_system_roots_preserve_non_unicode_paths() {
        use std::os::unix::ffi::OsStringExt;
        let root = crate::diagnostics::tests::test_root("native-environment-root")
            .join(OsString::from_vec(vec![b'n', 0xff]));
        assert!(checked_absolute_path(root.clone()) == Some(root.clone()));
        assert!(absolute_environment_path(Some(root.into_os_string())).is_none());
    }

    #[test]
    fn diagnostic_directory_creation_rejects_relative_and_parent_paths() {
        assert!(!ensure_diagnostic_directory(Path::new(
            "relative-diagnostic-root"
        )));
        let root =
            crate::diagnostics::tests::test_root("invalid-environment-root").join("uncreated");
        assert!(!ensure_diagnostic_directory(
            &root.join("..").join("outside")
        ));
        assert!(!root.exists());
    }
}
