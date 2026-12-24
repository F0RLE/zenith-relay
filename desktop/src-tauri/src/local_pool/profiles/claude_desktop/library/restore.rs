use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Intent {
    Detach,
    RestoreSelection,
}

pub(in super::super) struct RestorePlan {
    recovery: PathBuf,
    record: Vec<u8>,
    client: Option<ClientChange>,
}

struct ClientChange {
    meta_path: PathBuf,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
    selected: Option<(PathBuf, String)>,
    profile_path: PathBuf,
    profile: Option<Vec<u8>>,
    preserve: bool,
}

impl RestorePlan {
    pub(in super::super) fn changes_client(&self) -> bool {
        self.client
            .as_ref()
            .is_some_and(|client| client.after.is_some())
    }

    fn check_record(&self) -> Result<()> {
        if read(&self.recovery)?.as_ref() != Some(&self.record) {
            return Err(changed());
        }
        if let Some((path, expected)) = self.client.as_ref().and_then(|c| c.selected.as_ref())
            && read(path)?.is_none_or(|bytes| hash(&bytes) != *expected)
        {
            return Err(changed());
        }
        Ok(())
    }

    pub(in super::super) fn apply(self) -> Result<()> {
        let root = self.recovery.parent().ok_or_else(invalid)?;
        FileBatch::run(root, |batch| self.restore(batch))
    }

    fn restore(&self, batch: &mut FileBatch) -> Result<()> {
        self.check_record()?;
        if let Some(client) = &self.client {
            if read(&client.meta_path)? != client.before
                || read(&client.profile_path)? != client.profile
            {
                return Err(changed());
            }
            if let Some(after) = &client.after {
                batch.write(
                    &client.meta_path,
                    config_file::MAX_BYTES,
                    client.before.as_deref(),
                    Some(after),
                )?;
                self.check_record()?;
                if read(&client.meta_path)?.as_ref() != Some(after)
                    || read(&client.profile_path)? != client.profile
                {
                    return Err(changed());
                }
            }
            if !client.preserve {
                batch.write(
                    &client.profile_path,
                    config_file::MAX_BYTES,
                    client.profile.as_deref(),
                    None,
                )?;
            }
        }
        self.check_record()?;
        batch.write(
            &self.recovery,
            config_file::MAX_BYTES,
            Some(&self.record),
            None,
        )
    }
}

fn prepare(library: &Path, recovery_path: &Path, intent: Intent) -> Result<Option<RestorePlan>> {
    let Some(bytes) = read(recovery_path)? else {
        return Ok(None);
    };
    let record = decode_recovery(Some(&bytes), library)?.ok_or_else(invalid)?;
    let mut plan = RestorePlan {
        recovery: recovery_path.to_owned(),
        record: bytes,
        client: None,
    };
    if record.pending && intent == Intent::Detach {
        return Ok(Some(plan));
    }
    let meta_path = library.join("_meta.json");
    let before = read(&meta_path)?;
    let meta = metadata(before.as_deref())?;
    let explicit = intent == Intent::RestoreSelection;
    let selected = if explicit && let Some(id) = &record.previous_applied_id {
        let path = library.join(format!("{id}.json"));
        let Some(bytes) = read(&path)?.filter(|_| has_entry(&meta, id)) else {
            return Err(LocalPoolError::new(
                ErrorCode::ProfileRestoreBlocked,
                "The saved Claude Desktop profile is missing. Restore it in Claude Desktop and retry.",
            ));
        };
        if !parse(&bytes)?.is_object() {
            return Err(invalid_config());
        }
        Some((path, hash(&bytes)))
    } else {
        None
    };
    let profile_path = library.join(format!("{PROFILE_ID}.json"));
    let profile = read(&profile_path)?;
    let preserve = record.pending || preserve_restored_profile(&record, &meta, profile.as_deref());
    let unchanged =
        record.pending && meta["appliedId"].as_str() == record.previous_applied_id.as_deref();
    let after = (!unchanged)
        .then(|| restored_metadata(meta, &record, preserve, explicit))
        .transpose()?;
    plan.client = Some(ClientChange {
        meta_path,
        before,
        after,
        selected,
        profile_path,
        profile,
        preserve,
    });
    Ok(Some(plan))
}

pub(in super::super) fn prepare_restore(
    library: &Path,
    recovery_path: &Path,
) -> Result<Option<RestorePlan>> {
    prepare(library, recovery_path, Intent::RestoreSelection)
}

pub(in super::super) fn restore(library: &Path, recovery_path: &Path) -> Result<bool> {
    let Some(plan) = prepare(library, recovery_path, Intent::Detach)? else {
        return Ok(false);
    };
    plan.apply()?;
    Ok(true)
}

#[cfg(test)]
pub(super) fn check_restore(library: &Path, recovery_path: &Path) -> Result<bool> {
    Ok(prepare(library, recovery_path, Intent::Detach)?.is_some_and(|plan| plan.changes_client()))
}
