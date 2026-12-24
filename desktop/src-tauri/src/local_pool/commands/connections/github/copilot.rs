//! Opt-in, short-lived Copilot SDK stdio transport for the personal GitHub
//! connection. No executable, arguments, account or endpoint come from IPC.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    env,
    io::Read,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::process::Command;
use zenith_relay_core::providers::device::github::copilot::{Inventory, Probe};

const RUNTIME: &str = "trusted Copilot runtime unavailable";
const TTL: Duration = Duration::from_secs(60);

#[derive(Eq, PartialEq)]
struct Configuration {
    path: PathBuf,
    digest: [u8; 32],
}

struct Verified {
    path: PathBuf,
    #[cfg(windows)]
    _guard: std::fs::File,
}

impl Configuration {
    fn load() -> LocalResult<Self> {
        let error = || LocalPoolError::invalid_state(RUNTIME);
        let path = env::var_os("RELAY_COPILOT_CLI")
            .map(PathBuf::from)
            .ok_or_else(error)?;
        let mut digest = [0; 32];
        hex::decode_to_slice(
            env::var("RELAY_COPILOT_CLI_SHA256").map_err(|_| error())?,
            &mut digest,
        )
        .map_err(|_| error())?;
        if !native_path(&path) {
            return Err(error());
        }
        Ok(Self { path, digest })
    }

    fn verify(&self, _home: &Path) -> Result<Verified, &'static str> {
        #[cfg(unix)]
        use zenith_relay_core::regular_file::open;
        #[cfg(windows)]
        use zenith_relay_core::regular_file::open_pinned as open;
        if !native_path(&self.path) {
            return Err(RUNTIME);
        }
        let (file, metadata) = open(&self.path, 512 * 1024 * 1024).map_err(|_| RUNTIME)?;
        #[cfg(windows)]
        let path = self.path.clone();
        // POSIX permits replacement of an open executable. Stage exactly
        // the bytes being hashed under the fresh, private runtime home.
        #[cfg(unix)]
        let (path, mut pinned) = {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            if metadata.permissions().mode() & 0o111 == 0 {
                return Err(RUNTIME);
            }
            let path = _home.join(self.path.file_name().ok_or(RUNTIME)?);
            let pinned = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o500)
                .open(&path)
                .map_err(|_| RUNTIME)?;
            (path, pinned)
        };
        let mut input = (&file).take(metadata.len() + 1);
        let mut actual = Sha256::new();
        let mut buffer = [0; 32 * 1024];
        loop {
            let n = input.read(&mut buffer).map_err(|_| RUNTIME)?;
            if n == 0 {
                break;
            }
            #[cfg(unix)]
            std::io::Write::write_all(&mut pinned, &buffer[..n]).map_err(|_| RUNTIME)?;
            actual.update(&buffer[..n]);
        }
        if metadata.len() == 0
            || input.limit() != 1
            || <[u8; 32]>::from(actual.finalize()) != self.digest
        {
            return Err(RUNTIME);
        }
        Ok(Verified {
            path,
            #[cfg(windows)]
            _guard: file,
        })
    }
}

fn native_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))
        {
            return false;
        }
    }
    path.is_absolute()
        && !path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        && ["copilot", "copilot-runtime"].iter().any(|name| {
            path.file_name()
                .is_some_and(|file| file == format!("{name}{}", env::consts::EXE_SUFFIX).as_str())
        })
}

pub(super) struct Cached {
    binding: Binding,
    config: Configuration,
    proxy_digest: Option<[u8; 32]>,
    as_of: Instant,
    expires_at_ms: u64,
    inventory: Inventory,
}

fn proxy_digest(proxy: &ProxySnapshot) -> Option<[u8; 32]> {
    proxy.url().map(|url| Sha256::digest(url.as_bytes()).into())
}

fn command(path: &Path, home: &Path, proxy: Option<&str>) -> LocalResult<Command> {
    let mut cmd = Command::new(path);
    cmd.env_clear()
        .current_dir(home)
        .args([
            "--headless",
            "--stdio",
            "--no-auto-login",
            "--no-auto-update",
        ])
        .env("COPILOT_DISABLE_KEYTAR", "1")
        .env("COPILOT_TELEMETRY_DISABLED", "true")
        .env("COPILOT_HOME", home)
        .env("COPILOT_CACHE_HOME", home.join("cache"))
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("TMPDIR", home)
        .env("TEMP", home)
        .env("TMP", home)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
        if let Some(windows) = env::var_os("SystemRoot") {
            cmd.env("SystemRoot", windows);
        }
        cmd.env("APPDATA", home).env("LOCALAPPDATA", home);
    }
    if let Some(raw) = proxy {
        // Never fall back to direct access or put proxy credentials into
        // process environment. The GitHub sign-in still owns its own proxy.
        if !url::Url::parse(raw).is_ok_and(|u| {
            u.scheme() == "http"
                && u.has_host()
                && !zenith_relay_core::url_has_userinfo(&u)
                && u.path() == "/"
                && u.query().is_none()
                && u.fragment().is_none()
        }) {
            return Err(LocalPoolError::invalid_state(
                "Copilot requires a plain HTTP proxy",
            ));
        }
        cmd.env("HTTPS_PROXY", raw).env("HTTP_PROXY", raw);
    }
    Ok(cmd)
}

async fn read(
    runtime: Verified,
    home: &Path,
    proxy: &ProxySnapshot,
    probe: Probe,
) -> LocalResult<Inventory> {
    let failed = |_| LocalPoolError::invalid_state(RUNTIME);
    let mut child = command(&runtime.path, home, proxy.url())?
        .spawn()
        .map_err(failed)?;
    drop(runtime);
    let input = child
        .stdout
        .take()
        .ok_or_else(|| LocalPoolError::invalid_state(RUNTIME))?;
    let output = child
        .stdin
        .take()
        .ok_or_else(|| LocalPoolError::invalid_state(RUNTIME))?;
    let result = probe.read(input, output).await;
    if tokio::time::timeout(Duration::from_secs(2), child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
    }
    result.map_err(LocalPoolError::invalid_state)
}

#[tauri::command]
pub async fn github_copilot_inventory(state: State<'_, DesktopState>) -> CommandResult<Inventory> {
    let app = application()?;
    let config = Configuration::load()?;
    // Only this single-flight cache is held over the runtime call. Disconnect
    // and sign-in can proceed; a changed revision rejects the late result.
    let mut cache = state.github.inventory.lock().await;
    let (initial, proxy) = {
        let _owner = exclusive(&state).await?;
        let target = Connection::binding(&NativeSecretBackend, &app)
            .map_err(LocalPoolError::invalid_state)?;
        if !target.connected() {
            return Err(LocalPoolError::invalid_state("GitHub sign-in required").into());
        }
        let proxy = selected_proxy(&target, None)?;
        if let Some(hit) = cache.as_ref()
            && hit.binding == target
            && hit.config == config
            && hit.proxy_digest == proxy_digest(&proxy)
            && hit.as_of.elapsed() < TTL
            && zenith_relay_core::unix_time_ms() < hit.expires_at_ms
        {
            return Ok(hit.inventory.clone());
        }
        (target, proxy)
    };
    *cache = None;
    let (binding, expires_at_ms) = {
        let _owner = exclusive(&state).await?;
        let mut connection = state.github.connection.lock().await;
        proxy.check()?;
        if application()? != app
            || Connection::binding(&NativeSecretBackend, &app)
                .map_err(LocalPoolError::invalid_state)?
                != initial
        {
            return Err(expired().into());
        }
        let profile = connection
            .refresh(&NativeSecretBackend, &app, proxy.url())
            .await
            .map_err(LocalPoolError::invalid_state)?;
        let binding = Connection::binding(&NativeSecretBackend, &app)
            .map_err(LocalPoolError::invalid_state)?;
        (binding, profile.expiry())
    };
    let temp = state.root.join("temp");
    let (config, runtime, home) = tokio::task::spawn_blocking(move || {
        crate::files::ensure_real_directory(&temp).map_err(|_| RUNTIME)?;
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let home = builder
            .prefix("copilot-")
            .tempdir_in(temp)
            .map_err(|_| RUNTIME)?;
        let runtime = config.verify(home.path())?;
        Ok::<_, &'static str>((config, runtime, home))
    })
    .await
    .map_err(|_| LocalPoolError::invalid_state(RUNTIME))?
    .map_err(LocalPoolError::invalid_state)?;
    let probe = {
        let _owner = exclusive(&state).await?;
        proxy.check()?;
        if application()? != app || Configuration::load()? != config {
            return Err(expired().into());
        }
        Connection::copilot_probe(&NativeSecretBackend, &app, &binding)
            .map_err(LocalPoolError::invalid_state)?
    };
    let inventory = read(runtime, home.path(), &proxy, probe).await?;
    let _owner = exclusive(&state).await?;
    proxy.check()?;
    if application()? != app
        || Configuration::load()? != config
        || zenith_relay_core::unix_time_ms() >= expires_at_ms
        || Connection::binding(&NativeSecretBackend, &app).map_err(LocalPoolError::invalid_state)?
            != binding
    {
        return Err(expired().into());
    }
    *cache = Some(Cached {
        binding,
        config,
        proxy_digest: proxy_digest(&proxy),
        as_of: Instant::now(),
        expires_at_ms,
        inventory: inventory.clone(),
    });
    Ok(inventory)
}

#[cfg(test)]
mod tests;
