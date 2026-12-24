//! File-only profiles have their own recovery roots and decide which native
//! fields to change. This layer only rolls back exact, authenticated writes.
use super::{Change, Decision, clear, files, load, lock, save};
use crate::local_pool::error::{ErrorCode, LocalPoolError, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

const NAME: &str = "changes.enc";

fn unavailable(message: String) -> LocalPoolError {
    LocalPoolError::new(ErrorCode::RecoveryRequired, message)
}

fn conflict() -> LocalPoolError {
    LocalPoolError::new(
        ErrorCode::Conflict,
        "Application profile changed during the operation",
    )
}

fn replace(path: &Path, value: Option<&[u8]>) -> Result<()> {
    match value {
        Some(bytes) => files::atomic_write_bytes(path, bytes).map_err(LocalPoolError::io),
        None => files::remove_regular_file(path)
            .map_err(|_| LocalPoolError::io("Could not remove application profile file")),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    file: PathBuf,
    limit: u64,
    change: Change,
}

fn identity(path: &Path) -> Result<PathBuf> {
    let directory = path.parent().ok_or_else(conflict)?;
    Ok(fs::canonicalize(directory)
        .map_err(LocalPoolError::io)?
        .join(path.file_name().ok_or_else(conflict)?))
}

impl Edit {
    fn read(&self) -> Result<Option<Vec<u8>>> {
        if identity(&self.file)? != self.file {
            return Err(conflict());
        }
        files::read_optional_regular_file_bounded(&self.file, self.limit)
            .map_err(LocalPoolError::io)
    }

    fn undo(&self, restore: bool) -> Result<()> {
        let original = self.change.original().map_err(unavailable)?;
        let expected = original.as_ref().map(|bytes| bytes.as_slice());
        let current = self.read()?;
        if current.as_deref() == expected {
            return Ok(());
        }
        if !self.change.matches(current.as_deref()) {
            return Err(conflict());
        }
        if restore {
            replace(&self.file, expected)?;
        }
        Ok(())
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    edits: Vec<Edit>,
    decision: Decision,
}

pub(in crate::local_pool::profiles) struct FileBatch {
    checkpoint: PathBuf,
    record: Record,
}

impl FileBatch {
    pub(in crate::local_pool::profiles) fn run<T>(
        root: &Path,
        operation: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        fs::create_dir_all(root).map_err(LocalPoolError::io)?;
        let _guard = lock(root)?;
        let checkpoint = root.join(NAME);
        if files::symlink_metadata_if_present(&checkpoint)
            .map_err(LocalPoolError::io)?
            .is_some()
        {
            return Err(unavailable("Unfinished profile recovery".into()));
        }
        let mut batch = Self {
            checkpoint,
            record: Record::default(),
        };
        let result = operation(&mut batch).and_then(|value| {
            for edit in &batch.record.edits {
                if !edit.change.verified(edit.read()?.as_deref()) {
                    return Err(conflict());
                }
            }
            if !batch.record.edits.is_empty() {
                batch.record.decision = Decision::Committed;
                save(&batch.checkpoint, &batch.record).map_err(unavailable)?;
            }
            Ok(value)
        });
        match result {
            Ok(value) => {
                let _ = clear(&batch.checkpoint);
                Ok(value)
            }
            Err(error) => {
                batch.record.decision = Decision::Pending;
                batch.rollback()?;
                Err(error)
            }
        }
    }

    pub(in crate::local_pool::profiles) fn write(
        &mut self,
        path: &Path,
        limit: u64,
        before: Option<&[u8]>,
        after: Option<&[u8]>,
    ) -> Result<()> {
        if after.is_some_and(|bytes| bytes.len() as u64 > limit) {
            return Err(LocalPoolError::invalid_state(
                "Profile file exceeds its size limit",
            ));
        }
        if before.is_none() && after.is_none() {
            return match files::symlink_metadata_if_present(path).map_err(LocalPoolError::io)? {
                None => Ok(()),
                Some(_) => Err(conflict()),
            };
        }
        if before.is_none() {
            fs::create_dir_all(path.parent().ok_or_else(conflict)?).map_err(LocalPoolError::io)?;
        }
        let mut edit = Edit {
            file: identity(path)?,
            limit,
            change: Change::watch(before),
        };
        let current = edit.read()?;
        if !edit.change.prepare(current.as_deref(), after)
            || self.record.edits.iter().any(|old| old.file == edit.file)
        {
            return Err(conflict());
        }
        if before == after {
            return Ok(());
        }
        let index = self.record.edits.len();
        self.record.edits.push(edit);
        save(&self.checkpoint, &self.record).map_err(unavailable)?;
        let edit = &mut self.record.edits[index];
        if identity(path)? != edit.file || edit.read()?.as_deref() != before {
            edit.change.acknowledge(false);
            return Err(conflict());
        }
        replace(&edit.file, after)?;
        #[cfg(test)]
        super::boundary();
        edit.change.acknowledge(true);
        save(&self.checkpoint, &self.record).map_err(unavailable)
    }

    fn archive(&self) -> Result<()> {
        self.record
            .decision
            .archive(&self.checkpoint, "profile", &self.record)
            .map_err(unavailable)
    }

    fn rollback(&mut self) -> Result<()> {
        let undo = || -> Result<()> {
            for restore in [false, true] {
                for edit in self.record.edits.iter().rev() {
                    edit.undo(restore)?;
                }
            }
            Ok(())
        };
        match undo() {
            Ok(()) => clear(&self.checkpoint).map_err(unavailable),
            Err(error) if error.code == ErrorCode::Conflict => {
                self.record.decision = Decision::conflict();
                save(&self.checkpoint, &self.record).map_err(unavailable)?;
                self.archive()?;
                Err(error)
            }
            Err(error) => Err(error),
        }
    }

    pub(in crate::local_pool::profiles) fn recover(root: &Path) -> Result<()> {
        let checkpoint = root.join(NAME);
        if files::symlink_metadata_if_present(&checkpoint)
            .map_err(LocalPoolError::io)?
            .is_none()
        {
            return Ok(());
        }
        let _guard = lock(root)?;
        let Some(record) = load::<Record>(&checkpoint).map_err(unavailable)? else {
            return Ok(());
        };
        let mut batch = Self { checkpoint, record };
        let result = match batch.record.decision {
            Decision::Committed => return clear(&batch.checkpoint).map_err(unavailable),
            Decision::Conflict(_) => batch.archive().and_then(|()| Err(conflict())),
            Decision::Pending => batch.rollback(),
        };
        if let Err(error) = result {
            if error.code != ErrorCode::Conflict {
                return Err(error);
            }
            crate::diagnostics::record_error(
                "startup-recovery",
                Some("profile_recovery_conflict"),
                "An external edit was preserved together with its recovery checkpoint.",
                &[],
            );
        }
        Ok(())
    }
}
