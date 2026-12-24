pub(crate) mod application_proxy;
mod claude_desktop;
#[cfg(windows)]
pub(crate) mod client_start;
pub(crate) mod connection;
mod opencode_desktop;
pub(crate) mod settings;

pub(crate) use claude_desktop::{
    is_claude_desktop_running, model_identity_support as claude_desktop_model_identity_support,
};
pub(crate) mod hosted_device;
mod process;

use crate::local_pool::DesktopState;
pub(crate) use process::is_codex_process;
use settings::Application;

#[tauri::command]
pub(crate) async fn launch_application(
    application: Application,
    state: tauri::State<'_, DesktopState>,
) -> Result<(), String> {
    let _mutation = state.setup_guard().await;
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || launch(&state, application, false))
        .await
        .map_err(|_| "Application launch was interrupted".to_string())?
}

// Callers hold the setup guard across selection, profile changes and startup.
fn launch(state: &DesktopState, application: Application, restart: bool) -> Result<(), String> {
    if let Some(id) = settings::launch_proxies()?.remove(&application) {
        return application_proxy::launch(state, application, id, restart, false);
    }
    match application {
        Application::Chatgpt => process::launch_codex_checked(),
        Application::ClaudeDesktop => claude_desktop::launch_claude_desktop(restart),
        Application::Opencode => opencode_desktop::launch_opencode(restart),
    }
}

pub fn launch_codex_with_profile(state: &DesktopState) -> Result<(), String> {
    launch(state, Application::Chatgpt, false)
}

pub fn restart_claude_desktop(state: &DesktopState) -> Result<(), String> {
    launch(state, Application::ClaudeDesktop, true)
}

/// Restart OpenCode after changing its global configuration. OpenCode's
/// desktop sidecar snapshots the provider catalog at startup, and launching
/// a second instance only focuses the existing single-instance process.
pub fn restart_opencode(state: &DesktopState) -> Result<(), String> {
    launch(state, Application::Opencode, true)
}

pub fn is_codex_running() -> Result<bool, String> {
    process::is_application_running(Application::Chatgpt)
}

pub fn stop_codex_and_wait() -> Result<bool, String> {
    process::stop_application_and_wait(Application::Chatgpt)
}

pub fn stop_claude_desktop_and_wait() -> Result<bool, String> {
    process::stop_application_and_wait(Application::ClaudeDesktop)
}
#[cfg(test)]
mod tests;
