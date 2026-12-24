use super::*;
use std::{collections::BTreeMap, ffi::OsStr, fs};

fn cli(root: &Path) -> PathBuf {
    root.join(format!("copilot{}", env::consts::EXE_SUFFIX))
}

#[test]
fn runtime_selection_rejects_aliases_scripts_and_relative_paths() {
    let root = tempfile::tempdir().unwrap();
    assert!(native_path(&cli(root.path())));
    for path in [
        cli(Path::new(".")),
        cli(&root.path().join("other/..")),
        root.path().join("copilot.cmd"),
        root.path().join("copilot.sh"),
        root.path().join("github.exe"),
    ] {
        assert!(!native_path(&path));
    }
    #[cfg(windows)]
    assert!(!native_path(Path::new(r"\\remote\share\copilot.exe")));
}

#[test]
fn only_the_pinned_executable_can_supply_the_child_image() {
    let install = tempfile::tempdir().unwrap();
    let path = cli(install.path());
    fs::write(&path, b"fixture").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut spec = Configuration {
        path: path.clone(),
        digest: [0; 32],
    };
    assert!(spec.verify(tempfile::tempdir().unwrap().path()).is_err());
    spec.digest = Sha256::digest(b"fixture").into();
    let home = tempfile::tempdir().unwrap();
    let pinned = spec.verify(home.path()).unwrap();
    #[cfg(windows)]
    {
        assert!(fs::write(&path, b"changed").is_err());
        assert!(fs::rename(&path, install.path().join("retired")).is_err());
    }
    #[cfg(unix)]
    fs::write(&path, b"changed").unwrap();
    assert_eq!(fs::read(&pinned.path).unwrap(), b"fixture");
    drop(pinned);
    fs::write(&path, b"changed").unwrap();
    assert!(spec.verify(tempfile::tempdir().unwrap().path()).is_err());
}

#[test]
fn stdio_runtime_has_no_ambient_login_or_user_profile() {
    let home = tempfile::tempdir().unwrap();
    let path = cli(home.path());
    let proxy = "http://127.0.0.1:11111";
    let cmd = command(&path, home.path(), Some(proxy)).unwrap();
    let cmd = cmd.as_std();
    assert_eq!(cmd.get_program(), &path);
    assert_eq!(cmd.get_current_dir(), Some(home.path()));
    assert!(cmd.get_args().eq([
        "--headless",
        "--stdio",
        "--no-auto-login",
        "--no-auto-update"
    ]));
    let vars: BTreeMap<_, _> = cmd.get_envs().collect();
    for name in [
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "COPILOT_GITHUB_TOKEN",
        "PATH",
        "NODE_OPTIONS",
    ] {
        assert!(!vars.contains_key(OsStr::new(name)));
    }
    for name in ["HOME", "USERPROFILE", "COPILOT_HOME", "TEMP", "TMP"] {
        assert_eq!(vars[OsStr::new(name)], Some(home.path().as_os_str()));
    }
    for name in ["HTTP_PROXY", "HTTPS_PROXY"] {
        assert_eq!(vars[OsStr::new(name)], Some(OsStr::new(proxy)));
    }
    for invalid in [
        "socks5://127.0.0.1:5555",
        "https://proxy.invalid",
        "http://login:password@proxy.invalid",
        "http://proxy.invalid/?credential=private",
        "http://proxy.invalid/path",
        "broken",
    ] {
        assert!(command(&path, home.path(), Some(invalid)).is_err());
    }
}
