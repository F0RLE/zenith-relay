use crate::{
    files::{self, EnsureDirectoryError},
    storage_paths::RELAY_DIRECTORY,
};
use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};
use tauri::{AppHandle, Manager};

pub(crate) mod appearance;
pub mod localization;

pub fn platform_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

pub fn system_locale() -> Option<String> {
    sys_locale::get_locale().or_else(|| env::var("LANG").ok())
}

pub fn default_codex_home() -> PathBuf {
    resolve_codex_home().unwrap_or_else(|error| panic!("{error}"))
}

/// Same-user launch settings select the local OpenCode profile; IPC carries no path override.
pub fn default_opencode_config_path() -> PathBuf {
    opencode_config_path(
        env::var_os("OPENCODE_CONFIG"),
        env::var_os("OPENCODE_CONFIG_DIR"),
        env::var_os("XDG_CONFIG_HOME"),
        user_home(),
    )
}

fn opencode_config_path(
    explicit_file: Option<OsString>,
    config_dir: Option<OsString>,
    xdg_config_home: Option<OsString>,
    home: PathBuf,
) -> PathBuf {
    if let Some(path) = explicit_file.filter(|path| !path.is_empty()) {
        return PathBuf::from(path);
    }
    let directory = config_dir.filter(|path| !path.is_empty()).map_or_else(
        || {
            xdg_config_home
                .filter(|path| !path.is_empty())
                .map_or_else(|| home.join(".config"), PathBuf::from)
                .join("opencode")
        },
        PathBuf::from,
    );
    existing_opencode_config(&directory)
}

fn existing_opencode_config(directory: &Path) -> PathBuf {
    // OpenCode 2 loads JSONC after JSON. Do not bypass an unsafe existing target.
    let jsonc = directory.join("opencode.jsonc");
    match fs::symlink_metadata(&jsonc) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            directory.join("opencode.json")
        }
        _ => jsonc,
    }
}

pub fn resolve_codex_home() -> Result<PathBuf, String> {
    resolve_codex_home_from(env::var_os("CODEX_HOME"), user_home())
}

fn resolve_codex_home_from(
    configured_home: Option<OsString>,
    home: PathBuf,
) -> Result<PathBuf, String> {
    let Some(configured_home) = configured_home.filter(|home_path_text| !home_path_text.is_empty())
    else {
        return Ok(home.join(".codex"));
    };
    let configured = PathBuf::from(configured_home);
    let metadata = fs::metadata(&configured).map_err(|error| {
        format!(
            "CODEX_HOME must point to an existing directory ({}): {error}",
            configured.display()
        )
    })?;
    if !metadata.is_dir() {
        return Err(format!(
            "CODEX_HOME must point to a directory: {}",
            configured.display()
        ));
    }
    fs::canonicalize(&configured).map_err(|error| {
        format!(
            "failed to resolve CODEX_HOME {}: {error}",
            configured.display()
        )
    })
}

fn user_home() -> PathBuf {
    if cfg!(windows) {
        env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
    } else {
        env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

fn local_app_data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_local_data_dir()
        .map_err(|error| format!("failed to resolve local app data directory: {error}"))
}

pub fn relay_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let local = local_app_data_dir(app)?;
    #[cfg(debug_assertions)]
    if let Some(root) = relay_dir_override(env::var_os("ZENITH_RELAY_DEV_DATA_DIR"))? {
        let parent = local.parent().ok_or("missing local data parent")?;
        check_dev_root(&root, crate::storage_paths::release_roots(parent))?;
        return Ok(root);
    }
    relay_dir_from_local(&local)
}

/// Only the primary release instance may adopt the old XDG data directory.
/// A rename keeps SQLite and every WAL sidecar together.
#[cfg(any(all(target_os = "linux", not(debug_assertions)), test))]
pub(crate) fn adopt_linux_root(root: &Path) -> Result<(), String> {
    let old = root.with_file_name("Zenith Relay");
    let inspect = |path: &Path| {
        files::symlink_metadata_if_present(path)
            .map_err(|_| "could not inspect Relay data directories")
    };
    if let Some(metadata) = inspect(&old)? {
        if !files::is_real_directory(&metadata) || inspect(root)?.is_some() {
            return Err("cannot choose between legacy and current Relay data directories".into());
        }
        fs::rename(old, root).map_err(|_| "could not relocate the legacy Relay data directory")?;
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn relay_dir_override(
    override_value: Option<std::ffi::OsString>,
) -> Result<Option<PathBuf>, String> {
    let Some(override_value) = override_value else {
        return Ok(None);
    };
    let root = PathBuf::from(override_value);
    if !root.is_absolute()
        || root
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err("ZENITH_RELAY_DEV_DATA_DIR must be absolute and contain no '..'".into());
    }
    Ok(Some(root))
}

// Resolve existing ancestors before creating anything, including when the
// override is a new directory below a link into the release installation.
#[cfg(debug_assertions)]
fn check_dev_root(root: &Path, protected: Vec<PathBuf>) -> Result<(), &'static str> {
    fn comparison_path(path: &Path) -> Result<PathBuf, &'static str> {
        for ancestor in path.ancestors() {
            match fs::canonicalize(ancestor) {
                Ok(base) => {
                    let full = base.join(path.strip_prefix(ancestor).unwrap());
                    return if cfg!(any(windows, target_os = "macos")) {
                        Ok(PathBuf::from(full.to_string_lossy().to_lowercase()))
                    } else {
                        Ok(full)
                    };
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => break,
            }
        }
        Err("cannot resolve development and release storage directories")
    }
    let dev = comparison_path(root)?;
    for path in protected {
        let release = comparison_path(&path)?;
        if dev.starts_with(&release) || release.starts_with(&dev) {
            return Err("development storage cannot overlap the release profile");
        }
    }
    Ok(())
}

fn relay_dir_from_local(local_app_data: &Path) -> Result<PathBuf, String> {
    local_app_data
        .parent()
        .map(|parent| parent.join(RELAY_DIRECTORY))
        .ok_or_else(|| "local app data directory has no parent".to_string())
}

#[cfg(not(target_os = "macos"))]
pub fn webview_data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    webview_data_dir_from_root(&relay_dir(app)?)
}

#[cfg(any(not(target_os = "macos"), test))]
fn webview_data_dir_from_root(root: &Path) -> Result<PathBuf, String> {
    let directory = crate::storage_paths::StoragePaths::from_root(root).webview_root();
    ensure_local_data_directory(&directory)?;
    if cfg!(windows) {
        Ok(directory)
    } else {
        let profile = directory.join("EBWebView");
        ensure_local_data_directory(&profile)?;
        Ok(profile)
    }
}

pub(crate) fn ensure_local_data_directory(path: &Path) -> Result<(), String> {
    files::ensure_real_directory(path).map_err(|error| match error {
        EnsureDirectoryError::NotRealDirectory => format!(
            "local data path must be a real directory: {}",
            path.display()
        ),
        EnsureDirectoryError::Create(error) => format!(
            "failed to create local data directory {}: {error}",
            path.display()
        ),
        EnsureDirectoryError::Inspect(error) => format!(
            "failed to inspect local data directory {}: {error}",
            path.display()
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branded_data_and_webview_paths_are_stable() {
        let parent = crate::files::test_temp_root("branded-webview");
        let local = parent.join("com.zenith.relay");
        let root = relay_dir_from_local(&local).unwrap();
        assert_eq!(root, parent.join(RELAY_DIRECTORY));
        let expected = if cfg!(windows) {
            root.join("profiles/desktop")
        } else {
            root.join("profiles/desktop/EBWebView")
        };
        assert_eq!(webview_data_dir_from_root(&root).unwrap(), expected);
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn linux_adoption_keeps_the_store_together_and_refuses_two_roots() {
        let parent = crate::files::test_temp_root("linux-adoption");
        let old = parent.join("Zenith Relay");
        let root = parent.join("zenith-relay");
        fs::create_dir(&old).unwrap();
        fs::write(old.join("relay.sqlite-wal"), "pending").unwrap();
        adopt_linux_root(&root).unwrap();
        adopt_linux_root(&root).unwrap();
        assert_eq!(fs::read(root.join("relay.sqlite-wal")).unwrap(), b"pending");
        fs::create_dir(&old).unwrap();
        assert!(adopt_linux_root(&root).is_err());
        assert!(old.exists() && root.exists());
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn branded_root_is_a_sibling_of_the_platform_data_directory() {
        for local in [
            PathBuf::from("windows-local-data").join("com.zenith.relay"),
            PathBuf::from("macos-application-support").join("com.zenith.relay"),
            PathBuf::from("linux-xdg-data").join("com.zenith.relay"),
        ] {
            assert_eq!(
                relay_dir_from_local(&local).unwrap(),
                local.parent().unwrap().join(RELAY_DIRECTORY)
            );
        }
    }

    #[test]
    fn legacy_tauri_identifier_keeps_the_same_relay_owned_root() {
        let parent = PathBuf::from("local-data");
        assert_eq!(
            relay_dir_from_local(&parent.join("com.zenith.codex")).unwrap(),
            relay_dir_from_local(&parent.join("com.zenith.relay")).unwrap()
        );
    }

    #[test]
    fn codex_home_uses_an_existing_override_and_canonicalizes_it() {
        let root = crate::files::test_temp_root("codex-home-existing");
        let nested = root.join("nested");
        fs::create_dir_all(&nested).unwrap();
        let resolved = resolve_codex_home_from(Some(nested.clone().into()), root.clone()).unwrap();
        assert_eq!(resolved, fs::canonicalize(nested).unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn codex_home_rejects_a_missing_or_file_override() {
        let root = crate::files::test_temp_root("codex-home-invalid");
        assert!(resolve_codex_home_from(Some(root.join("missing").into()), root.clone()).is_err());
        let file = root.join("file");
        fs::write(&file, "x").unwrap();
        assert!(resolve_codex_home_from(Some(file.into()), root.clone()).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn codex_home_falls_back_only_when_override_is_empty_or_unset() {
        let home = PathBuf::from("C:/Users/test");
        assert_eq!(
            resolve_codex_home_from(None, home.clone()).unwrap(),
            home.join(".codex")
        );
        assert_eq!(
            resolve_codex_home_from(Some(OsString::new()), home.clone()).unwrap(),
            home.join(".codex")
        );
    }

    #[test]
    fn opencode_config_prefers_jsonc_and_ignores_the_old_config_filename() {
        let root = crate::files::test_temp_root("opencode-config");
        let json = root.join("opencode.json");
        let jsonc = root.join("opencode.jsonc");
        fs::write(root.join("config.json"), "{}").unwrap();
        assert_eq!(existing_opencode_config(&root), json);
        fs::write(&json, "{}").unwrap();
        assert_eq!(existing_opencode_config(&root), json);
        fs::write(&jsonc, "{}").unwrap();
        assert_eq!(existing_opencode_config(&root), jsonc);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn opencode_config_uses_explicit_file_then_config_directory_then_xdg() {
        let home = crate::files::test_temp_root("opencode-config-path");
        let explicit = home.join("custom.jsonc");
        let custom = home.join("custom");
        let xdg = home.join("xdg");
        let path = |file, config: Option<PathBuf>, xdg: Option<PathBuf>| {
            opencode_config_path(
                file,
                config.map(Into::into),
                xdg.map(Into::into),
                home.clone(),
            )
        };
        assert_eq!(
            path(
                Some(explicit.clone().into()),
                Some(custom.clone()),
                Some(xdg.clone())
            ),
            explicit
        );
        assert_eq!(
            path(None, Some(custom.clone()), Some(xdg.clone())),
            custom.join("opencode.json")
        );
        assert_eq!(
            path(None, None, Some(xdg.clone())),
            xdg.join("opencode").join("opencode.json")
        );
        assert_eq!(
            path(Some(OsString::new()), None, None),
            home.join(".config").join("opencode").join("opencode.json")
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_data_override_requires_an_absolute_path() {
        assert!(relay_dir_override(Some("relative".into())).is_err());
        assert_eq!(relay_dir_override(None).unwrap(), None);
        let parent = crate::files::test_temp_root("dev-override");
        let release = parent.join("Zenith Relay");
        let dev = parent.join("Zenith Relay Dev");
        let check = |path: &Path| check_dev_root(path, vec![release.clone()]);
        assert!(relay_dir_override(Some(dev.join("../release").into())).is_err());
        assert!(check(&parent).is_err());
        assert!(check(&release).is_err());
        assert!(check(&release.join("data/dev")).is_err());
        assert!(check(&dev).is_ok());
        assert!(!release.exists() && !dev.exists());
        fs::create_dir(&release).unwrap();
        assert!(check(&release.join("temp")).is_err());
        #[cfg(windows)]
        assert!(check(&parent.join("ZENITH RELAY/dev")).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&release, &dev).unwrap();
            assert!(check(&dev.join("new")).is_err());
        }
        fs::remove_dir_all(parent).unwrap();
    }
}
