use super::*;
use snapshot_credentials::{NATIVE_AUTH_REF, RestoreSecrets};

impl Slot {
    fn read(&self, home: &Path, secrets: &impl SecretBackend) -> Result<Option<Vec<u8>>> {
        match self {
            Self::File(path) => {
                if Self::file(path)? != *self {
                    return Err(self.changed());
                }
                read_optional_bytes(path)
            }
            Self::Secret(key) => Ok(secrets.load(key)?.map(String::into_bytes)),
            Self::Native(encrypted) => Ok(NativeAuthKeyring
                .load(home, *encrypted)?
                .map(String::into_bytes)),
        }
    }

    fn restore(
        &self,
        home: &Path,
        secrets: &impl SecretBackend,
        original: Option<&[u8]>,
    ) -> Result<()> {
        let text = || {
            original
                .map(std::str::from_utf8)
                .transpose()
                .map_err(|_| profile_restore_blocked())
        };
        match self {
            Self::File(path) => match original {
                Some(bytes) => {
                    crate::files::atomic_write_bytes(path, bytes).map_err(recovery_error)
                }
                None => crate::files::remove_regular_file(path).map_err(|_| self.changed()),
            },
            Self::Secret(key) => replace_secret(secrets, key, text()?),
            Self::Native(encrypted) => NativeAuthKeyring.replace(home, *encrypted, text()?),
        }
    }
}

impl Active {
    fn lock_native(&self) -> Result<Option<fs::File>> {
        let record = &self.record;
        if canonical_profile_dir(&record.home)? != record.home {
            return Err(profile_restore_blocked());
        }
        // A snapshot restore already holds auth.lock and routes its synthetic
        // reference through RestoreSecrets. Ordinary switches release the
        // native lock after each update and need it again for rollback.
        record
            .changes
            .iter()
            .any(|(slot, _)| matches!(slot, Slot::Native(_)))
            .then(|| snapshot_credentials::lock(&record.home))
            .transpose()
    }

    pub(super) fn commit(&mut self, secrets: &impl SecretBackend) -> Result<()> {
        let _auth_lock = self.lock_native()?;
        for (slot, change) in &self.record.changes {
            if !change.verified(slot.read(&self.record.home, secrets)?.as_deref()) {
                return Err(slot.changed());
            }
        }
        self.record.decision = Decision::Committed;
        self.save()
    }

    fn undo(&self, secrets: &impl SecretBackend) -> Result<()> {
        let record = &self.record;
        let _auth_lock = self.lock_native()?;
        let check = |slot: &Slot, change: &journal::Change, restore| -> Result<()> {
            let original = change.original().map_err(recovery_error)?;
            let before = original.as_ref().map(|v| v.as_slice());
            let current = slot.read(&record.home, secrets)?;
            if current.as_deref() == before {
                return Ok(()); // already undone, including after a second crash
            }
            if !change.matches(current.as_deref()) {
                return Err(slot.changed());
            }
            if restore {
                slot.restore(&record.home, secrets, before)?;
            }
            Ok(())
        };
        // Preflight every source before touching a credential. Repeat the
        // comparison before each write, restoring secrets before references.
        for (slot, change) in &record.changes {
            check(slot, change, false)?;
        }
        for files in [false, true] {
            for (slot, change) in record.changes.iter().rev() {
                if matches!(slot, Slot::File(_)) == files {
                    check(slot, change, true)?;
                }
            }
        }
        Ok(())
    }

    fn archive(&self) -> Result<()> {
        if let Some(history) = &self.record.history {
            history.suspend().map_err(recovery_error)?;
        }
        self.record
            .decision
            .archive(&self.path, "switch", &self.record)
            .map_err(recovery_error)
    }

    pub(super) fn rollback(mut self, secrets: &impl SecretBackend) -> Result<()> {
        match self.undo(secrets) {
            Ok(()) => self.finish(),
            Err(error) if error.code == ErrorCode::ProfileRestoreBlocked => {
                // Keep both sides. Never automatically replay this operation if
                // a later sign-in happens to match an old fingerprint again.
                self.record.decision = Decision::conflict();
                self.save()?;
                self.archive()?;
                Err(error)
            }
            Err(error) => Err(error),
        }
    }
}

pub(super) fn recover_with(root: &Path, secrets: &impl SecretBackend) -> Result<()> {
    let path = root.join(CHECKPOINT);
    let Some(record) = journal::load::<Record>(&path).map_err(recovery_error)? else {
        return Ok(());
    };
    let active = Active { path, record };
    match active.record.decision {
        Decision::Committed => return active.finish(),
        Decision::Conflict(_) => {
            active.archive()?;
            return Err(profile_restore_blocked());
        }
        Decision::Pending => {}
    }
    if active
        .record
        .changes
        .iter()
        .any(|(slot, _)| matches!(slot, Slot::Secret(key) if key == NATIVE_AUTH_REF))
    {
        let home = active.record.home.clone();
        let encrypted = active
            .record
            .snapshot_store
            .ok_or_else(profile_restore_blocked)?;
        let _lock = snapshot_credentials::lock(&home)?;
        active.rollback(&RestoreSecrets {
            home: &home,
            encrypted,
            secrets,
            keyring: &NativeAuthKeyring,
        })
    } else {
        active.rollback(secrets)
    }
}

pub(in crate::local_pool) fn recover_interrupted(root: &Path, history: &Path) -> Result<()> {
    let _guard = lock_codex_profile();
    let _lock = root.is_dir().then(|| lock(root)).transpose()?;
    if let Err(error) = recover_with(root, &OsSecretBackend) {
        if error.code != ErrorCode::ProfileRestoreBlocked
            || root.join(CHECKPOINT).try_exists().map_err(io_error)?
        {
            return Err(error);
        }
        crate::diagnostics::record_error(
            "startup-recovery",
            Some("profile_recovery_conflict"),
            "The profile was changed outside Relay. The original checkpoint was retained.",
            &[],
        );
    }
    repair::recover_interrupted(history).map_err(recovery_error)
}
