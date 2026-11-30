use super::caddy::Edge;
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};

pub(super) async fn run(
    executable_var: &str,
    script: &str,
    edge: &Edge,
    key: &str,
    args: &[&str],
) -> String {
    let python = PathBuf::from(
        std::env::var_os(executable_var).unwrap_or_else(|| panic!("set {executable_var}")),
    );
    assert!(python.is_absolute() && python.is_file());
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
