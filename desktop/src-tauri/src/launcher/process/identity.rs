use std::ffi::OsStr;
use std::path::Path;
use sysinfo::{Process, ProcessesToUpdate, System};

use super::super::{claude_desktop, opencode_desktop, settings::Application};

pub(super) fn inspect_processes(update: ProcessesToUpdate<'_>) -> Result<System, String> {
    let mut system =
        System::new().map_err(|error| format!("Could not inspect processes: {error}"))?;
    system.refresh_processes(update, true);
    Ok(system)
}

pub(super) fn matching_processes(
    system: &System,
    application: Application,
) -> impl Iterator<Item = &Process> {
    system
        .processes()
        .values()
        .filter(move |process| application.matches_process(process))
}

pub(crate) fn is_codex_process(process: &Process) -> bool {
    Application::Chatgpt.matches_process(process)
}

impl Application {
    fn matches_process(self, process: &Process) -> bool {
        self.matches_process_identity(process.name(), process.exe(), process.cmd())
    }

    pub(in crate::launcher) fn matches_process_identity(
        self,
        name: impl AsRef<OsStr>,
        executable: Option<&Path>,
        command: &[impl AsRef<OsStr>],
    ) -> bool {
        let Some(path) = executable else {
            return false;
        };
        // Chromium helpers can use the same executable as the desktop root.
        if command
            .iter()
            .any(|argument| argument.as_ref().as_encoded_bytes().starts_with(b"--type="))
        {
            return false;
        }
        match self {
            Self::Chatgpt => is_chatgpt_desktop(name.as_ref(), path),
            Self::ClaudeDesktop => claude_desktop::is_desktop_executable(path),
            Self::Opencode => is_opencode_desktop(name.as_ref(), path),
        }
    }
}

fn is_opencode_desktop(name: &OsStr, path: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        [
            "opencode.exe",
            "opencode-desktop.exe",
            "OpenCode Dev.exe",
            "OpenCode Beta.exe",
        ]
        .into_iter()
        .any(|candidate| name.eq_ignore_ascii_case(candidate))
            && opencode_desktop::is_windows_opencode_desktop_path(path)
    }

    #[cfg(not(target_os = "windows"))]
    {
        if cfg!(target_os = "macos") {
            name.eq_ignore_ascii_case("OpenCode")
                && opencode_desktop::is_macos_opencode_desktop_path(path)
        } else {
            opencode_desktop::is_linux_opencode_desktop_path(path)
                && ["opencode", "opencode-desktop", "ai.opencode.desktop"]
                    .into_iter()
                    .any(|candidate| name.eq_ignore_ascii_case(candidate))
        }
    }
}

fn is_chatgpt_desktop(name: &OsStr, path: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        let path = path
            .to_string_lossy()
            .replace('/', "\\")
            .to_ascii_lowercase();
        // Keep this exclusion explicit. Relay may launch or own a process
        // tree that contains a compatible executable name in the future, but
        // profile switching must never classify Relay itself as Codex.
        if path.ends_with("\\zenith relay.exe") {
            return false;
        }
        if name.eq_ignore_ascii_case("ChatGPT.exe") {
            return path.contains("openai.codex_")
                || path.contains("openai.chatgpt_")
                || path.contains("\\chatgpt\\")
                || path.contains("\\codex\\");
        }
        // Do not match the standalone Codex CLI (`...\\OpenAI\\Codex\\bin\\codex.exe`):
        // profile switching must never terminate the active Relay/Codex task.
        let packaged_desktop = path.contains("\\windowsapps\\openai.")
            || path.contains("\\program files\\chatgpt\\")
            || path.contains("\\program files\\codex\\");
        (name.eq_ignore_ascii_case("OpenAI.Codex.exe") || name.eq_ignore_ascii_case("Codex.exe"))
            && packaged_desktop
            && !path.contains("\\resources\\codex.exe")
    }

    #[cfg(not(target_os = "windows"))]
    {
        if cfg!(target_os = "linux") {
            return path.ends_with("chatgpt-desktop")
                || path == Path::new("/opt/ChatGPT/chatgpt")
                || path == Path::new("/opt/chatgpt/ChatGPT");
        }
        cfg!(target_os = "macos")
            && ((name.eq_ignore_ascii_case("ChatGPT")
                && opencode_desktop::is_macos_app_executable(path, "chatgpt", "chatgpt"))
                || (name.eq_ignore_ascii_case("Codex")
                    && opencode_desktop::is_macos_app_executable(path, "codex", "codex")))
    }
}
