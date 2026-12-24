use super::super::journal;
use super::*;
use crate::files;
use serde::Serialize;

const CHECKPOINT: &str = "progress.enc";

// The authenticated digest covers both the original values and the intended
// provider. Never obtain a recovery path from an unauthenticated manifest.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Progress {
    manifest: [u8; 32],
    confirmed: usize,
    pending: bool,
    complete: bool,
    #[serde(default)]
    suspended: bool,
}

impl Progress {
    pub(super) fn start(manifest: &RepairManifest) -> Result<Self, String> {
        let bytes = serde_json::to_vec(manifest)
            .map_err(|_| "cannot fingerprint history backup".to_owned())?;
        Ok(Self {
            manifest: Sha256::digest(bytes).into(),
            confirmed: 0,
            pending: false,
            complete: false,
            suspended: false,
        })
    }

    pub(super) fn checkpoint(
        &mut self,
        directory: &Path,
        confirmed: usize,
        pending: bool,
    ) -> Result<(), String> {
        self.confirmed = confirmed;
        self.pending = pending;
        self.complete = false;
        journal::save(&directory.join(CHECKPOINT), self)
    }

    pub(super) fn complete(&mut self, directory: &Path) -> Result<(), String> {
        let path = directory.join(CHECKPOINT);
        self.complete = true;
        journal::save(&path, self)?;
        // If cleanup itself is interrupted, the decision above is final.
        let _ = journal::clear(&path);
        Ok(())
    }
}

pub(super) fn preserve(directory: &Path) -> bool {
    !matches!(
        files::symlink_metadata_if_present(&directory.join(CHECKPOINT)),
        Ok(None)
    )
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::local_pool::profiles) struct PendingHistory {
    root: PathBuf,
    id: String,
}

impl PendingHistory {
    pub(in crate::local_pool::profiles) fn stage(
        transient: &Path,
        root: &Path,
        home: &Path,
        target: &str,
    ) -> Result<Option<Self>, String> {
        let Some(result) = synchronize_provider(transient, root, home, target, true)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            root: fs::canonicalize(root).map_err(io_error)?,
            id: result.backup_id,
        }))
    }

    fn directory(&self) -> Result<PathBuf, String> {
        validate_id(&self.id, "history_repair_")?;
        if fs::canonicalize(&self.root).map_err(io_error)? != self.root {
            return Err("history backup root changed".into());
        }
        let directory = self.root.join(&self.id);
        if let Some(metadata) = files::symlink_metadata_if_present(&directory).map_err(io_error)?
            && !files::is_real_directory(&metadata)
        {
            return Err("history backup location changed".into());
        }
        Ok(directory)
    }

    pub(in crate::local_pool::profiles) fn suspend(&self) -> Result<(), String> {
        let path = self.directory()?.join(CHECKPOINT);
        if let Some(mut progress) = journal::load::<Progress>(&path)? {
            progress.suspended = true;
            journal::save(&path, &progress)?;
        }
        Ok(())
    }

    pub(in crate::local_pool::profiles) fn resolve(&self, commit: bool) -> Result<(), String> {
        let directory = self.directory()?;
        if resolve(&directory, &self.id, commit)? {
            let _ = discard(&self.root, &self.id);
        }
        Ok(())
    }
}

fn resolve(directory: &Path, id: &str, commit: bool) -> Result<bool, String> {
    let path = directory.join(CHECKPOINT);
    let Some(mut progress) = journal::load::<Progress>(&path)? else {
        return Ok(false);
    };
    if progress.suspended {
        return Ok(false);
    }
    if progress.complete {
        journal::clear(&path)?;
        return Ok(true);
    }
    let manifest = load_manifest(directory, id)?;
    let count = progress
        .confirmed
        .saturating_add(usize::from(progress.pending));
    if progress.manifest != Progress::start(&manifest)?.manifest || count > manifest.entries.len() {
        return Err("history recovery does not match the saved operation".into());
    }
    if !commit {
        // A crash can land on either side of replacement or SQLite commit.
        // The conditional undo handles both, even after a second crash.
        snapshot::restore_manifest(&manifest, directory, count)?;
    }
    progress.complete(directory)?;
    Ok(true)
}

pub(in crate::local_pool) fn recover_interrupted(root: &Path) -> Result<(), String> {
    let Some(metadata) = files::symlink_metadata_if_present(root).map_err(io_error)? else {
        return Ok(());
    };
    if !files::is_real_directory(&metadata) {
        return Err("history recovery root is not a directory".into());
    }
    for item in fs::read_dir(root).map_err(io_error)? {
        let item = item.map_err(io_error)?;
        let Some(id) = item.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if validate_id(&id, "history_repair_").is_err() {
            continue;
        }
        let directory = item.path();
        if !files::is_real_directory(&fs::symlink_metadata(&directory).map_err(io_error)?) {
            continue;
        }
        resolve(&directory, &id, false)?;
    }
    Ok(())
}
