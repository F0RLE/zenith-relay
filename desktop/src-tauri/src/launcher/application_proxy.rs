use super::{
    claude_desktop, connection, opencode_desktop, process,
    settings::{self, Application},
};
use crate::local_pool::{DesktopState, commands::oauth::ApplicationBridge};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    process::Command,
    sync::{Mutex, MutexGuard},
    time::Duration,
};

mod watcher;
pub(crate) use watcher::watch;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Instance {
    pid: u32,
    started: u64,
    skydive: bool,
}

struct Session {
    id: String,
    instance: Instance,
    bridge: ApplicationBridge,
}

#[derive(Default)]
pub(crate) struct Sessions(Mutex<BTreeMap<Application, Session>>);

impl Sessions {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<Application, Session>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn last_tunnel(&self, application: Application, id: &str) -> Option<bool> {
        self.lock()
            .get(&application)
            .filter(|session| session.id == id)
            .and_then(|session| session.bridge.last_tunnel())
    }

    pub(super) fn release(&self, application: Application) {
        self.lock().remove(&application);
    }

    pub(crate) fn revoke(&self, removed: impl Fn(&str) -> bool) {
        self.lock().retain(|_, session| !removed(&session.id));
    }
}

#[cfg(windows)]
fn packaged_alias(application: Application) -> Option<PathBuf> {
    use std::os::windows::fs::MetadataExt;
    // Use the package-specific execution alias, never an unqualified PATH lookup,
    // Explorer (drops the environment), or a protected WindowsApps executable.
    let relative = match application {
        Application::Chatgpt => r"OpenAI.Codex_2p2nqsd0c76g0\chatgpt-desktop.exe",
        Application::ClaudeDesktop => {
            r"AnthropicPBC.Claude_fnn82j28hfe8t\claude-desktop-msstore.exe"
        }
        Application::Opencode => return None,
    };
    let alias = PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
        .join(r"Microsoft\WindowsApps")
        .join(relative);
    let metadata = std::fs::symlink_metadata(&alias).ok()?;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    (alias.is_absolute()
        && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        && !metadata.is_symlink()
        && !metadata.is_dir())
    .then_some(alias)
}

fn executable(application: Application) -> Result<PathBuf, String> {
    if let Some(path) = settings::configured_path(application)? {
        return Ok(path);
    }
    #[cfg(windows)]
    if application == Application::Chatgpt {
        return packaged_alias(application).ok_or_else(|| {
            "Enable the ChatGPT app execution alias or select a desktop executable in Relay.".into()
        });
    }
    let detected = match application {
        Application::Chatgpt => process::detected_chatgpt_launch_path().map(PathBuf::from),
        Application::ClaudeDesktop => claude_desktop::desktop_executable(),
        Application::Opencode => opencode_desktop::resolve_opencode_desktop_command(),
    };
    #[cfg(windows)]
    if detected.is_none()
        && let Some(alias) = packaged_alias(application)
    {
        return Ok(alias);
    }
    let path = detected.ok_or_else(|| format!(
        "Select a desktop executable or enable the {} app execution alias before launching with a proxy.",
        process::desktop_name(application)
    ))?;
    let validated = settings::validate_path(application, &path.to_string_lossy())?;
    std::fs::canonicalize(validated)
        .map_err(|_| "Could not resolve the desktop executable.".to_string())
}

fn configure(command: &mut Command, application: Application, address: &str, skydive: bool) {
    const LOCAL: &str = "localhost,127.0.0.1,::1,[::1]";
    command
        .env("HTTPS_PROXY", address)
        .env("HTTP_PROXY", address)
        .env("WSS_PROXY", address)
        .env("WS_PROXY", address)
        .env("NO_PROXY", LOCAL)
        .env_remove("ALL_PROXY");
    #[cfg(unix)]
    command
        .env("https_proxy", address)
        .env("http_proxy", address)
        .env("wss_proxy", address)
        .env("ws_proxy", address)
        .env("no_proxy", LOCAL)
        .env_remove("all_proxy");
    // Electron uses Chromium switches. OpenCode's webview and sidecar are separate.
    if application != Application::Opencode {
        command
            .arg(format!("--proxy-server={address}"))
            .arg("--proxy-bypass-list=localhost;127.0.0.1;[::1]");
    } else if cfg!(windows) {
        command.env(
            "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
            format!("--proxy-server={address} --proxy-bypass-list=localhost;127.0.0.1;[::1]"),
        );
    }
    if application == Application::Chatgpt && skydive {
        command.arg("--open-skydive");
    }
}

pub(super) fn launch(
    state: &DesktopState,
    application: Application,
    id: String,
    restart: bool,
    skydive: bool,
) -> Result<(), String> {
    let sessions = &state.application_proxies;
    connection::check_launch(application).map_err(|error| error.to_string())?;
    let path = executable(application)?;
    if !restart {
        let roots = watcher::instances(&[application])?;
        if let Some(instances) = roots.get(&application) {
            if sessions.lock().get(&application).is_some_and(|session| {
                session.id == id
                    && instances.as_slice() == [session.instance]
                    && (!skydive || session.instance.skydive)
            }) {
                return Ok(());
            }
            return Err(format!(
                "Quit {} completely before opening it with the proxy.",
                process::desktop_name(application)
            ));
        }
    }
    let url = connection::resolve_url(state, &id).map_err(|error| error.to_string())?;
    let bridge = ApplicationBridge::start(application, &url).map_err(|_| {
        "Could not prepare the application proxy. Check the selected connection.".to_string()
    })?;
    drop(url);
    let address = bridge.address();
    #[cfg(windows)]
    let mut command = process::windows_hidden_command(path);
    #[cfg(not(windows))]
    let mut command = Command::new(path);
    configure(&mut command, application, &address, skydive);
    // Only explicit profile restart commands can stop a running client, never the watcher.
    if restart {
        process::stop_application_and_wait(application)?;
    }
    sessions.release(application);
    let mut child = command.spawn().map_err(|error| {
        format!(
            "Could not launch {} with the proxy: {}",
            process::desktop_name(application),
            error.kind()
        )
    })?;
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    let mut started = None;
    process::wait_for_application_start(
        || {
            started = watcher::instances(&[application])?
                .remove(&application)
                .unwrap_or_default()
                .into_iter()
                .find(|instance| {
                    (!skydive || instance.skydive)
                        && (instance.pid == pid
                            || watcher::has_proxy_argument(instance.pid, &address))
                });
            Ok(started.is_some())
        },
        Duration::from_secs(10),
        application,
    )?;
    let instance = started.ok_or("Could not identify the launched desktop application")?;
    sessions.lock().insert(
        application,
        Session {
            id,
            instance,
            bridge,
        },
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_child_receives_loopback_and_skydive_is_a_chatgpt_mode() {
        let endpoint = "http://127.0.0.1:34567";
        for app in Application::ALL {
            let mut child = Command::new("never-executed");
            configure(&mut child, app, endpoint, true);
            let args: Vec<_> = child.get_args().map(|arg| arg.to_string_lossy()).collect();
            assert_eq!(
                args.iter().any(|arg| arg == "--open-skydive"),
                app == Application::Chatgpt
            );
            assert_eq!(
                args.iter()
                    .any(|arg| arg == "--proxy-server=http://127.0.0.1:34567"),
                app != Application::Opencode
            );
            let env: BTreeMap<_, _> = child
                .get_envs()
                .map(|(key, value)| {
                    (
                        key.to_string_lossy().to_ascii_uppercase(),
                        value.and_then(|v| v.to_str()),
                    )
                })
                .collect();
            assert_eq!(env["HTTPS_PROXY"], Some(endpoint));
            assert_eq!(env["HTTP_PROXY"], Some(endpoint));
            assert_eq!(env["WSS_PROXY"], Some(endpoint));
            assert!(env["NO_PROXY"].unwrap().contains("127.0.0.1"));
            assert_eq!(env["ALL_PROXY"], None);
        }
    }
}
