use serde_json::Value;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};
use zenith_relay_core::catalog::official_codex_mode_rows;

const MAX_BUNDLED_CODEX_CATALOG_BYTES: usize = 2 * 1024 * 1024;

pub(in crate::local_pool) fn bundled_codex_modes() -> BTreeMap<String, Value> {
    codex_cli_candidates()
        .into_iter()
        .find_map(|executable| read_bundled_codex_catalog(&executable))
        .as_ref()
        .map(bundled_client_defaults)
        .unwrap_or_default()
}

fn bundled_client_defaults(catalog: &Value) -> BTreeMap<String, Value> {
    let mut rows = official_codex_mode_rows(catalog);
    for model in catalog["models"].as_array().into_iter().flatten() {
        let Some(slug) = model["slug"]
            .as_str()
            .filter(|id| zenith_relay_core::is_valid_model_id(id))
        else {
            continue;
        };
        if model["visibility"] != "list" || model["supported_in_api"] != true {
            continue;
        }
        let Some(default) = model["context_window"].as_u64().filter(|n| *n > 0) else {
            continue;
        };
        let row = rows
            .entry(zenith_relay_core::model_id_key(slug))
            .or_insert_with(|| serde_json::json!({"slug":slug}));
        row["context_window"] = default.into();
        if let Some(max) = model["max_context_window"]
            .as_u64()
            .filter(|n| *n >= default)
        {
            row["max_context_window"] = max.into();
        }
        if let Some(percent) = model["effective_context_window_percent"]
            .as_u64()
            .filter(|n| (1..=100).contains(n))
        {
            row["effective_context_window_percent"] = percent.into();
        }
    }
    rows
}

#[test]
fn bundled_windows_are_independent_of_special_modes_and_require_listed_models() {
    let rows = bundled_client_defaults(&serde_json::json!({"models":[
        {"slug":"normal","visibility":"list","supported_in_api":true,"context_window":272000,
         "max_context_window":872000,"effective_context_window_percent":95},
        {"slug":"hidden","visibility":"hide","supported_in_api":true,"context_window":500000},
        {"slug":"missing","visibility":"list","context_window":500000},
        {"slug":"invalid","visibility":"list","supported_in_api":true,"context_window":"500000"}
    ]}));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows["normal"]["context_window"], 272000);
    assert_eq!(rows["normal"]["max_context_window"], 872000);
    assert_eq!(rows["normal"]["effective_context_window_percent"], 95);
    assert!(rows["normal"].get("supported_reasoning_levels").is_none());
}

fn codex_cli_candidates() -> Vec<OsString> {
    let mut candidates = Vec::new();
    // The standalone CLI can lag behind the app that opens this profile.
    #[cfg(windows)]
    if let Some(cli) = desktop_package_cli() {
        candidates.push(cli.into_os_string());
    }
    candidates.push(OsString::from("codex"));
    if let Some(bin_dir) = installed_codex_bin_dir()
        && let Some(executable) = newest_installed_codex_executable(&bin_dir)
    {
        candidates.push(executable.into_os_string());
    }
    candidates
}

#[cfg(windows)]
fn desktop_package_cli() -> Option<PathBuf> {
    use std::{
        os::windows::process::CommandExt,
        process::Stdio,
        sync::OnceLock,
        time::{Duration, Instant},
    };
    static PACKAGE: OnceLock<Option<PathBuf>> = OnceLock::new();
    PACKAGE
        .get_or_init(|| {
            let shell = PathBuf::from(std::env::var_os("SystemRoot")?)
                .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
            let mut child = Command::new(shell)
                .creation_flags(0x0800_0000)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .stdout(Stdio::piped())
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    concat!(
                        "[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); ",
                        "Get-AppxPackage -Name OpenAI.Codex | ",
                        "Where-Object PackageFamilyName -eq OpenAI.Codex_2p2nqsd0c76g0 | ",
                        "Select-Object -First 1 -ExpandProperty InstallLocation"
                    ),
                ])
                .spawn()
                .ok()?;
            // A stalled AppX service must not block pool startup.
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return None;
                    }
                }
            }
            let output = child.wait_with_output().ok()?;
            let root = Path::new(std::str::from_utf8(&output.stdout).ok()?.trim());
            let cli = root.join(r"app\resources\codex.exe");
            (output.status.success() && root.is_absolute() && cli.is_file()).then_some(cli)
        })
        .clone()
}

fn installed_codex_bin_dir() -> Option<PathBuf> {
    let local_app_data = std::env::var_os("LOCALAPPDATA")?;
    Some(
        PathBuf::from(local_app_data)
            .join("OpenAI")
            .join("Codex")
            .join("bin"),
    )
}

pub(super) fn codex_cli_file_name() -> &'static str {
    if cfg!(windows) { "codex.exe" } else { "codex" }
}

pub(super) fn newest_installed_codex_executable(bin_dir: &Path) -> Option<PathBuf> {
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for directory_entry in fs::read_dir(bin_dir).ok()?.flatten() {
        let candidate = directory_entry.path().join(codex_cli_file_name());
        let Ok(metadata) = fs::metadata(&candidate) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        let replace = match &newest {
            Some((latest_modified_at, latest_catalog_path)) => {
                modified > *latest_modified_at
                    || (modified == *latest_modified_at && candidate > *latest_catalog_path)
            }
            None => true,
        };
        if replace {
            newest = Some((modified, candidate));
        }
    }
    newest.map(|(_, path)| path)
}

fn read_bundled_codex_catalog(executable: &OsString) -> Option<Value> {
    let mut command = Command::new(executable);
    command.args(["debug", "models", "--bundled"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let command_output = command.output().ok()?;
    if !command_output.status.success()
        || command_output.stdout.len() > MAX_BUNDLED_CODEX_CATALOG_BYTES
    {
        return None;
    }
    serde_json::from_slice(&command_output.stdout).ok()
}
