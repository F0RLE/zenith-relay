use std::path::Path;
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
use super::is_codex_running;
use super::opencode_desktop::{
    is_linux_opencode_desktop_path, is_macos_app_executable, is_macos_opencode_desktop_path,
    is_windows_opencode_desktop_path,
};
#[cfg(target_os = "windows")]
use super::process::{
    parse_windows_start_apps_output, windows_taskkill_arguments, windows_taskkill_failure,
};
use super::process::{process_stop_is_stable, targets_have_exited};
use super::settings::Application;
use sysinfo::Pid;

#[test]
fn launch_confirmation_requires_a_running_desktop() {
    for (application, product) in [
        (Application::Opencode, "OpenCode"),
        (Application::ClaudeDesktop, "Claude Desktop"),
    ] {
        assert!(
            super::process::wait_for_application_start(|| Ok(true), Duration::ZERO, application)
                .is_ok()
        );
        let error =
            super::process::wait_for_application_start(|| Ok(false), Duration::ZERO, application)
                .unwrap_err();
        assert!(error.contains(product));
        assert!(error.contains("saved profile was kept"));
    }
    let mut probes = 0;
    assert!(
        super::process::wait_for_application_start(
            || {
                probes += 1;
                Ok(probes == 2)
            },
            Duration::from_secs(2),
            Application::Opencode,
        )
        .is_ok()
    );
    assert_eq!(probes, 2);
}

#[test]
fn launch_confirmation_propagates_process_inspection_failure() {
    let mut probes = 0;
    let error = super::process::wait_for_application_start(
        || {
            probes += 1;
            Err("process inspection unavailable".to_string())
        },
        Duration::from_secs(2),
        Application::Opencode,
    )
    .unwrap_err();
    assert_eq!(error, "process inspection unavailable");
    assert_eq!(probes, 1);
}

#[test]
fn desktop_helpers_are_neither_running_clients_nor_stop_targets() {
    for (application, name, path) in [
        #[cfg(target_os = "windows")]
        (
            Application::ClaudeDesktop,
            "Claude.exe",
            r"C:\Users\Test\Claude\app-1.0\Claude.exe",
        ),
        #[cfg(not(target_os = "windows"))]
        (
            Application::ClaudeDesktop,
            "Claude",
            "/Applications/Claude.app/Contents/MacOS/Claude",
        ),
        #[cfg(target_os = "windows")]
        (
            Application::Chatgpt,
            "ChatGPT.exe",
            r"C:\Program Files\WindowsApps\OpenAI.ChatGPT_test\app\ChatGPT.exe",
        ),
        #[cfg(target_os = "windows")]
        (
            Application::Opencode,
            "OpenCode.exe",
            r"C:\Apps\OpenCode\OpenCode.exe",
        ),
        #[cfg(target_os = "macos")]
        (
            Application::Chatgpt,
            "ChatGPT",
            "/Applications/ChatGPT.app/Contents/MacOS/ChatGPT",
        ),
        #[cfg(target_os = "macos")]
        (
            Application::Opencode,
            "OpenCode",
            "/Applications/OpenCode.app/Contents/MacOS/OpenCode",
        ),
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        (Application::Opencode, "opencode", "/opt/OpenCode/opencode"),
    ] {
        let executable = Some(Path::new(path));
        assert!(application.matches_process_identity(name, executable, &[name]));
        for role in ["renderer", "gpu-process", "utility", "crashpad-handler"] {
            assert!(
                !application.matches_process_identity(
                    name,
                    executable,
                    &[name.to_string(), format!("--type={role}")]
                ),
                "{application:?} {role}"
            );
        }
    }
}

#[cfg(target_os = "windows")]
#[test]
fn codex_name_alone_does_not_authorize_stopping_a_process() {
    for executable in [None, Some(Path::new(r"C:\Other\OpenAI.Codex.exe"))] {
        assert!(!Application::Chatgpt.matches_process_identity(
            "OpenAI.Codex.exe",
            executable,
            &[""]
        ));
    }
    assert!(Application::Chatgpt.matches_process_identity(
        "OpenAI.Codex.exe",
        Some(Path::new(
            r"C:\Program Files\WindowsApps\OpenAI.Codex_test\app\OpenAI.Codex.exe"
        )),
        &[""]
    ));
}

#[test]
fn unix_desktop_paths_do_not_include_terminal_clients_or_helpers() {
    assert!(is_macos_app_executable(
        Path::new("/Applications/Codex.app/Contents/MacOS/Codex"),
        "codex",
        "codex"
    ));
    assert!(is_macos_app_executable(
        Path::new("/Users/test/Applications/ChatGPT.app/Contents/MacOS/ChatGPT"),
        "chatgpt",
        "chatgpt"
    ));
    assert!(!is_macos_app_executable(
        Path::new("/Applications/Codex.app/Contents/Resources/codex"),
        "codex",
        "codex"
    ));
    assert!(!is_macos_app_executable(
        Path::new("/usr/local/bin/codex"),
        "codex",
        "codex"
    ));
    assert!(is_macos_opencode_desktop_path(Path::new(
        "/Applications/OpenCode.app/Contents/MacOS/OpenCode"
    )));
    assert!(!is_macos_opencode_desktop_path(Path::new(
        "/Users/test/.opencode/bin/opencode"
    )));
    assert!(is_linux_opencode_desktop_path(Path::new(
        "/usr/bin/ai.opencode.desktop"
    )));
    assert!(is_linux_opencode_desktop_path(Path::new(
        "/opt/OpenCode/opencode"
    )));
    assert!(!is_linux_opencode_desktop_path(Path::new(
        "/usr/local/bin/opencode"
    )));
    assert!(!is_linux_opencode_desktop_path(Path::new(
        "/home/test/.opencode/bin/opencode"
    )));
}

#[test]
fn windows_opencode_desktop_path_excludes_cli_installation() {
    assert!(is_windows_opencode_desktop_path(Path::new(
        r"C:\Users\test\AppData\Local\Programs\@opencode-aidesktop\opencode.exe"
    )));
    assert!(is_windows_opencode_desktop_path(Path::new(
        r"D:\Apps\OpenCode\OpenCode.exe"
    )));
    assert!(is_windows_opencode_desktop_path(Path::new(
        r"D:\Apps\OpenCode Beta\OpenCode Beta.exe"
    )));
    assert!(!is_windows_opencode_desktop_path(Path::new(
        r"D:\Apps\OpenCode\resources\opencode.exe"
    )));
    assert!(!is_windows_opencode_desktop_path(Path::new(
        r"D:\Apps\Other\opencode.exe"
    )));
    assert!(!is_windows_opencode_desktop_path(Path::new(
        r"C:\Users\test\AppData\Local\Programs\OpenCode\bin\opencode.exe"
    )));
    assert!(!is_windows_opencode_desktop_path(Path::new(
        r"C:\Users\test\.opencode\bin\opencode.exe"
    )));
    assert!(!is_windows_opencode_desktop_path(Path::new(
        r"C:\Users\test\scoop\apps\opencode\current\opencode.exe"
    )));
}

#[test]
fn target_pid_probe_ignores_unrelated_processes() {
    let current = Pid::from_u32(std::process::id());
    let missing = Pid::from_u32(u32::MAX);
    assert!(!targets_have_exited(&[missing, current]).unwrap());
    assert!(targets_have_exited(&[missing]).unwrap());
    assert!(targets_have_exited(&[]).unwrap());
}

#[test]
fn stable_stop_wait_resets_when_process_reappears() {
    let started = Instant::now();
    let window = Duration::from_millis(500);
    let mut empty_since = None;

    assert!(!process_stop_is_stable(
        false,
        &mut empty_since,
        started,
        window
    ));
    assert!(!process_stop_is_stable(
        true,
        &mut empty_since,
        started + window,
        window
    ));
    assert!(!process_stop_is_stable(
        false,
        &mut empty_since,
        started + window,
        window
    ));
    assert!(process_stop_is_stable(
        false,
        &mut empty_since,
        started + window + window,
        window
    ));
}

#[cfg(target_os = "windows")]
#[test]
fn windows_store_codex_matches_only_the_desktop_root() {
    let executable = Path::new(
        r"C:\Program Files\WindowsApps\OpenAI.Codex_26.707.3748.0_x64__2p2nqsd0c76g0\app\ChatGPT.exe",
    );
    assert!(Application::Chatgpt.matches_process_identity("ChatGPT.exe", Some(executable), &[""]));
    assert!(!Application::Chatgpt.matches_process_identity(
        "codex.exe",
        Some(Path::new(r"C:\tools\codex.exe")),
        &["app-server"]
    ));
    assert!(!Application::Chatgpt.matches_process_identity(
        "codex.exe",
        Some(Path::new(
            r"C:\Users\synthetic-user\AppData\Local\OpenAI\Codex\bin\codex.exe"
        )),
        &["app-server"]
    ));
    assert!(Application::Chatgpt.matches_process_identity(
        "ChatGPT.exe",
        Some(Path::new(
            r"C:\Program Files\WindowsApps\OpenAI.ChatGPT_2.0.0_x64__2p2nqsd0c76g0\app\ChatGPT.exe"
        )),
        &[""]
    ));
}

#[cfg(target_os = "windows")]
#[test]
fn windows_relay_is_never_classified_as_codex() {
    assert!(!Application::Chatgpt.matches_process_identity(
        "Zenith Relay.exe",
        Some(Path::new(
            r"C:\Users\synthetic-user\Desktop\Zenith Relay.exe"
        )),
        &[""]
    ));
}

#[cfg(target_os = "windows")]
#[test]
fn windows_taskkill_never_targets_a_process_tree() {
    assert_eq!(
        windows_taskkill_arguments(1234, false),
        vec!["/PID".to_string(), "1234".to_string()]
    );
    assert_eq!(
        windows_taskkill_arguments(1234, true),
        vec!["/PID".to_string(), "1234".to_string(), "/F".to_string()]
    );
}

#[cfg(target_os = "windows")]
#[test]
fn windows_taskkill_uses_status_without_decoding_console_output() {
    use std::os::windows::process::ExitStatusExt;
    use std::process::{ExitStatus, Output};

    for (code, expected) in [
        (0, None),
        (1, Some("taskkill exit code: Some(1)".to_string())),
        (128, Some("taskkill exit code: Some(128)".to_string())),
    ] {
        let output = Output {
            status: ExitStatus::from_raw(code),
            stdout: vec![0xff, 0xfe, 0x80],
            stderr: vec![0x81, 0xf0, 0xff],
        };
        assert_eq!(windows_taskkill_failure(Ok(output)), expected);
    }
}

#[cfg(target_os = "windows")]
#[test]
fn windows_taskkill_io_failure_keeps_codes_without_raw_error_text() {
    let error = std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "localized private subprocess detail",
    );
    assert_eq!(
        windows_taskkill_failure(Err(error)).as_deref(),
        Some("taskkill I/O error: PermissionDenied (OS code: None)")
    );
    assert_eq!(
        windows_taskkill_failure(Err(std::io::Error::from_raw_os_error(5))).as_deref(),
        Some("taskkill I/O error: PermissionDenied (OS code: Some(5))")
    );
}

#[cfg(target_os = "windows")]
#[test]
fn windows_opencode_requires_a_supported_process_name() {
    let executable =
        Path::new(r"C:\Users\test\AppData\Local\Programs\@opencode-aidesktop\opencode.exe");
    assert!(Application::Opencode.matches_process_identity(
        "opencode.exe",
        Some(executable),
        &[""]
    ));
    assert!(!Application::Opencode.matches_process_identity("other.exe", Some(executable), &[""]));
}

#[cfg(target_os = "windows")]
#[test]
fn start_apps_parser_prefers_chatgpt_and_rejects_unrelated_apps() {
    let targets = parse_windows_start_apps_output(concat!(
        "Codex\tOpenAI.Codex_2p2nqsd0c76g0!App\n",
        "ChatGPT\tOpenAI.ChatGPT_2p2nqsd0c76g0!App\n",
        "Zenith Relay\tcom.zenith.relay\n",
        "ChatGPT\tOther.ChatGPT!App\n",
        "ChatGPT\tOpenAI.ChatGPT_missing_separator\n",
        "Codex\tOpenAI.Codex_test!App & extra\n",
    ));
    assert_eq!(
        targets,
        vec![
            r"shell:AppsFolder\OpenAI.ChatGPT_2p2nqsd0c76g0!App",
            r"shell:AppsFolder\OpenAI.Codex_2p2nqsd0c76g0!App"
        ]
    );
}

#[cfg(target_os = "windows")]
#[test]
fn detects_running_installed_codex_when_requested() {
    if std::env::var("ZENITH_TEST_RUNNING_CODEX").as_deref() == Ok("1") {
        assert!(
            is_codex_running().unwrap(),
            "running Codex desktop was not detected"
        );
    }
}
