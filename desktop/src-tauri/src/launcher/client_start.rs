//! Opt-in Windows client startup. A single current-user Run value holds both
//! the helper command and its client selection. No account storage in the waiter.
use super::{process::windows_hidden_command, settings::Application};
use serde::Serialize;
use std::{env, ffi::OsString, io, path::Path, sync::Mutex};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use tauri::Manager;
use zenith_relay_windows_launch::{Session, WindowProcess, check_notifications, wait_for_client};

mod registration;

const WATCH: &str = "--watch-clients";
const SESSION: &str = if cfg!(debug_assertions) {
    r"Local\com.zenith.relay.dev.client-start"
} else {
    r"Local\com.zenith.relay.client-start"
};
static CHANGE: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "code")]
pub(crate) enum Error {
    #[serde(rename = "client_start_unavailable")]
    Unavailable,
    #[serde(rename = "client_start_changed")]
    Changed,
    #[serde(rename = "client_start_other_copy")]
    OtherCopy,
}

impl From<io::Error> for Error {
    fn from(_: io::Error) -> Self {
        Self::Unavailable
    }
}

#[tauri::command]
pub(crate) async fn get_client_start() -> Result<Vec<Application>, Error> {
    tauri::async_runtime::spawn_blocking(|| {
        let _guard = CHANGE.lock().map_err(|_| Error::Unavailable)?;
        registration::read(&env::current_exe()?)
    })
    .await
    .map_err(|_| Error::Unavailable)?
}

#[tauri::command]
pub(crate) async fn set_client_start(
    applications: Vec<Application>,
    expected: Vec<Application>,
) -> Result<Vec<Application>, Error> {
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = CHANGE.lock().map_err(|_| Error::Unavailable)?;
        let exe = env::current_exe()?;
        if !applications.is_empty() && expected.is_empty() {
            check_notifications()?;
        }
        registration::save(&exe, &applications, &expected)
    })
    .await
    .map_err(|_| Error::Unavailable)?
}

pub(crate) fn take_over(app: &tauri::AppHandle) {
    if let Ok(primary) = Session::primary(SESSION) {
        app.manage(primary);
    }
}

/// Only explicit tray Quit arms the current session. Never spawn a process
/// during a portable update, shutdown-for-update, relaunch or OS shutdown.
pub(crate) fn on_quit() {
    if let Err(error) = arm_after_quit() {
        crate::diagnostics::record_error(
            "client-start",
            Some("client_start_unavailable"),
            "Could not start the client launch watcher",
            &[("reason", format!("{error:?}"))],
        );
    }
}

fn arm_after_quit() -> Result<(), Error> {
    let _guard = CHANGE.lock().map_err(|_| Error::Unavailable)?;
    let exe = env::current_exe()?;
    let clients = registration::read(&exe)?;
    if !clients.is_empty() {
        windows_hidden_command(exe)
            .args([WATCH, &registration::selection(&clients)?.to_string()])
            .arg(std::process::id().to_string())
            .spawn()?;
    }
    Ok(())
}

pub(crate) fn run_if_requested() -> Option<i32> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if !args.iter().any(|arg| arg == WATCH) {
        return None;
    }
    Some(if watch(&args).is_ok() { 0 } else { 2 })
}

fn watch(args: &[OsString]) -> Result<(), Error> {
    let (mask, parent) = match args {
        [flag, mask] if flag == WATCH => (mask, None),
        [flag, mask, pid] if flag == WATCH => {
            let pid = pid
                .to_str()
                .and_then(|value| value.parse::<u32>().ok())
                .filter(|pid| *pid != 0 && *pid != std::process::id())
                .ok_or(Error::Unavailable)?;
            (mask, Some(pid))
        }
        _ => return Err(Error::Unavailable),
    };
    let clients = registration::clients(mask.to_str().ok_or(Error::Unavailable)?)?;
    let exe = env::current_exe()?;
    if let Some(pid) = parent {
        zenith_relay_windows_launch::wait_for_exit(pid)?;
    }
    if registration::read(&exe)? != clients {
        return Ok(());
    }
    let Some(session) = Session::waiter(SESSION)? else {
        return Ok(());
    };
    if wait_for_client(&session, parent.is_some(), |process| {
        selected_client(&clients, &process.path).is_some_and(|app| is_root(app, process))
    })? && !session.stopped()
        && registration::read(&exe)? == clients
    {
        // Neither the event nor the registry can supply a program to run.
        windows_hidden_command(exe).arg("--tray").spawn()?;
    }
    Ok(())
}

fn selected_client(clients: &[Application], path: &Path) -> Option<Application> {
    let name = path.file_name()?;
    clients
        .iter()
        .copied()
        .find(|app| app.matches_process_identity(name, Some(path), &[] as &[&str]))
}

fn is_root(app: Application, window: WindowProcess) -> bool {
    // Only inspect arguments after a selected desktop path matched. A renderer
    // or GPU helper can create a top-level window with the same image name.
    let Ok(mut system) = System::new() else {
        return false;
    };
    let pid = Pid::from_u32(window.pid);
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::Always)
            .with_cmd(UpdateKind::Always),
    );
    let Some(process) = system.process(pid) else {
        return false;
    };
    let Some(path) = process.exe() else {
        return false;
    };
    path.as_os_str()
        .eq_ignore_ascii_case(window.path.as_os_str())
        && !process.cmd().is_empty()
        && app.matches_process_identity(process.name(), Some(path), process.cmd())
}

#[cfg(test)]
mod tests;
