use super::settings::{self, Application};
use crate::local_pool::{
    DesktopState,
    accounts::proxy::{ProxyPool, common_proxy_url, is_proxy_id},
    commands::oauth::ConnectionCheck,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fmt;
use zeroize::Zeroizing;

mod native;
pub(super) use native::Record;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "code")]
pub(crate) enum ConnectionError {
    #[serde(rename = "connection_unavailable")]
    Unavailable,
    #[serde(rename = "connection_not_found")]
    NotFound,
    #[serde(rename = "connection_unsupported")]
    Unsupported,
    #[serde(rename = "connection_changed")]
    Changed,
    #[serde(rename = "connection_auth_unsupported")]
    AuthUnsupported,
}

impl fmt::Display for ConnectionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Unavailable => "Application connection settings are unavailable.",
            Self::NotFound => "The selected connection is no longer available.",
            Self::Unsupported => {
                "This Claude Desktop configuration cannot save the selected connection."
            }
            Self::Changed => "Application settings changed. Reload and try again.",
            Self::AuthUnsupported => "This application cannot save proxy credentials securely.",
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ConnectionStatus {
    Default,
    Saved,
    Launch,
    Tunnel,
    TunnelFailed,
    Legacy,
    Changed,
    NotSaved,
    Unsupported,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConnectionSetting {
    proxy_id: Option<String>,
    status: ConnectionStatus,
    native_supported: bool,
    launch_supported: bool,
    revision: String,
}

#[derive(Serialize)]
pub(crate) struct CheckedConnection {
    #[serde(flatten)]
    setting: ConnectionSetting,
    check: ConnectionCheck,
}

impl ConnectionSetting {
    fn check_id(&self, revision: &str) -> Result<&str, ConnectionError> {
        if self.revision != revision
            || !matches!(
                self.status,
                ConnectionStatus::Saved
                    | ConnectionStatus::Launch
                    | ConnectionStatus::Tunnel
                    | ConnectionStatus::TunnelFailed
            )
        {
            return Err(ConnectionError::Changed);
        }
        self.proxy_id.as_deref().ok_or(ConnectionError::NotFound)
    }
}

type Preferences = (Option<String>, Option<Record>);

fn inspect(preferences: &Preferences, config: Option<&native::Config>) -> ConnectionSetting {
    let (legacy, record) = preferences;
    let proxy_id = record
        .as_ref()
        .map_or_else(|| legacy.clone(), |record| record.proxy_id.clone());
    let status = match record {
        Some(record) => match config.and_then(|config| config.record_state(record)) {
            Some(native::RecordState::Applied) if record.proxy_id.is_some() => {
                ConnectionStatus::Saved
            }
            Some(native::RecordState::Applied) => ConnectionStatus::Default,
            Some(native::RecordState::PendingWrite) => ConnectionStatus::NotSaved,
            Some(native::RecordState::Changed) | None => ConnectionStatus::Changed,
        },
        None if legacy.is_some() => ConnectionStatus::Legacy,
        None if config.is_some() => ConnectionStatus::Default,
        None => ConnectionStatus::Unsupported,
    };
    let mut hash = Sha256::new();
    // The revision exposes neither native configuration nor paths or endpoints.
    hash.update(serde_json::to_vec(preferences).expect("serializable connection preferences"));
    if let Some(config) = config {
        config.hash_into(&mut hash);
    }
    ConnectionSetting {
        proxy_id,
        status,
        native_supported: config.is_some(),
        launch_supported: false,
        revision: hex::encode(hash.finalize()),
    }
}

fn native_config(application: Application) -> Result<Option<native::Config>, ConnectionError> {
    if application == Application::ClaudeDesktop {
        native::resolve()
    } else {
        Ok(None)
    }
}

pub(super) fn resolve_url(
    state: &DesktopState,
    id: &str,
) -> Result<Zeroizing<String>, ConnectionError> {
    let url = if id == settings::COMMON_PROXY {
        let gateway = state
            .store()
            .map_err(|_| ConnectionError::Unavailable)?
            .gateway()
            .clone();
        common_proxy_url(&gateway)
            .map_err(|_| ConnectionError::Unavailable)?
            .ok_or(ConnectionError::NotFound)?
    } else {
        if !is_proxy_id(id) {
            return Err(ConnectionError::NotFound);
        }
        ProxyPool::load()
            .map_err(|_| ConnectionError::Unavailable)?
            .stored_url(id)
            .map_err(|_| ConnectionError::NotFound)?
    };
    Ok(Zeroizing::new(url))
}

fn permits_launch(application: Application, config: Option<&native::Config>) -> bool {
    application != Application::ClaudeDesktop
        || config.map_or(!cfg!(windows), native::Config::permits_launch_proxy)
}

pub(super) fn check_launch(application: Application) -> Result<(), ConnectionError> {
    if !permits_launch(application, native_config(application)?.as_ref()) {
        return Err(ConnectionError::Unsupported);
    }
    Ok(())
}

struct Snapshot {
    preferences: Preferences,
    config: Option<native::Config>,
    launch: Option<String>,
}

impl Snapshot {
    fn load(application: Application) -> Result<Self, ConnectionError> {
        let saved = settings::connection_preferences(application)
            .map_err(|_| ConnectionError::Unavailable)?;
        Ok(Self {
            preferences: (saved.legacy, saved.native),
            config: native_config(application)?,
            launch: saved.launch,
        })
    }

    fn setting(&self, state: &DesktopState, application: Application) -> ConnectionSetting {
        let mut setting = inspect(&self.preferences, self.config.as_ref());
        setting.launch_supported =
            self.preferences.1.is_none() && permits_launch(application, self.config.as_ref());
        if let Some(id) = &self.launch {
            setting.proxy_id = Some(id.clone());
            setting.status = if setting.launch_supported {
                match state.application_proxies.last_tunnel(application, id) {
                    Some(true) => ConnectionStatus::Tunnel,
                    Some(false) => ConnectionStatus::TunnelFailed,
                    None => ConnectionStatus::Launch,
                }
            } else {
                ConnectionStatus::Changed
            };
        } else if application != Application::ClaudeDesktop
            || (setting.launch_supported && setting.status == ConnectionStatus::Unsupported)
        {
            setting.proxy_id = None;
            setting.status = ConnectionStatus::Default;
        }
        // Network activity does not invalidate an otherwise current edit.
        let mut hash = Sha256::new();
        hash.update(setting.revision);
        hash.update(
            serde_json::to_vec(&(application, &self.launch)).expect("serializable selection"),
        );
        setting.revision = hex::encode(hash.finalize());
        setting
    }
}

#[tauri::command]
pub(crate) async fn get_application_connection(
    application: Application,
    state: tauri::State<'_, DesktopState>,
) -> Result<ConnectionSetting, ConnectionError> {
    let _mutation = state.setup_guard().await;
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        Ok(Snapshot::load(application)?.setting(&state, application))
    })
    .await
    .map_err(|_| ConnectionError::Unavailable)?
}

async fn check_selection(
    state: &DesktopState,
    application: Application,
    revision: String,
) -> Result<(ConnectionSetting, Zeroizing<String>), ConnectionError> {
    let _mutation = state.setup_guard().await;
    let state = state.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let snapshot = Snapshot::load(application)?;
        let setting = snapshot.setting(&state, application);
        let url = resolve_url(&state, setting.check_id(&revision)?)?;
        if let Some(record) = snapshot.preferences.1
            && !record.matches_endpoint(&url)
        {
            return Err(ConnectionError::Changed);
        }
        Ok((setting, url))
    })
    .await
    .map_err(|_| ConnectionError::Unavailable)?
}

#[tauri::command]
pub(crate) async fn check_application_connection(
    application: Application,
    expected_revision: String,
    state: tauri::State<'_, DesktopState>,
) -> Result<CheckedConnection, ConnectionError> {
    use tokio::sync::Mutex;
    static CHECKS: [Mutex<()>; Application::ALL.len()] =
        [const { Mutex::const_new(()) }; Application::ALL.len()];
    let _permit = CHECKS[application as usize]
        .try_lock()
        .map_err(|_| ConnectionError::Unavailable)?;
    let (_, url) = check_selection(&state, application, expected_revision.clone()).await?;
    // Never hold the setup lock during network I/O. The common proxy can also
    // change without changing the application's own settings revision.
    let check = ConnectionCheck::run(application, &url)
        .await
        .map_err(|_| ConnectionError::Unavailable)?;
    let (setting, current) = check_selection(&state, application, expected_revision).await?;
    if url != current {
        return Err(ConnectionError::Changed);
    }
    Ok(CheckedConnection { setting, check })
}

#[tauri::command]
pub(crate) async fn set_application_connection(
    application: Application,
    proxy_id: Option<String>,
    expected_revision: String,
    state: tauri::State<'_, DesktopState>,
) -> Result<ConnectionSetting, ConnectionError> {
    let _mutation = state.setup_guard().await;
    let recovery_path = state.claude_desktop_recovery_file();
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let snapshot = Snapshot::load(application)?;
        let current = snapshot.setting(&state, application);
        if current.revision != expected_revision {
            return Err(ConnectionError::Changed);
        }
        let Snapshot {
            preferences,
            config,
            launch,
        } = snapshot;
        let url = proxy_id
            .as_deref()
            .map(|id| resolve_url(&state, id))
            .transpose()?;
        // A native record must be reset through its journal before switching adapters.
        let use_launch = launch.is_some()
            || !current.native_supported
            || proxy_id.as_deref() == Some(settings::COMMON_PROXY)
            || url
                .as_ref()
                .is_some_and(|url| native::endpoint(url) == Err(ConnectionError::AuthUnsupported));
        if preferences.1.is_none() && (use_launch || proxy_id.is_none()) {
            if proxy_id.is_some() && !current.launch_supported {
                return Err(ConnectionError::Unsupported);
            }
            if !settings::save_launch_proxy(
                application,
                proxy_id.as_deref(),
                launch.as_deref(),
                preferences.0.as_deref(),
            )
            .map_err(|_| ConnectionError::Unavailable)?
            {
                return Err(ConnectionError::Changed);
            }
            state.application_proxies.release(application);
            return Ok(Snapshot {
                preferences: (None, None),
                config,
                launch: proxy_id,
            }
            .setting(&state, application));
        }
        if use_launch && proxy_id.is_some() {
            return Err(ConnectionError::AuthUnsupported);
        }
        let persist = |record: Option<Record>, expected: &Preferences| {
            if settings::save_native_connection(application, record, expected)
                .map_err(|_| ConnectionError::Unavailable)?
            {
                Ok(())
            } else {
                Err(ConnectionError::Changed)
            }
        };
        let mut config = config.ok_or(ConnectionError::Unsupported)?;
        // Releasing ownership must not undo a newer connection chosen in the client.
        if proxy_id.is_none()
            && preferences
                .1
                .as_ref()
                .is_some_and(|record| config.externally_changed(record))
        {
            persist(None, &preferences)?;
            return Ok(Snapshot {
                preferences: (None, None),
                config: Some(config),
                launch: None,
            }
            .setting(&state, application));
        }
        let endpoint = url.as_ref().map(|url| native::endpoint(url)).transpose()?;
        let mut record = config.prepare(preferences.1.as_ref(), proxy_id, endpoint)?;
        // Journal first: interruption remains distinguishable from a saved setting.
        persist(Some(record.clone()), &preferences)?;
        let pending = (None, Some(record.clone()));
        config.apply(&record, &recovery_path)?;
        let next = if record.proxy_id.is_none() {
            persist(None, &pending)?;
            None
        } else {
            record.pending = false;
            persist(Some(record.clone()), &pending)?;
            Some(record)
        };
        Ok(Snapshot {
            preferences: (None, next),
            config: Some(config),
            launch: None,
        }
        .setting(&state, application))
    })
    .await
    .map_err(|_| ConnectionError::Unavailable)?
}

#[cfg(test)]
mod tests;
