//! Private, location-bound checkpoints. The owning client decides which
//! fields may be undone; a checkpoint never authorizes restoring a directory.
use crate::{files, local_pool::store::secret_store};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
use zenith_relay_vault_envelope::{Envelope, OVERHEAD};
use zeroize::{Zeroize, Zeroizing};

mod file_batch;
pub(super) use file_batch::FileBatch;
#[cfg(test)]
pub(super) mod interruption;

// OpenCode can have two distinct 16 MiB files at restore (client and
// snapshot). Both before-images must fit after base64 and envelope framing.
const LIMIT: usize = 48 * 1024 * 1024;
const INVALID: &str = "profile recovery checkpoint is invalid or unavailable";

pub(super) fn lock(root: &Path) -> crate::local_pool::error::Result<fs::File> {
    use crate::local_pool::error::{ErrorCode, LocalPoolError};
    let path = root.join("switch.lock");
    if !files::is_real_directory(&fs::symlink_metadata(root).map_err(LocalPoolError::io)?)
        || files::symlink_metadata_if_present(&path)
            .map_err(LocalPoolError::io)?
            .is_some_and(|meta| !meta.is_file() || files::is_link_or_reparse_point(&meta))
    {
        return Err(LocalPoolError::new(ErrorCode::RecoveryRequired, INVALID));
    }
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .read(true)
        .open(path)
        .map_err(LocalPoolError::io)?;
    file.try_lock().map_err(|_| {
        LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            "profile operation already running",
        )
    })?;
    Ok(file)
}

#[cfg(test)]
thread_local! {
    static INTERRUPT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn boundary() {
    match INTERRUPT.get() {
        0 => {}
        1 => std::process::exit(86), // test subprocess, deliberately skip all destructors
        n => INTERRUPT.set(n - 1),
    }
}

// Persist the decision before moving a conflict aside. If startup itself
// stops, finish the same archive instead of reconsidering the newer login.
#[derive(Default, Serialize, Deserialize)]
pub(super) enum Decision {
    #[default]
    Pending,
    Committed,
    Conflict([u8; 16]),
}

impl Decision {
    pub(super) fn conflict() -> Self {
        Self::Conflict(uuid::Uuid::new_v4().into_bytes())
    }

    pub(super) fn archive(
        &self,
        path: &Path,
        prefix: &str,
        record: &impl Serialize,
    ) -> Result<(), String> {
        let Self::Conflict(id) = self else {
            return Err(INVALID.into());
        };
        let id = uuid::Uuid::from_bytes(*id).simple();
        let archive = path.with_file_name(format!("{prefix}-conflict-{id}.enc"));
        save(&archive, record)?;
        clear(path)
    }
}

// Persist one protected before-image. Hashes distinguish absence from an
// empty value and let a second write supersede the first without copying it.
#[derive(Serialize, Deserialize, PartialEq)]
enum Revision {
    Missing,
    Present([u8; 32]),
}

impl Revision {
    fn of(value: Option<&[u8]>) -> Self {
        value.map_or(Self::Missing, |v| Self::Present(Sha256::digest(v).into()))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    original: Option<String>,
    confirmed: Revision,
    pending: Option<Revision>,
}

impl Drop for Change {
    fn drop(&mut self) {
        self.original.zeroize();
    }
}

impl Change {
    pub(super) fn watch(value: Option<&[u8]>) -> Self {
        Self {
            original: value.map(|bytes| STANDARD.encode(bytes)),
            confirmed: Revision::of(value),
            pending: None,
        }
    }

    pub(super) fn prepare(&mut self, observed: Option<&[u8]>, next: Option<&[u8]>) -> bool {
        if self.pending.is_some() || self.confirmed != Revision::of(observed) {
            return false;
        }
        self.pending = Some(Revision::of(next));
        true
    }

    pub(super) fn acknowledge(&mut self, written: bool) {
        if let Some(next) = self.pending.take()
            && written
        {
            self.confirmed = next;
        }
    }

    pub(super) fn matches(&self, live: Option<&[u8]>) -> bool {
        let revision = Revision::of(live);
        self.confirmed == revision || self.pending.as_ref() == Some(&revision)
    }

    pub(super) fn verified(&self, live: Option<&[u8]>) -> bool {
        self.pending.is_none() && self.matches(live)
    }

    pub(super) fn original(&self) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        self.original
            .as_ref()
            .map(|v| STANDARD.decode(v).map(Zeroizing::new))
            .transpose()
            .map_err(|_| INVALID.to_owned())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry<T> {
    version: u8,
    location: [u8; 32],
    data: T,
}

fn location(path: &Path) -> Result<[u8; 32], String> {
    let parent = path.parent().ok_or(INVALID)?;
    if !files::is_real_directory(&fs::symlink_metadata(parent).map_err(|_| INVALID)?) {
        return Err(INVALID.into());
    }
    let absolute = fs::canonicalize(parent)
        .map_err(|_| INVALID)?
        .join(path.file_name().ok_or(INVALID)?);
    Ok(Sha256::digest(absolute.as_os_str().as_encoded_bytes()).into())
}

pub(super) fn save(path: &Path, data: &impl Serialize) -> Result<(), String> {
    let entry = Entry {
        version: 1,
        location: location(path)?,
        data,
    };
    let bytes = Zeroizing::new(
        zenith_relay_core::bounded_json::to_string_with_limit(&entry, LIMIT, false)
            .map_err(|_| "profile recovery checkpoint exceeds its size limit")?,
    );
    let key = Zeroizing::new(secret_store::profile_journal_key(true).map_err(|_| INVALID)?);
    let sealed = Envelope::Desktop
        .seal(&key, bytes.as_bytes())
        .map_err(|_| INVALID)?;
    files::atomic_write_bytes(path, &sealed).map_err(|_| INVALID.to_owned())?;
    #[cfg(test)]
    boundary();
    Ok(())
}

pub(super) fn load<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    let Some(bytes) = files::read_optional_regular_file_bounded(path, (LIMIT + OVERHEAD) as u64)
        .map_err(|_| INVALID)?
    else {
        return Ok(None);
    };
    let key = Zeroizing::new(secret_store::profile_journal_key(false).map_err(|_| INVALID)?);
    let plain = Envelope::Desktop.open(&key, &bytes).map_err(|_| INVALID)?;
    let entry = zenith_relay_core::bounded_json::from_slice_with_limit::<Entry<T>, LIMIT>(&plain)
        .map_err(|_| INVALID)?;
    if entry.version != 1 || entry.location != location(path)? {
        return Err(INVALID.into());
    }
    Ok(Some(entry.data))
}

pub(super) fn clear(path: &Path) -> Result<(), String> {
    files::remove_regular_file(path).map_err(|_| INVALID.to_owned())
}
