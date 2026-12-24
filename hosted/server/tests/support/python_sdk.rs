use super::caddy::Edge;
use super::fixture_files::{FixturePath, executable};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};

pub(super) enum Sdk {
    #[cfg(feature = "openai-sdk-tests")]
    Responses,
    #[cfg(feature = "native-sdk-tests")]
    Native,
}

pub(super) async fn run(sdk: Sdk, edge: &Edge, key: &str, args: &[&str]) -> String {
    let (tool, script) = match sdk {
        #[cfg(feature = "openai-sdk-tests")]
        Sdk::Responses => (FixturePath::OpenAiPython, "responses_sdk_smoke.py"),
        #[cfg(feature = "native-sdk-tests")]
        Sdk::Native => (FixturePath::NativePython, "native_sdk_smoke.py"),
    };
    let python = executable(tool);
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/support")
        .join(script);
    let port = reqwest::Url::parse(&edge.origin).unwrap().port().unwrap();
    let mut command = Command::new(python);
    command
        .args(["-I", "-B"])
        .arg(script)
        .arg(port.to_string())
        .arg(&edge.certificate)
        .args(args)
        .env_clear()
        .env("RELAY_TEST_SDK_KEY", key)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", root);
    }
    let output = timeout(Duration::from_secs(25), command.output())
        .await
        .expect("SDK fixture timed out")
        .expect("start SDK fixture");
    assert!(
        output.status.success(),
        "SDK fixture failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}
