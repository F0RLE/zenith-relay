use super::*;

#[test]
fn only_selected_desktop_images_can_wake_relay() {
    for (app, path) in [
        (
            Application::Chatgpt,
            r"C:\Program Files\WindowsApps\OpenAI.Codex_test\app\ChatGPT.exe",
        ),
        (
            Application::ClaudeDesktop,
            r"C:\Program Files\WindowsApps\AnthropicPBC.Claude_test\app\Claude.exe",
        ),
        (
            Application::Opencode,
            r"C:\Users\Test\Programs\@opencode-aidesktop\OpenCode.exe",
        ),
    ] {
        let path = Path::new(path);
        assert_eq!(selected_client(&[app], path), Some(app));
        let others = Application::ALL
            .into_iter()
            .filter(|candidate| *candidate != app)
            .collect::<Vec<_>>();
        assert_eq!(selected_client(&others, path), None);
    }
    for path in [
        r"C:\Program Files\WindowsApps\OpenAI.Codex_test\app\resources\codex.exe",
        r"C:\Users\Test\.local\bin\claude.exe",
        r"C:\Users\Test\Programs\OpenCode\resources\opencode.exe",
        r"C:\Tools\Zenith Relay.exe",
    ] {
        assert_eq!(selected_client(&Application::ALL, Path::new(path)), None);
    }
}

#[test]
fn invalid_watcher_arguments_do_not_start_a_desktop_or_open_settings() {
    for args in [
        vec![WATCH],
        vec![WATCH, "0"],
        vec![WATCH, "1", "0"],
        vec!["--tray", WATCH, "7"],
        vec![WATCH, "7", "123", "extra"],
    ] {
        let args: Vec<_> = args.into_iter().map(OsString::from).collect();
        assert_eq!(watch(&args), Err(Error::Unavailable));
    }
}
