//! One commit decision for a Codex profile, its credentials and history.
//! The caller holds the profile mutex. The file lock also covers startup.
use super::super::{journal, repair};
use super::*;
use journal::{Decision, lock};
use snapshot_credentials::{AuthKeyring, NativeAuthKeyring};
use std::cell::RefCell;

mod recovery;
#[cfg(test)]
mod tests;

const CHECKPOINT: &str = "switch.enc";

pub(crate) struct ProfileSwitch<'a> {
    pub(super) home: &'a Path,
    pub(super) backups: &'a Path,
    history: Option<(PathBuf, PathBuf, String)>,
    pub(super) snapshot_store: Option<bool>,
}

impl<'a> ProfileSwitch<'a> {
    pub(crate) fn new(home: &'a Path, backups: &'a Path) -> Self {
        Self {
            home,
            backups,
            history: None,
            snapshot_store: None,
        }
    }

    pub(crate) fn with_history(mut self, transient: &Path, root: &Path, provider: &str) -> Self {
        self.history = Some((transient.to_owned(), root.to_owned(), provider.to_owned()));
        self
    }
}

#[derive(Serialize, Deserialize, PartialEq)]
enum Slot {
    File(PathBuf),
    Secret(String),
    Native(bool),
}

impl Slot {
    fn file(path: &Path) -> Result<Self> {
        let parent = path.parent().ok_or_else(profile_restore_blocked)?;
        let name = path.file_name().ok_or_else(profile_restore_blocked)?;
        Ok(Self::File(canonical_profile_dir(parent)?.join(name)))
    }

    fn changed(&self) -> LocalPoolError {
        match self {
            Self::File(path) => profile_changed_at(path),
            _ => profile_restore_blocked(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    home: PathBuf,
    snapshot_store: Option<bool>,
    history: Option<repair::PendingHistory>,
    changes: Vec<(Slot, journal::Change)>,
    decision: Decision,
}

struct Active {
    path: PathBuf,
    record: Record,
}

fn recovery_error(message: String) -> LocalPoolError {
    LocalPoolError::new(ErrorCode::RecoveryRequired, message)
}

impl Active {
    fn save(&self) -> Result<()> {
        journal::save(&self.path, &self.record).map_err(recovery_error)
    }

    fn finish(&self) -> Result<()> {
        if let Some(history) = &self.record.history {
            history
                .resolve(matches!(self.record.decision, Decision::Committed))
                .map_err(recovery_error)?;
        }
        journal::clear(&self.path).map_err(recovery_error)
    }
}

thread_local! {
    // Existing synchronous helpers all funnel writes through mutate(). Never
    // hold a RefCell borrow while calling a filesystem or keyring adapter.
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
}

struct JournalGuard;

impl Drop for JournalGuard {
    fn drop(&mut self) {
        ACTIVE.with_borrow_mut(|active| *active = None);
    }
}

fn mutate(
    slot: Slot,
    expected: Option<&[u8]>,
    next: Option<&[u8]>,
    check: impl FnOnce() -> Result<()>,
    write: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let index = ACTIVE.with_borrow_mut(|active| -> Result<_> {
        let Some(active) = active else {
            return Ok(None);
        };
        let changes = &mut active.record.changes;
        let index = match changes.iter().position(|(key, _)| *key == slot) {
            Some(index) => index,
            None => {
                changes.push((slot, journal::Change::watch(expected)));
                changes.len() - 1
            }
        };
        let (key, change) = &mut changes[index];
        if !change.prepare(expected, next) {
            return Err(key.changed());
        }
        if let Err(error) = active.save() {
            active.record.changes[index].1.acknowledge(false);
            return Err(error);
        }
        Ok(Some(index))
    })?;
    let ready = check();
    let attempted = ready.is_ok();
    let result = ready.and_then(|()| write());
    if let Some(index) = index {
        #[cfg(test)]
        journal::boundary();
        // A backend may report an error after replacing a value. Keep both
        // possible revisions until rollback checks what actually persisted.
        if attempted && result.is_err() {
            return result;
        }
        ACTIVE.with_borrow_mut(|active| {
            let active = active.as_mut().expect("active profile journal");
            active.record.changes[index].1.acknowledge(result.is_ok());
            active.save()
        })?;
    }
    result
}

pub(super) fn mutate_file(
    path: &Path,
    expected: &Option<Vec<u8>>,
    next: Option<&str>,
    write: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let check = || {
        if &read_optional_bytes(path)? != expected {
            return Err(profile_changed_at(path));
        }
        Ok(())
    };
    if ACTIVE.with_borrow(Option::is_none) {
        check()?;
        return write();
    }
    mutate(
        Slot::file(path)?,
        expected.as_deref(),
        next.map(str::as_bytes),
        check,
        write,
    )
}

/// The caller holds Codex's auth lock.
pub(super) fn replace_native_auth(
    home: &Path,
    encrypted: bool,
    expected: &Option<String>,
    updated: Option<&str>,
) -> Result<()> {
    let home = canonical_profile_dir(home)?;
    if ACTIVE.with_borrow(|active| active.as_ref().is_some_and(|a| a.record.home != home)) {
        return Err(profile_restore_blocked());
    }
    mutate(
        Slot::Native(encrypted),
        expected.as_deref().map(str::as_bytes),
        updated.map(str::as_bytes),
        || {
            if NativeAuthKeyring.load(&home, encrypted)? != *expected {
                return Err(profile_restore_blocked());
            }
            Ok(())
        },
        || NativeAuthKeyring.replace(&home, encrypted, updated),
    )
}

pub(super) struct JournalSecrets<'a, S>(&'a S);

fn replace_secret(backend: &impl SecretBackend, key: &str, value: Option<&str>) -> Result<()> {
    match value {
        Some(value) => backend.save(key, value),
        None => backend.delete(key),
    }
}

impl<S: SecretBackend> JournalSecrets<'_, S> {
    fn update(&self, key: &str, value: Option<&str>) -> Result<()> {
        let before = self.0.load(key)?;
        mutate(
            Slot::Secret(key.to_owned()),
            before.as_deref().map(str::as_bytes),
            value.map(str::as_bytes),
            || {
                if self.0.load(key)? != before {
                    return Err(profile_restore_blocked());
                }
                Ok(())
            },
            || replace_secret(self.0, key, value),
        )
    }
}

impl<S: SecretBackend> SecretBackend for JournalSecrets<'_, S> {
    fn save(&self, key: &str, value: &str) -> Result<()> {
        self.update(key, Some(value))
    }
    fn load(&self, key: &str) -> Result<Option<String>> {
        self.0.load(key)
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.update(key, None)
    }
}

pub(super) fn run<S: SecretBackend, T>(
    target: ProfileSwitch<'_>,
    secrets: &S,
    operation: impl FnOnce(&JournalSecrets<'_, S>) -> Result<T>,
) -> Result<T> {
    if ACTIVE.with_borrow(Option::is_some) {
        return Err(LocalPoolError::invalid_state("Nested profile transaction"));
    }
    fs::create_dir_all(target.home).map_err(io_error)?;
    fs::create_dir_all(target.backups).map_err(io_error)?;
    let _lock = lock(target.backups)?;
    let path = target.backups.join(CHECKPOINT);
    if crate::files::symlink_metadata_if_present(&path)
        .map_err(io_error)?
        .is_some()
    {
        return Err(recovery_error("unfinished profile recovery".into()));
    }
    let home = canonical_profile_dir(target.home)?;
    let mut changes = Vec::new();
    for name in [CONFIG_FILE, AUTH_FILE] {
        let file = home.join(name);
        let before = read_optional_bytes(&file)?;
        changes.push((Slot::File(file), journal::Change::watch(before.as_deref())));
    }
    let history = match target.history {
        Some((transient, root, provider)) => {
            repair::PendingHistory::stage(&transient, &root, &home, &provider)
                .map_err(recovery_error)?
        }
        None => None,
    };
    let active = Active {
        path,
        record: Record {
            home,
            snapshot_store: target.snapshot_store,
            history,
            changes,
            decision: Decision::Pending,
        },
    };
    if let Err(error) = active.save() {
        return Err(with_rollback(error, active.finish()));
    }
    ACTIVE.with_borrow_mut(|current| *current = Some(active));
    let _guard = JournalGuard;
    let result = operation(&JournalSecrets(secrets));
    let mut active = ACTIVE
        .with_borrow_mut(Option::take)
        .expect("profile journal");
    let result = result.and_then(|value| {
        active.commit(secrets)?;
        Ok(value)
    });
    match result {
        Ok(value) => {
            // Once committed, a cleanup failure is not a reason to undo the
            // operation or tell the caller to reapply a successful change.
            let _ = active.finish();
            Ok(value)
        }
        Err(error) => {
            active.record.decision = Decision::Pending;
            Err(with_rollback(error, active.rollback(secrets)))
        }
    }
}

pub(in crate::local_pool) use recovery::recover_interrupted;
