mod claude_desktop;
pub(crate) mod connection;
mod opencode_desktop;
pub(crate) mod settings;

pub(crate) use claude_desktop::{
    is_claude_desktop_running, launch_claude_desktop,
    model_identity_support as claude_desktop_model_identity_support,
};
pub(crate) mod hosted_device;
pub(crate) mod hosted_preview;
mod process;

pub(crate) use process::is_codex_process;
use process::launch_codex_checked;
use settings::Application;

#[tauri::command]
pub(crate) async fn launch_application(application: Application) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || match application {
        Application::Chatgpt => launch_codex_checked(),
        Application::ClaudeDesktop => launch_claude_desktop(false),
        Application::Opencode => opencode_desktop::launch_opencode(false),
    })
    .await
    .map_err(|_| "Application launch was interrupted".to_string())?
}

pub fn launch_codex_with_profile() -> Result<(), String> {
    launch_codex_checked()
}

/// Restart OpenCode after changing its global configuration. OpenCode's
/// desktop sidecar snapshots the provider catalog at startup, and launching
/// a second instance only focuses the existing single-instance process.
pub fn restart_opencode() -> Result<(), String> {
    opencode_desktop::launch_opencode(true)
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
