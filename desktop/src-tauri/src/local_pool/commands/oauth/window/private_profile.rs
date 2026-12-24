use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// Owns one WebView data directory. Ephemeral drafts are removed on close;
/// a saved local account's directory is retained on this installation only.
pub(in crate::local_pool::commands::oauth) struct PrivateProfile {
    path: PathBuf,
    retained: Arc<AtomicBool>,
    lease: Option<fs::File>,
}

const LEASE: &str = ".relay-ephemeral-v1";
const DRAFT: &str = ".relay-draft-v1";

/// Inspect only marked disposable profiles, never the persistent accounts or
/// other contents of temp. A crash releases the OS lease; another live app or
/// a lingering WebView process must still be able to veto removal.
pub(crate) fn recover_abandoned(temp: &Path) {
    recover_marked(temp, LEASE, |name, _| {
        uuid::Uuid::parse_str(name).is_ok_and(|id| id.simple().to_string() == name)
    });
}

/// Run only after opening the inventory. A crash after the account commit but
/// before the marker is removed must not turn a saved profile into a draft.
pub(crate) fn recover_drafts<'a>(data: &Path, saved: impl Iterator<Item = &'a str>) {
    let protected: std::collections::HashSet<_> = saved.map(|id| account_path(data, id)).collect();
    recover_marked(data, DRAFT, |name, path| {
        name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit()) && !protected.contains(path)
    });
}

fn recover_marked(base: &Path, marker: &str, eligible: impl Fn(&str, &Path) -> bool) {
    let root = base.join("sign-in");
    if [base, &root]
        .iter()
        .any(|p| !fs::symlink_metadata(p).is_ok_and(|m| crate::files::is_real_directory(&m)))
    {
        return;
    }
    let Ok(entries) = fs::read_dir(&root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if !name.to_str().is_some_and(|s| eligible(s, &path))
            || !fs::symlink_metadata(&path).is_ok_and(|m| crate::files::is_real_directory(&m))
        {
            continue;
        }
        let marker = path.join(marker);
        if !fs::symlink_metadata(&marker)
            .is_ok_and(|m| m.is_file() && !m.is_symlink() && m.len() == 0)
        {
            continue;
        }
        let Ok(lease) = fs::OpenOptions::new().read(true).write(true).open(marker) else {
            continue;
        };
        if lease.try_lock().is_ok() && webview_uses_profile(&path).is_ok_and(|busy| !busy) {
            let _ = fs::remove_dir_all(path);
        }
    }
}

pub(crate) fn account_path(root: &Path, account_id: &str) -> PathBuf {
    use sha2::{Digest, Sha256};
    root.join("sign-in").join(hex::encode(Sha256::digest(
        [
            b"zenith-relay/webview-account/v1\0".as_slice(),
            account_id.as_bytes(),
        ]
        .concat(),
    )))
}

fn profiles() -> &'static Mutex<std::collections::HashMap<String, std::sync::Weak<AtomicBool>>> {
    static PROFILES: LazyLock<
        Mutex<std::collections::HashMap<String, std::sync::Weak<AtomicBool>>>,
    > = LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));
    &PROFILES
}

impl PrivateProfile {
    pub(super) fn for_account(root: &Path, account_id: &str, saved: bool) -> io::Result<Self> {
        for directory in [root, &root.join("sign-in")] {
            crate::files::ensure_real_directory(directory)
                .map_err(|_| io::Error::other("account sign-in directory unavailable"))?;
        }
        let path = account_path(root, account_id);
        let lease = if saved {
            crate::files::ensure_real_directory(&path)
                .map_err(|_| io::Error::other("account sign-in profile unavailable"))?;
            None
        } else {
            // Never adopt an existing directory as a disposable draft.
            fs::create_dir(&path)?;
            let file = fs::File::create_new(path.join(DRAFT))?;
            file.try_lock()?;
            Some(file)
        };
        let retained = Arc::new(AtomicBool::new(saved));
        if !saved {
            let mut profiles = zenith_relay_core::poison::mutex(profiles());
            profiles.retain(|_, profile| profile.strong_count() > 0);
            profiles.insert(account_id.to_string(), Arc::downgrade(&retained));
        }
        Ok(Self {
            path,
            retained,
            lease,
        })
    }

    /// A completed draft now belongs to the local account. A canceled draft
    /// remains disposable and cannot attach to a different account.
    pub(in crate::local_pool::commands::oauth) fn retain(account_id: &str) {
        if let Some(keep) = zenith_relay_core::poison::mutex(profiles())
            .remove(account_id)
            .and_then(|profile| profile.upgrade())
        {
            keep.store(true, Ordering::Release);
        }
    }

    pub(super) fn create(temp: &Path) -> io::Result<Self> {
        let root = temp.join("sign-in");
        for directory in [temp, &root] {
            crate::files::ensure_real_directory(directory)
                .map_err(|_| io::Error::other("private sign-in directory unavailable"))?;
        }
        let path = root.join(uuid::Uuid::new_v4().simple().to_string());
        // Fail rather than attach to an existing profile, even on a collision.
        fs::create_dir(&path)?;
        let lease = fs::File::create_new(path.join(LEASE))?;
        lease.try_lock()?;
        Ok(Self {
            path,
            retained: Arc::new(AtomicBool::new(false)),
            lease: Some(lease),
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn attach(self, window: &tauri::WebviewWindow) {
        let profile = Mutex::new(Some(self));
        window.on_window_event(move |event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                zenith_relay_core::poison::mutex(&profile).take();
            }
        });
    }
}

impl Drop for PrivateProfile {
    fn drop(&mut self) {
        if self.retained.load(Ordering::Acquire) {
            if self.lease.is_some() {
                let _ = fs::remove_file(self.path.join(DRAFT));
            }
            return;
        }
        let path = self.path.clone();
        let lease = self.lease.take();
        // Chromium processes may still write caches during shutdown.
        // Keep cleanup bounded and off the UI thread, without unsafe native FFI.
        tauri::async_runtime::spawn_blocking(move || {
            let _lease = lease;
            let deadline = Instant::now() + Duration::from_secs(30);
            while webview_uses_profile(&path).unwrap_or(true) {
                if Instant::now() >= deadline {
                    return;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            for attempt in 0..8 {
                match fs::remove_dir_all(&path) {
                    Ok(()) => return,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => return,
                    Err(_) if attempt < 7 => {
                        std::thread::sleep(Duration::from_millis(50 << attempt));
                    }
                    Err(_) => return,
                }
            }
        });
    }
}

/// A staged-only browser profile makes account deletion reversible until the
/// inventory/commit transaction succeeds. It is never part of an export.
#[derive(Clone)]
pub(crate) struct ArchivedSignInProfile {
    active: PathBuf,
    archived: PathBuf,
}

impl ArchivedSignInProfile {
    pub(crate) fn archive(root: &Path, account_id: &str) -> io::Result<Option<Self>> {
        let active = account_path(root, account_id);
        let Some(metadata) = crate::files::symlink_metadata_if_present(&active)? else {
            return Ok(None);
        };
        if !crate::files::is_real_directory(&metadata) {
            return Err(io::Error::other(
                "account sign-in profile is not a directory",
            ));
        }
        let archive_root = root.join("sign-in-retired");
        crate::files::ensure_real_directory(&archive_root)
            .map_err(|_| io::Error::other("sign-in retirement directory unavailable"))?;
        let archived = archive_root.join(uuid::Uuid::new_v4().simple().to_string());
        fs::rename(&active, &archived)?;
        Ok(Some(Self { active, archived }))
    }

    pub(crate) fn restore(&self) -> io::Result<()> {
        fs::rename(&self.archived, &self.active)
    }

    pub(crate) async fn commit(self) -> io::Result<()> {
        tokio::task::spawn_blocking(move || {
            for attempt in 0..8 {
                match fs::remove_dir_all(&self.archived) {
                    Ok(()) => return Ok(()),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                    Err(_) if attempt < 7 => {
                        std::thread::sleep(Duration::from_millis(50 << attempt))
                    }
                    Err(error) => return Err(error),
                }
            }
            unreachable!("bounded sign-in cleanup returns")
        })
        .await
        .map_err(|_| io::Error::other("sign-in cleanup worker unavailable"))?
    }
}

fn webview_uses_profile(path: &Path) -> Result<bool, sysinfo::Error> {
    let mut system = System::new()?;
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let webviews = system
        .processes()
        .iter()
        .filter_map(|(pid, process)| {
            process
                .name()
                .to_str()
                .is_some_and(|name| name.eq_ignore_ascii_case("msedgewebview2.exe"))
                .then_some(*pid)
        })
        .collect::<Vec<_>>();
    if webviews.is_empty() {
        return Ok(false);
    }
    // Read only WebView2 command lines, only during this owned profile's cleanup.
    // No arguments or process metadata leave this function or enter diagnostics.
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&webviews),
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );
    Ok(webviews
        .into_iter()
        .filter_map(|pid| system.process(pid))
        .any(|process| {
            process
                .cmd()
                .iter()
                .any(|argument| uses_profile(&argument.to_string_lossy(), path))
        }))
}

fn uses_profile(argument: &str, profile: &Path) -> bool {
    let Some(value) = argument.strip_prefix("--user-data-dir=") else {
        return false;
    };
    let value = value.trim_matches('"').replace('/', "\\").to_lowercase();
    let profile = profile.to_string_lossy().replace('/', "\\").to_lowercase();
    value == profile
        || value
            .strip_prefix(&profile)
            .is_some_and(|tail| tail.starts_with('\\'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_matching_is_limited_to_the_owned_profile_directory() {
        let profile = Path::new(r"C:\cache\sign-in-sessions\synthetic");
        assert!(uses_profile(
            r"--user-data-dir=C:\cache\sign-in-sessions\synthetic",
            profile
        ));
        assert!(uses_profile(
            r#"--user-data-dir="c:/CACHE/sign-in-sessions/synthetic/EBWebView""#,
            profile
        ));
        for argument in [
            r"--user-data-dir=C:\cache\sign-in-sessions\synthetic-other",
            r"--user-data-dir=C:\saved-accounts",
            r"--other=C:\cache\sign-in-sessions\synthetic",
        ] {
            assert!(!uses_profile(argument, profile));
        }
    }

    #[tokio::test]
    async fn restart_only_removes_marked_abandoned_attempts() {
        let root = crate::files::test_temp_root("sign-in-recovery");
        let live = PrivateProfile::create(&root).unwrap();
        let abandoned = PrivateProfile::create(&root).unwrap();
        let old_path = abandoned.path.clone();
        abandoned.retained.store(true, Ordering::Release);
        drop(abandoned);
        let unmarked = root
            .join("sign-in")
            .join(uuid::Uuid::new_v4().simple().to_string());
        fs::create_dir(&unmarked).unwrap();
        recover_abandoned(&root);
        assert!(!old_path.exists());
        assert!(live.path().is_dir() && unmarked.is_dir());
        let path = live.path.clone();
        drop(live);
        wait_for_cleanup(&path).await;
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn restart_keeps_committed_drafts_and_profiles_in_use() {
        let root = crate::files::test_temp_root("draft-recovery");
        let live = PrivateProfile::for_account(&root, "active", false).unwrap();
        let saved = PrivateProfile::for_account(&root, "saved", true).unwrap();
        let lost = account_path(&root, "uncommitted");
        let unmarked = account_path(&root, "unknown");
        fs::create_dir(&lost).unwrap();
        fs::create_dir(&unmarked).unwrap();
        for path in [saved.path(), &lost] {
            fs::File::create_new(path.join(DRAFT)).unwrap();
        }
        recover_drafts(&root, std::iter::once("saved"));
        assert!(!lost.exists());
        assert!(live.path().exists() && saved.path().exists() && unmarked.exists());
        let active = live.path.clone();
        drop(live);
        wait_for_cleanup(&active).await;
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn openings_never_share_storage_and_cleanup_preserves_other_profiles() {
        let root = crate::files::test_temp_root("private-sign-in");
        let saved = root.join("saved-account.json");
        fs::write(&saved, "synthetic saved account").unwrap();
        let first = PrivateProfile::create(&root).unwrap();
        let second = PrivateProfile::create(&root).unwrap();
        assert_ne!(first.path(), second.path());
        assert_eq!(first.path().parent().unwrap(), root.join("sign-in"));
        fs::write(first.path().join("synthetic-cookie"), "first opening").unwrap();
        assert!(!second.path().join("synthetic-cookie").exists());
        let first_path = first.path().to_path_buf();
        drop(first);
        wait_for_cleanup(&first_path).await;
        assert!(second.path().is_dir());
        assert_eq!(
            fs::read_to_string(&saved).unwrap(),
            "synthetic saved account"
        );
        let second_path = second.path().to_path_buf();
        drop(second);
        wait_for_cleanup(&second_path).await;
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn account_drafts_stay_separate_and_only_a_completed_draft_is_retained() {
        let root = crate::files::test_temp_root("account-sign-in-profiles");
        let first = PrivateProfile::for_account(&root, "synthetic-first", false).unwrap();
        let second = PrivateProfile::for_account(&root, "synthetic-second", true).unwrap();
        assert_ne!(first.path(), second.path());
        let original_path = first.path().to_path_buf();
        fs::write(original_path.join("synthetic-cookie"), "draft").unwrap();
        drop(first);
        wait_for_cleanup(&original_path).await;
        assert!(second.path().is_dir());

        let resumed = PrivateProfile::for_account(&root, "synthetic-first", false).unwrap();
        assert_eq!(resumed.path(), original_path);
        assert!(!resumed.path().join("synthetic-cookie").exists());
        PrivateProfile::retain("synthetic-first");
        drop(resumed);
        assert!(original_path.is_dir());

        let archived = ArchivedSignInProfile::archive(&root, "synthetic-first")
            .unwrap()
            .unwrap();
        assert!(!original_path.exists());
        archived.restore().unwrap();
        assert!(original_path.is_dir());
        assert!(PrivateProfile::for_account(&root, "synthetic-first", false).is_err());
        let resumed = PrivateProfile::for_account(&root, "synthetic-first", true).unwrap();
        assert_eq!(resumed.path(), original_path);
        drop(resumed);
        assert!(original_path.is_dir());
        assert!(!original_path.join(DRAFT).exists());
        fs::write(second.path().join("synthetic-cookie"), "saved").unwrap();
        let second_path = second.path().to_path_buf();
        ArchivedSignInProfile::archive(&root, "synthetic-second")
            .unwrap()
            .unwrap()
            .commit()
            .await
            .unwrap();
        wait_for_cleanup(&second_path).await;
        drop(second);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn cleanup_waits_for_webview_file_handles_to_release() {
        let root = crate::files::test_temp_root("private-sign-in-lock");
        let profile = PrivateProfile::create(&root).unwrap();
        let path = profile.path().to_path_buf();
        let locked_path = path.join("synthetic-browser-lock");
        use std::os::windows::fs::OpenOptionsExt;
        let locked = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(locked_path)
            .unwrap();
        drop(profile);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(path.exists());
        drop(locked);
        wait_for_cleanup(&path).await;
        fs::remove_dir_all(root).unwrap();
    }

    async fn wait_for_cleanup(path: &Path) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while path.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
}

#[cfg(test)]
mod native_test;
