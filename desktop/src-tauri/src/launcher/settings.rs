use crate::files::{read_optional_regular_file_bounded, stage_private_write};
use crate::storage_paths::StoragePaths;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};
use tauri_plugin_dialog::DialogExt;

type Result<T> = std::result::Result<T, String>;
const MAX_PREFERENCES_BYTES: usize = 32 * 1024;
pub(crate) const COMMON_PROXY: &str = "@common";

fn valid_launch_proxy(id: &str) -> bool {
    id == COMMON_PROXY || crate::local_pool::accounts::proxy::is_proxy_id(id)
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq, Ord, PartialOrd)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Application {
    Chatgpt,
    ClaudeDesktop,
    Opencode,
}

impl Application {
    pub(crate) const ALL: [Self; 3] = [Self::Chatgpt, Self::ClaudeDesktop, Self::Opencode];

    pub(crate) fn pool_key_id(self) -> &'static str {
        match self {
            Self::Chatgpt => "key_app_chatgpt",
            Self::ClaudeDesktop => "key_app_claude_desktop",
            Self::Opencode => "key_app_opencode",
        }
    }

    pub(crate) fn pool_key_label(self) -> &'static str {
        match self {
            Self::Chatgpt => "ChatGPT application",
            Self::ClaudeDesktop => "Claude Desktop application",
            Self::Opencode => "OpenCode application",
        }
    }

    fn is_desktop_path(self, path: &Path) -> bool {
        match self {
            Self::Chatgpt => path.file_name().is_some_and(|name| {
                self.matches_process_identity(name, Some(path), &[] as &[&str])
            }),
            Self::ClaudeDesktop => super::claude_desktop::is_desktop_executable(path),
            Self::Opencode => super::opencode_desktop::is_opencode_desktop_path(path),
        }
    }

    fn detected_path(self) -> Option<String> {
        if let Some(path) = self.environment_override() {
            return environment_path(self, Some(&path))
                .ok()
                .flatten()
                .map(|path| path.to_string_lossy().into_owned());
        }
        match self {
            Self::Chatgpt => super::process::detected_chatgpt_launch_path(),
            Self::ClaudeDesktop => super::claude_desktop::detected_launch_path(),
            Self::Opencode => super::opencode_desktop::resolve_opencode_desktop_command()
                .map(|path| path.to_string_lossy().into_owned()),
        }
    }

    fn environment_override(self) -> Option<std::ffi::OsString> {
        let variable = match self {
            Self::Chatgpt => return None,
            Self::ClaudeDesktop => "CLAUDE_DESKTOP_BIN",
            Self::Opencode => "OPENCODE_BIN",
        };
        std::env::var_os(variable).filter(|path| !path.is_empty())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LaunchPathSetting {
    path: Option<String>,
    detected_path: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Preferences {
    #[serde(default)]
    launch_paths: BTreeMap<Application, PathBuf>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    connection_ids: BTreeMap<Application, String>,
    // Legacy connection_ids are intentionally inert. Only a new explicit choice opts in.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    launch_proxies: BTreeMap<Application, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    native_connections: BTreeMap<Application, super::connection::Record>,
}

struct PreferenceStore {
    path: PathBuf,
    lock: Mutex<()>,
}

static STORE: OnceLock<PreferenceStore> = OnceLock::new();

pub(crate) fn initialize(root: &Path) {
    let _ = STORE.set(PreferenceStore {
        path: StoragePaths::from_root(root).application_launch_settings_file(),
        lock: Mutex::new(()),
    });
}

fn store() -> Result<&'static PreferenceStore> {
    STORE
        .get()
        .ok_or_else(|| "Application launch settings are unavailable".to_string())
}

pub(super) struct ConnectionPreferences {
    pub(super) legacy: Option<String>,
    pub(super) native: Option<super::connection::Record>,
    pub(super) launch: Option<String>,
}

pub(super) fn connection_preferences(application: Application) -> Result<ConnectionPreferences> {
    let store = store()?;
    let _guard = store.lock.lock().map_err(|_| settings_io_error())?;
    let mut preferences = store.read()?;
    Ok(ConnectionPreferences {
        legacy: preferences.connection_ids.remove(&application),
        native: preferences.native_connections.remove(&application),
        launch: preferences.launch_proxies.remove(&application),
    })
}

pub(super) fn save_native_connection(
    application: Application,
    record: Option<super::connection::Record>,
    expected: &(Option<String>, Option<super::connection::Record>),
) -> Result<bool> {
    store()?.set_native_connection(application, record, expected)
}

pub(super) fn launch_proxies() -> Result<BTreeMap<Application, String>> {
    let store = store()?;
    let _guard = store.lock.lock().map_err(|_| settings_io_error())?;
    Ok(store.read()?.launch_proxies)
}

pub(super) fn save_launch_proxy(
    application: Application,
    id: Option<&str>,
    expected: Option<&str>,
    legacy: Option<&str>,
) -> Result<bool> {
    store()?.set_launch_proxy(application, id, expected, legacy)
}

impl PreferenceStore {
    fn set_launch_proxy(
        &self,
        application: Application,
        id: Option<&str>,
        expected: Option<&str>,
        legacy: Option<&str>,
    ) -> Result<bool> {
        if id.is_some_and(|id| !valid_launch_proxy(id)) {
            return Err(settings_io_error());
        }
        let _guard = self.lock.lock().map_err(|_| settings_io_error())?;
        let mut preferences = self.read()?;
        if preferences
            .launch_proxies
            .get(&application)
            .map(String::as_str)
            != expected
            || preferences
                .connection_ids
                .get(&application)
                .map(String::as_str)
                != legacy
            || preferences.native_connections.contains_key(&application)
        {
            return Ok(false);
        }
        preferences.connection_ids.remove(&application);
        if let Some(id) = id {
            preferences
                .launch_proxies
                .insert(application, id.to_owned());
        } else {
            preferences.launch_proxies.remove(&application);
        }
        self.write(&preferences)?;
        Ok(true)
    }

    fn set_native_connection(
        &self,
        application: Application,
        record: Option<super::connection::Record>,
        expected: &(Option<String>, Option<super::connection::Record>),
    ) -> Result<bool> {
        if application != Application::ClaudeDesktop
            || record.as_ref().is_some_and(|record| !record.valid())
        {
            return Err(settings_io_error());
        }
        let _guard = self.lock.lock().map_err(|_| settings_io_error())?;
        let mut preferences = self.read()?;
        if preferences.connection_ids.get(&application) != expected.0.as_ref()
            || preferences.native_connections.get(&application) != expected.1.as_ref()
            || preferences.launch_proxies.contains_key(&application)
        {
            return Ok(false);
        }
        preferences.connection_ids.remove(&application);
        match record {
            Some(record) => {
                preferences.native_connections.insert(application, record);
            }
            None => {
                preferences.native_connections.remove(&application);
            }
        }
        self.write(&preferences)?;
        Ok(true)
    }

    fn read(&self) -> Result<Preferences> {
        let Some(bytes) =
            read_optional_regular_file_bounded(&self.path, MAX_PREFERENCES_BYTES as u64)
                .map_err(|_| settings_io_error())?
        else {
            return Ok(Preferences::default());
        };
        let preferences: Preferences =
            serde_json::from_slice(&bytes).map_err(|_| settings_io_error())?;
        if preferences.native_connections.iter().any(|(app, record)| {
            *app != Application::ClaudeDesktop
                || preferences.connection_ids.contains_key(app)
                || !record.valid()
        }) || preferences.launch_proxies.iter().any(|(app, id)| {
            !valid_launch_proxy(id)
                || preferences.connection_ids.contains_key(app)
                || preferences.native_connections.contains_key(app)
        }) || !preferences
            .connection_ids
            .values()
            .all(|id| crate::local_pool::accounts::proxy::is_proxy_id(id))
        {
            return Err(settings_io_error());
        }
        Ok(preferences)
    }

    fn path(&self, application: Application) -> Result<Option<PathBuf>> {
        let _guard = self.lock.lock().map_err(|_| settings_io_error())?;
        Ok(self.read()?.launch_paths.remove(&application))
    }

    fn set(&self, application: Application, path: Option<&str>) -> Result<Option<PathBuf>> {
        let path = path
            .filter(|path| !path.trim().is_empty())
            .map(|path| validate_path(application, path.trim()))
            .transpose()?;
        let _guard = self.lock.lock().map_err(|_| settings_io_error())?;
        let mut preferences = self.read()?;
        match &path {
            Some(path) => {
                preferences.launch_paths.insert(application, path.clone());
            }
            None => {
                preferences.launch_paths.remove(&application);
            }
        }
        self.write(&preferences)?;
        Ok(path)
    }

    #[cfg(test)]
    fn connection_id(&self, application: Application) -> Result<Option<String>> {
        let _guard = self.lock.lock().map_err(|_| settings_io_error())?;
        Ok(self.read()?.connection_ids.remove(&application))
    }

    #[cfg(test)]
    fn set_connection(
        &self,
        application: Application,
        proxy_id: Option<&str>,
        expected_proxy_id: Option<&str>,
    ) -> Result<bool> {
        let _guard = self.lock.lock().map_err(|_| settings_io_error())?;
        let mut preferences = self.read()?;
        if preferences
            .connection_ids
            .get(&application)
            .map(String::as_str)
            != expected_proxy_id
        {
            return Ok(false);
        }
        if proxy_id != expected_proxy_id {
            if let Some(id) = proxy_id {
                preferences
                    .connection_ids
                    .insert(application, id.to_owned());
            } else {
                preferences.connection_ids.remove(&application);
            }
            self.write(&preferences)?;
        }
        Ok(true)
    }

    fn write(&self, preferences: &Preferences) -> Result<()> {
        let content = serde_json::to_vec_pretty(preferences).map_err(|_| settings_io_error())?;
        if content.len() > MAX_PREFERENCES_BYTES {
            return Err(settings_io_error());
        }
        let parent = self.path.parent().ok_or_else(settings_io_error)?;
        crate::platform::ensure_local_data_directory(parent).map_err(|_| settings_io_error())?;
        stage_private_write(&self.path, &content)
            .and_then(|staged| staged.commit())
            .map_err(|_| settings_io_error())
    }
}

fn settings_io_error() -> String {
    "Application launch settings could not be read or saved".to_string()
}

pub(super) fn validate_path(application: Application, input: &str) -> Result<PathBuf> {
    let invalid = || {
        "Select an existing desktop application, not a terminal CLI, shortcut, or command with arguments".to_string()
    };
    if input.len() > 8192 || input.chars().any(char::is_control) {
        return Err(invalid());
    }
    let path = PathBuf::from(input);
    if !path.is_absolute() {
        return Err(invalid());
    }
    #[cfg(target_os = "macos")]
    let path = if path.extension().is_some_and(|extension| extension == "app") {
        let executable = match application {
            Application::Chatgpt
                if path
                    .file_stem()
                    .is_some_and(|name| name.eq_ignore_ascii_case("Codex")) =>
            {
                "Codex"
            }
            Application::Chatgpt => "ChatGPT",
            Application::ClaudeDesktop => "Claude",
            Application::Opencode => "OpenCode",
        };
        path.join("Contents/MacOS").join(executable)
    } else {
        path
    };
    if !path.is_file() {
        return Err(invalid());
    }
    let canonical = fs::canonicalize(&path).map_err(|_| invalid())?;
    if !application.is_desktop_path(&canonical) {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::metadata(&canonical)
            .map_err(|_| invalid())?
            .permissions()
            .mode()
            & 0o111
            == 0
        {
            return Err(invalid());
        }
    }
    Ok(path)
}

pub(super) fn configured_path(
    application: Application,
) -> std::result::Result<Option<PathBuf>, String> {
    let configured = STORE
        .get()
        .map(|store| configured_path_from(store, application))
        .transpose()?
        .flatten();
    if configured.is_some() {
        return Ok(configured);
    }
    environment_path(application, application.environment_override().as_deref())
}

fn environment_path(
    application: Application,
    path: Option<&std::ffi::OsStr>,
) -> Result<Option<PathBuf>> {
    path.filter(|path| !path.is_empty())
        .map(|path| {
            let path = path
                .to_str()
                .ok_or_else(|| "Application launch path is not valid text".to_string())?;
            validate_path(application, path)
                .and_then(|path| fs::canonicalize(path).map_err(|_| settings_io_error()))
        })
        .transpose()
}

fn configured_path_from(
    store: &PreferenceStore,
    application: Application,
) -> Result<Option<PathBuf>> {
    store
        .path(application)?
        .map(|path| {
            let path = validate_path(application, &path.to_string_lossy())?;
            fs::canonicalize(path).map_err(|_| settings_io_error())
        })
        .transpose()
}

#[tauri::command]
pub(crate) async fn get_application_launch_path(
    application: Application,
) -> Result<LaunchPathSetting> {
    tauri::async_runtime::spawn_blocking(move || {
        Ok(LaunchPathSetting {
            path: store()?
                .path(application)?
                .map(|path| path.to_string_lossy().into_owned()),
            detected_path: application.detected_path(),
        })
    })
    .await
    .map_err(|_| settings_io_error())?
}

#[tauri::command]
pub(crate) async fn set_application_launch_path(
    application: Application,
    path: Option<String>,
) -> Result<LaunchPathSetting> {
    tauri::async_runtime::spawn_blocking(move || {
        Ok(LaunchPathSetting {
            path: store()?
                .set(application, path.as_deref())?
                .map(|path| path.to_string_lossy().into_owned()),
            detected_path: application.detected_path(),
        })
    })
    .await
    .map_err(|_| settings_io_error())?
}

fn picker_directory(input: &str) -> Option<&Path> {
    let input = input.trim();
    let path = Path::new(input);
    if input.len() > 8192 || input.chars().any(char::is_control) || !path.is_absolute() {
        return None;
    }
    #[cfg(target_os = "macos")]
    let path = path
        .ancestors()
        .find(|path| path.extension().is_some_and(|extension| extension == "app"))
        .unwrap_or(path);
    if path.is_dir() && !path.extension().is_some_and(|extension| extension == "app") {
        Some(path)
    } else {
        path.parent().filter(|parent| parent.is_dir())
    }
}

#[tauri::command]
pub(crate) async fn pick_application_launch_path(
    app: tauri::AppHandle,
    application: Application,
    path: Option<String>,
) -> Result<Option<String>> {
    tauri::async_runtime::spawn_blocking(move || {
        let picker = app.dialog().file();
        let picker = match path.as_deref().and_then(picker_directory) {
            Some(directory) => picker.set_directory(directory),
            None => picker,
        };
        #[cfg(target_os = "windows")]
        let picker = picker.add_filter("Desktop application", &["exe"]);
        #[cfg(target_os = "macos")]
        let picker = picker.add_filter("Application", &["app"]);
        let Some(path) = picker.blocking_pick_file() else {
            return Ok(None);
        };
        let path = path
            .into_path()
            .map_err(|_| "Selected application path is invalid".to_string())?;
        let path = validate_path(application, &path.to_string_lossy())?;
        Ok(Some(path.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|_| settings_io_error())?
}

#[cfg(test)]
mod tests;
