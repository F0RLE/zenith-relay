use super::super::oauth::{OAuthClientKind, OAuthPendingSession};
use super::{
    CALLBACK_PATH, OAuthFlowError, OAuthFlowErrorCode, OAuthFlowStatus, PendingSnapshot,
    SNAPSHOT_VERSION,
};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use url::Url;
use uuid::Uuid;
use zenith_relay_core::url_has_userinfo;

const MAX_SNAPSHOT_BYTES: u64 = 64 * 1024;

pub(super) fn load_snapshots(root: &Path) -> Result<Vec<PendingSnapshot>, OAuthFlowError> {
    let directory = pending_directory(root);
    ensure_pending_directory(&directory)?;
    let mut snapshots = Vec::new();
    for directory_entry in fs::read_dir(&directory).map_err(|_| snapshot_io())? {
        let directory_entry = directory_entry.map_err(|_| snapshot_io())?;
        let name = directory_entry.file_name();
        let name = name.to_str().ok_or_else(recovery_required)?;
        if let Some(stem) = name.strip_suffix(".tmp") {
            let name = if let Some(nonce) = stem.strip_prefix(".relay-write-") {
                let uuid = Uuid::try_parse(nonce).map_err(|_| recovery_required())?;
                if uuid.simple().to_string() != nonce {
                    return Err(recovery_required());
                }
                format!(".relay-write-{}.tmp", uuid.simple())
            } else {
                let login_id = validate_login_id(stem).map_err(|_| recovery_required())?;
                if login_id != stem {
                    return Err(recovery_required());
                }
                format!("{login_id}.tmp")
            };
            remove_snapshot(&directory.join(name)).map_err(|_| recovery_required())?;
            continue;
        }
        let login_id = name.strip_suffix(".json").ok_or_else(recovery_required)?;
        let login_id = validate_login_id(login_id).map_err(|_| recovery_required())?;
        snapshots.push(read_snapshot(root, &login_id)?);
    }
    snapshots.sort_by_key(|snapshot| std::cmp::Reverse(snapshot.pending.created_at_ms()));
    Ok(snapshots)
}

pub(super) fn read_snapshot(
    root: &Path,
    login_id: &str,
) -> Result<PendingSnapshot, OAuthFlowError> {
    let login_id = validate_login_id(login_id)?;
    let path = snapshot_path(root, &login_id)?;
    let metadata = fs::symlink_metadata(&path).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            OAuthFlowError::new(
                OAuthFlowErrorCode::RecoveryRequired,
                "OAuth pending snapshot was not found",
            )
            .for_login(&login_id)
        } else {
            snapshot_io().for_login(&login_id)
        }
    })?;
    if !metadata.file_type().is_file()
        || metadata.file_type().is_symlink()
        || metadata.len() > MAX_SNAPSHOT_BYTES
    {
        return Err(recovery_required().for_login(&login_id));
    }
    let bytes = fs::read(&path).map_err(|_| snapshot_io().for_login(&login_id))?;
    let snapshot: PendingSnapshot =
        serde_json::from_slice(&bytes).map_err(|_| recovery_required().for_login(&login_id))?;
    validate_snapshot(&snapshot, &login_id)?;
    Ok(snapshot)
}

pub(super) fn validate_snapshot(
    snapshot: &PendingSnapshot,
    expected_login_id: &str,
) -> Result<(), OAuthFlowError> {
    if snapshot.version != SNAPSHOT_VERSION {
        return Err(OAuthFlowError::new(
            OAuthFlowErrorCode::UnsupportedSnapshotVersion,
            "OAuth pending snapshot version is unsupported",
        )
        .for_login(expected_login_id));
    }
    if snapshot.login_id != expected_login_id
        || (snapshot.target_account_id.is_some() && snapshot.notes_account_id.is_some())
        || snapshot.notes_account_id.as_deref().is_some_and(|id| {
            id.trim().is_empty() || id.len() > 256 || id.chars().any(char::is_control)
        })
        || snapshot.callback_secret_ref != callback_secret_ref(expected_login_id)
        || !matches!(
            snapshot.status,
            OAuthFlowStatus::Pending | OAuthFlowStatus::CallbackReceived | OAuthFlowStatus::Failed
        )
        || (snapshot.exchange_started && snapshot.status != OAuthFlowStatus::CallbackReceived)
        || snapshot.pending.created_at_ms() == 0
        || (snapshot.pending.client_kind().is_local_callback()
            && callback_port(&snapshot.pending).is_err())
    {
        return Err(recovery_required().for_login(expected_login_id));
    }
    snapshot
        .pending
        .validate_authorization_url(&snapshot.authorization_url)
        .map_err(|_| recovery_required().for_login(expected_login_id))?;
    if snapshot
        .sign_in_proxy_id
        .as_deref()
        .is_some_and(|proxy_id| !crate::local_pool::accounts::proxy::is_proxy_id(proxy_id))
    {
        return Err(recovery_required().for_login(expected_login_id));
    }
    Ok(())
}

pub(super) fn write_snapshot(
    root: &Path,
    snapshot: &PendingSnapshot,
) -> Result<(), OAuthFlowError> {
    validate_snapshot(snapshot, &snapshot.login_id)?;
    let path = snapshot_path(root, &snapshot.login_id)?;
    ensure_pending_directory(path.parent().ok_or_else(recovery_required)?)?;
    ensure_regular_or_missing(&path)?;
    ensure_regular_or_missing(&path.with_extension("tmp"))?;
    let mut content = serde_json::to_string_pretty(snapshot).map_err(|_| recovery_required())?;
    content.push('\n');
    if content.len() as u64 > MAX_SNAPSHOT_BYTES {
        return Err(recovery_required().for_login(&snapshot.login_id));
    }
    crate::files::atomic_write(&path, &content)
        .map_err(|_| snapshot_io().for_login(&snapshot.login_id))
}

pub(super) fn ensure_pending_directory(path: &Path) -> Result<(), OAuthFlowError> {
    fs::create_dir_all(path).map_err(|_| snapshot_io())?;
    let metadata = fs::symlink_metadata(path).map_err(|_| snapshot_io())?;
    if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
        Err(recovery_required())
    } else {
        Ok(())
    }
}

fn ensure_regular_or_missing(path: &Path) -> Result<(), OAuthFlowError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() && !metadata.file_type().is_symlink() => {
            Ok(())
        }
        Ok(_) => Err(recovery_required()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(snapshot_io()),
    }
}

pub(super) fn remove_snapshot(path: &Path) -> Result<(), ()> {
    crate::files::remove_regular_file(path)
}

pub(super) fn snapshot_path(root: &Path, login_id: &str) -> Result<PathBuf, OAuthFlowError> {
    let login_id = validate_login_id(login_id)?;
    Ok(pending_directory(root).join(format!("{login_id}.json")))
}

pub(super) fn pending_directory(root: &Path) -> PathBuf {
    root.join("oauth_pending")
}

use super::callback_secret_ref;

pub(super) fn validate_login_id(login_id: &str) -> Result<String, OAuthFlowError> {
    let login_id = login_id.trim();
    let uuid = Uuid::parse_str(login_id).map_err(|_| {
        OAuthFlowError::new(
            OAuthFlowErrorCode::InvalidLoginId,
            "OAuth login id is invalid",
        )
    })?;
    let canonical = uuid.hyphenated().to_string();
    if login_id != canonical || !login_id.is_ascii() {
        Err(OAuthFlowError::new(
            OAuthFlowErrorCode::InvalidLoginId,
            "OAuth login id is invalid",
        ))
    } else {
        Ok(canonical)
    }
}

pub(super) fn callback_port(pending: &OAuthPendingSession) -> Result<u16, OAuthFlowError> {
    let redirect = Url::parse(pending.redirect_uri()).map_err(|_| recovery_required())?;
    let expected_host = match pending.client_kind() {
        OAuthClientKind::Codex => "localhost",
        OAuthClientKind::Siwc => "127.0.0.1",
        OAuthClientKind::ExcelBps => return Err(recovery_required()),
    };
    if redirect.scheme() != "http"
        || redirect.host_str() != Some(expected_host)
        || redirect.path() != CALLBACK_PATH
        || redirect.query().is_some()
        || redirect.fragment().is_some()
        || url_has_userinfo(&redirect)
    {
        return Err(recovery_required());
    }
    redirect.port().ok_or_else(recovery_required)
}

fn snapshot_io() -> OAuthFlowError {
    OAuthFlowError::new(
        OAuthFlowErrorCode::SnapshotIo,
        "OAuth pending snapshot could not be accessed",
    )
}

fn recovery_required() -> OAuthFlowError {
    OAuthFlowError::new(
        OAuthFlowErrorCode::RecoveryRequired,
        "OAuth pending state requires recovery",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_removes_only_known_staging_files() {
        let root = crate::files::test_temp_root("oauth-pending-cleanup");
        let directory = pending_directory(&root);
        ensure_pending_directory(&directory).unwrap();
        for name in [
            "49ed8f83-b772-4dfd-b436-db8eb9416754.tmp",
            ".relay-write-49ed8f83b7724dfdb436db8eb9416754.tmp",
        ] {
            fs::write(directory.join(name), b"staged").unwrap();
        }
        assert!(load_snapshots(&root).unwrap().is_empty());
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
        let unrelated = directory.join("unrelated.tmp");
        fs::write(&unrelated, b"keep").unwrap();
        assert!(load_snapshots(&root).is_err());
        assert_eq!(fs::read(unrelated).unwrap(), b"keep");
        fs::remove_dir_all(root).unwrap();
    }
}
