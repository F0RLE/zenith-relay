use std::{path::PathBuf, process::Child};

pub fn bundle() -> Option<PathBuf> {
    std::env::var_os("RELAY_HOSTED_TEST_BUNDLE").map(|value| {
        let dir = PathBuf::from(value);
        assert!(
            dir.is_absolute() && dir.join("SHA256SUMS").is_file(),
            "select an absolute, completed Hosted bundle"
        );
        dir
    })
}

pub struct Process(pub Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
