use super::fixture_files::{FixturePath, operator_path};
use std::{path::PathBuf, process::Child};

pub fn bundle() -> Option<PathBuf> {
    operator_path(FixturePath::Bundle).inspect(|dir| {
        assert!(
            dir.join("SHA256SUMS").is_file(),
            "select an absolute, completed Hosted bundle"
        );
    })
}

pub struct Process(pub Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
