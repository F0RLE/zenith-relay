//! Crash the current test in a child with an isolated working directory.
use std::{env, fs, path::Path, process::Command};

pub(in crate::local_pool::profiles) fn run(root: &Path, step: usize) {
    let status = Command::new(env::current_exe().unwrap())
        .args(["--exact", std::thread::current().name().unwrap()])
        .current_dir(root)
        .env("CODEX_HOME", root.join("profile"))
        .env("RELAY_SWITCH_TEST_STEP", step.to_string())
        .env("RELAY_SWITCH_TEST_ROOT", fs::canonicalize(root).unwrap())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(86), "unreached boundary {step}");
}

pub(in crate::local_pool::profiles) fn child(operation: impl FnOnce(&Path)) {
    if let Ok(step) = env::var("RELAY_SWITCH_TEST_STEP") {
        let root = env::current_dir().unwrap();
        assert_eq!(
            fs::canonicalize(&root).unwrap().as_os_str(),
            env::var_os("RELAY_SWITCH_TEST_ROOT").unwrap()
        );
        let home = env::var_os("CODEX_HOME").unwrap();
        assert_eq!(Path::new(&home).file_name().unwrap(), "profile");
        assert_eq!(
            fs::canonicalize(Path::new(&home).parent().unwrap()).unwrap(),
            fs::canonicalize(&root).unwrap()
        );
        super::INTERRUPT.set(step.parse().unwrap());
        operation(&root);
        panic!("simulated process interruption did not run");
    }
}
