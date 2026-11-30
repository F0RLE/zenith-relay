use crate::storage_paths::StoragePaths;
use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};
use tauri::{AppHandle, Manager};

const RELAY_DIRECTORY: &str = "Zenith Relay";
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
    #[cfg(debug_assertions)]
    if let Some(root) = relay_dir_override(env::var_os("ZENITH_RELAY_DEV_DATA_DIR"))? {
        return Ok(root);
    }
    relay_dir_from_local(&local_app_data_dir(app)?)
}

#[cfg(debug_assertions)]
fn relay_dir_override(
    override_value: Option<std::ffi::OsString>,
) -> Result<Option<PathBuf>, String> {
    let Some(override_value) = override_value else {
        return Ok(None);
    };
    let root = PathBuf::from(override_value);
    if !root.is_absolute() {
        return Err("ZENITH_RELAY_DEV_DATA_DIR must be an absolute path".to_string());
    }
    ensure_real_directory(&root)?;
    Ok(Some(root))
}

fn relay_dir_from_local(local_app_data: &Path) -> Result<PathBuf, String> {
    local_app_data
        .parent()
        .map(|parent| parent.join(RELAY_DIRECTORY))
        .ok_or_else(|| "local app data directory has no parent".to_string())
}

pub fn webview_data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    webview_data_dir_from_root(&relay_dir(app)?)
}

fn webview_data_dir_from_root(root: &Path) -> Result<PathBuf, String> {
    let directory = StoragePaths::from_root(root).webview_root();
    ensure_real_directory(&directory)?;
    if cfg!(windows) {
        Ok(directory)
    } else {
        let profile = directory.join("EBWebView");
        ensure_real_directory(&profile)?;
        Ok(profile)
    }
}

pub(crate) fn ensure_real_directory(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(format!(
            "local data path must be a real directory: {}",
            path.display()
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(path).map_err(|error| {
                format!(
                    "failed to create local data directory {}: {error}",
                    path.display()
                )
            })?;
            let metadata = fs::symlink_metadata(path).map_err(|error| error.to_string())?;
            if !metadata.is_dir() || metadata.file_type().is_symlink() {
                return Err(format!(
                    "local data path must be a real directory: {}",
                    path.display()
                ));
            }
            Ok(())
        }
        Err(error) => Err(format!(
            "failed to inspect local data directory {}: {error}",
            path.display()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branded_data_and_webview_paths_are_stable() {
        let local = PathBuf::from("local").join("com.zenith.relay");
        let root = relay_dir_from_local(&local).unwrap();
        assert_eq!(root, PathBuf::from("local").join("Zenith Relay"));
        let expected = if cfg!(windows) {
            root.join("cache/webview")
        } else {
            root.join("cache/webview/EBWebView")
        };
        assert_eq!(webview_data_dir_from_root(&root).unwrap(), expected);
        fs::remove_dir_all(root).unwrap();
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
    }
}
