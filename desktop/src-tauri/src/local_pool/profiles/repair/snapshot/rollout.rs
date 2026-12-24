use super::*;
use zenith_relay_core::atomic_file::{StagedWrite, StagingMode};

struct HeaderEdit {
    start: u64,
    end: u64,
    contents: Vec<u8>,
}

pub(in crate::local_pool::profiles::repair) fn rewrite_rollout(
    expected: &RolloutSnapshot,
    target: &str,
) -> Result<(), String> {
    let path = Path::new(&expected.path);
    let (mut source, metadata) = open_rollout(path)?;
    let mut hasher = Sha256::new();
    let current = scan::read_session_metadata_from(&mut source, Some(&mut hasher))?;
    let replacements = scan::session_meta_replacements(&current, target);
    if hex::encode(hasher.finalize()) != expected.hash || replacements.len() != expected.records {
        return Err(changed_rollout());
    }
    let mut edits = Vec::with_capacity(replacements.len());
    for record in &replacements {
        let mut contents = provider_header(record, target)?;
        contents.extend_from_slice(&record.separator);
        edits.push(HeaderEdit {
            start: record.start,
            end: record.end,
            contents,
        });
    }
    write_headers(path, source, &metadata, &edits)
}

pub(super) fn rollback_rollout(
    path: &Path,
    backup_path: &Path,
    backup_hash: &str,
    target: &str,
) -> Result<bool, String> {
    let (mut source, metadata) = open_rollout(path)?;
    let current = scan::read_session_metadata_from(&mut source, None)?;
    let mut backup = File::open(backup_path).map_err(io_error)?;
    let mut hasher = Sha256::new();
    let original = scan::read_session_metadata_from(&mut backup, Some(&mut hasher))?;
    if hex::encode(hasher.finalize()) != backup_hash {
        return Err("ChatGPT rollout backup changed after repair".to_string());
    }

    let mut edits = Vec::new();
    for (before, live) in original.records.iter().zip(&current.records) {
        if scan::session_meta_provider(&before.session_record) == Some(target)
            || scan::session_meta_provider(&live.session_record) != Some(target)
            || !before
                .session_record
                .get("payload")
                .is_some_and(Value::is_object)
        {
            continue;
        }
        // Revert only a header still matching our write. Later events and
        // metadata records belong to the live rollout.
        if read_header(&mut source, live)? == provider_header(before, target)? {
            let mut contents = read_header(&mut backup, before)?;
            contents.extend_from_slice(&live.separator);
            edits.push(HeaderEdit {
                start: live.start,
                end: live.end,
                contents,
            });
        }
    }
    if edits.is_empty() {
        return Ok(false);
    }
    write_headers(path, source, &metadata, &edits)?;
    Ok(true)
}

fn provider_header(record: &SessionMeta, target: &str) -> Result<Vec<u8>, String> {
    let mut value = record.session_record.clone();
    let payload = value
        .get_mut("payload")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| "ChatGPT session metadata is invalid".to_string())?;
    payload.insert(
        "model_provider".to_owned(),
        Value::String(target.to_owned()),
    );
    serde_json::to_vec(&value).map_err(|_| "ChatGPT session serialization failed".to_string())
}

fn read_header(input: &mut File, record: &SessionMeta) -> Result<Vec<u8>, String> {
    let length = (record.end - record.start) as usize - record.separator.len();
    let mut bytes = vec![0; length];
    input
        .seek(SeekFrom::Start(record.start))
        .map_err(io_error)?;
    input.read_exact(&mut bytes).map_err(io_error)?;
    Ok(bytes)
}

fn open_rollout(path: &Path) -> Result<(File, fs::Metadata), String> {
    rollout_metadata(path)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        const FILE_SHARE_DELETE: u32 = 4;
        // Keep the source open through replacement so writers cannot append
        // to the outgoing file between the final check and the rename.
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
    }
    let source = options.open(path).map_err(io_error)?;
    let metadata = source.metadata().map_err(io_error)?;
    Ok((source, metadata))
}

fn rollout_metadata(path: &Path) -> Result<fs::Metadata, String> {
    let metadata = fs::symlink_metadata(path).map_err(io_error)?;
    if !metadata.is_file() || crate::files::is_link_or_reparse_point(&metadata) {
        return Err("ChatGPT rollout is not a regular file".to_string());
    }
    Ok(metadata)
}

fn write_headers(
    path: &Path,
    mut source: File,
    original: &fs::Metadata,
    edits: &[HeaderEdit],
) -> Result<(), String> {
    let len = original.len();
    let modified = original.modified().ok();
    let staged = StagedWrite::prepare(
        path,
        StagingMode::OwnerOnly,
        |output| {
            source.rewind().map_err(io_error)?;
            let mut position = 0;
            for edit in edits {
                if edit.start < position || edit.end < edit.start || edit.end > len {
                    return Err(changed_rollout());
                }
                copy_bytes(&mut source, output, edit.start - position)?;
                output.write_all(&edit.contents).map_err(io_error)?;
                source.seek(SeekFrom::Start(edit.end)).map_err(io_error)?;
                position = edit.end;
            }
            copy_bytes(&mut source, output, len - position)?;
            if let Some(modified) = modified {
                let _ = output.set_times(fs::FileTimes::new().set_modified(modified));
            }
            Ok(())
        },
        io_error,
    )?;
    for current in [
        source.metadata().map_err(io_error)?,
        rollout_metadata(path)?,
    ] {
        if current.len() != len || current.modified().ok() != modified {
            return Err(changed_rollout());
        }
    }
    staged.commit().map_err(io_error)
}

fn copy_bytes(source: &mut File, output: &mut File, length: u64) -> Result<(), String> {
    if std::io::copy(&mut source.take(length), output).map_err(io_error)? != length {
        return Err(changed_rollout());
    }
    Ok(())
}

fn changed_rollout() -> String {
    "ChatGPT rollout changed during repair".to_string()
}
