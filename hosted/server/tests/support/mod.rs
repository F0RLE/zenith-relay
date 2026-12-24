mod cluster;
#[path = "../fixture_files.rs"]
pub mod fixture_files;
pub use cluster::{Cluster, port};
mod process;
pub use process::{Process, bundle};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    time::Duration,
};

impl Cluster {
    pub fn role_file(&self, role: &str) -> std::path::PathBuf {
        let secret = self.temp.path().join(role);
        fs::write(&secret, self.dsn(role)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
        }
        secret
    }
    pub fn cli(&self, role: &str, cfg: &Path) -> Command {
        let secret = self.role_file(role);
        let bundle = bundle();
        let executable = bundle.as_ref().map_or_else(
            || PathBuf::from(env!("CARGO_BIN_EXE_zenith-relay-hosted")),
            |dir| {
                dir.join("server").join(format!(
                    "zenith-relay-hosted{}",
                    std::env::consts::EXE_SUFFIX
                ))
            },
        );
        let mut cmd = Command::new(executable);
        cmd.env("ZENITH_RELAY_HOSTED_CONFIG", cfg)
            .env("ZENITH_RELAY_HOSTED_DATABASE_URL_FILE", secret)
            .stdin(Stdio::null());
        if bundle.is_some() {
            cmd.current_dir(self.temp.path());
        }
        cmd
    }
}

pub async fn ready(child: &mut Process, client: &reqwest::Client, url: &str) {
    let mut observation = "no response".to_owned();
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let status = child.0.try_wait().unwrap();
            assert!(status.is_none(), "serve exited early: {status:?}");
            observation = match client.get(url).send().await {
                Ok(response) if response.status().is_success() => return,
                Ok(response) => format!("HTTP {}", response.status()),
                Err(error) if error.is_timeout() => "HTTP request timed out".into(),
                Err(error) if error.is_connect() => "connection failed".into(),
                Err(_) => "HTTP request failed".into(),
            };
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await;
    assert!(result.is_ok(), "serve readiness: {observation}");
}

#[allow(dead_code)]
pub async fn exited(child: &mut Process) -> ExitStatus {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("process did not exit")
}
