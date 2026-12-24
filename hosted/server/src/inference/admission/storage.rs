use std::{
    env,
    path::{Path, PathBuf},
};
use zenith_relay_worker::Severity;

#[derive(Clone, Copy)]
pub struct Storage {
    pub(super) free_mib: u64,
    pub(super) used_pct: u8,
}

impl Storage {
    #[cfg(feature = "storage-fixture-tests")]
    pub fn fixture(used_pct: u8, free_mib: u64) -> Option<Self> {
        (used_pct <= 100 && i64::try_from(free_mib).is_ok()).then_some(Self { used_pct, free_mib })
    }

    #[cfg(feature = "storage-fixture-tests")]
    pub(super) fn for_fixture(self, reading: Self) -> Self {
        // Only the disposable vault is simulated. Never mask a real stop
        // or low free space even if a fixture asks for a healthy sample.
        if self.severity() != Severity::Normal {
            return self;
        }
        reading
    }

    #[cfg(any(target_os = "linux", windows, test))]
    pub(super) fn blocks(total: u64, available: u64, block_bytes: u64) -> Option<Self> {
        if total == 0 || block_bytes == 0 || available > total {
            return None;
        }
        // Reserved filesystem blocks are not available to the worker.
        let used = u128::from(total - available) * 100 / u128::from(total);
        Some(Self {
            free_mib: available.checked_mul(block_bytes)? >> 20,
            used_pct: used as u8,
        })
    }

    pub(super) fn severity(self) -> Severity {
        if self.free_mib < 64 || self.used_pct >= 90 {
            Severity::Critical
        } else if self.free_mib < 256 {
            Severity::Busy
        } else {
            Severity::Normal
        }
    }
}

#[cfg(target_os = "linux")]
fn measure(path: &Path) -> Option<Storage> {
    let stats = rustix::fs::statvfs(path).ok()?;
    Storage::blocks(stats.f_blocks, stats.f_bavail, stats.f_frsize)
}

#[cfg(windows)]
fn measure(path: &Path) -> Option<Storage> {
    // A volume may still exist when a watched data directory has disappeared.
    if !path.is_dir() {
        return None;
    }
    let stats = fs4::statvfs(path).ok()?;
    Storage::blocks(stats.total_space(), stats.available_space(), 1)
}

#[cfg(not(any(target_os = "linux", windows)))]
fn measure(_: &Path) -> Option<Storage> {
    None
}

pub(super) struct Volumes {
    vault: PathBuf,
    extra: Vec<PathBuf>,
}

impl Volumes {
    pub fn new(vault: &Path) -> Result<Self, &'static str> {
        let mut extra = Vec::new();
        if let Some(paths) = env::var_os("ZENITH_RELAY_HOSTED_STORAGE_WATCH") {
            if !cfg!(any(target_os = "linux", windows)) || paths.is_empty() {
                return Err("storage watch requires Linux or Windows and absolute paths");
            }
            for path in env::split_paths(&paths) {
                if !path.is_absolute() || extra.len() >= 8 {
                    return Err("expected at most eight absolute storage watch paths");
                }
                extra.push(path);
            }
        }
        Ok(Self {
            vault: vault.into(),
            extra,
        })
    }

    pub fn required(&self) -> bool {
        !self.extra.is_empty()
    }

    pub fn sample(&self) -> Option<Storage> {
        self.sample_with(measure)
    }

    fn sample_with(&self, read: impl Fn(&Path) -> Option<Storage>) -> Option<Storage> {
        let mut disk = read(&self.vault)?;
        for path in &self.extra {
            let other = read(path)?;
            disk.free_mib = disk.free_mib.min(other.free_mib);
            disk.used_pct = disk.used_pct.max(other.used_pct);
        }
        Some(disk)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "storage-fixture-tests")]
    #[test]
    fn fixture_never_hides_a_real_stop_or_low_free_space() {
        let healthy = Storage::fixture(50, 4096).unwrap();
        for (used, free) in [(90, 4096), (50, 255), (50, 63)] {
            let disk = Storage::fixture(used, free).unwrap().for_fixture(healthy);
            assert_eq!((disk.used_pct, disk.free_mib), (used, free));
        }
        let disk = Storage::fixture(81, 4096).unwrap().for_fixture(healthy);
        assert_eq!((disk.used_pct, disk.free_mib), (50, 4096));
    }

    #[test]
    fn independent_mounts_use_both_worst_limits_and_never_ignore_missing_data() {
        let paths = Volumes {
            vault: "vault".into(),
            extra: vec!["data".into(), "wal".into()],
        };
        assert!(paths.required());
        let read = |path: &Path| match path.to_str()? {
            "vault" => Storage::blocks(5000, 3000, 1 << 20),
            "data" => Storage::blocks(10000, 900, 1 << 20),
            "wal" => Storage::blocks(128, 50, 1 << 20),
            _ => None,
        };
        let disk = paths.sample_with(read).unwrap();
        assert_eq!((disk.free_mib, disk.used_pct), (50, 91));
        assert!(
            paths
                .sample_with(|p| read(p).filter(|_| p != Path::new("data")))
                .is_none()
        );
    }
}
