use std::{
    fs,
    io::{self, Write},
    path::Path,
};
use zenith_relay_core::atomic_file::{StagedWrite, StagingMode};
use zenith_relay_core::regular_file;
pub(crate) use zenith_relay_core::regular_file::is_link_or_reparse_point;

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use test_support::temp_root as test_temp_root;
#[cfg(test)]
pub(crate) use tests::fail_next_atomic_write;

#[derive(Debug)]
pub(crate) enum EnsureDirectoryError {
    Inspect(io::Error),
    Create(io::Error),
    NotRealDirectory,
}

pub(crate) fn symlink_metadata_if_present(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn is_real_directory(metadata: &fs::Metadata) -> bool {
    metadata.is_dir() && !is_link_or_reparse_point(metadata)
}

/// Check the final component; callers authorize the parent path.
pub(crate) fn ensure_real_directory(path: &Path) -> Result<(), EnsureDirectoryError> {
    let metadata = match symlink_metadata_if_present(path).map_err(EnsureDirectoryError::Inspect)? {
        Some(metadata) => metadata,
        None => {
            fs::create_dir_all(path).map_err(EnsureDirectoryError::Create)?;
            fs::symlink_metadata(path).map_err(EnsureDirectoryError::Inspect)?
        }
    };
    if is_real_directory(&metadata) {
        Ok(())
    } else {
        Err(EnsureDirectoryError::NotRealDirectory)
    }
}

pub(crate) fn read_regular_file_bounded(path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
    regular_file::read_bytes(path, max_bytes).map_err(bounded_file_error)
}

pub(crate) fn read_optional_regular_file_bounded(
    path: &Path,
    max_bytes: u64,
) -> io::Result<Option<Vec<u8>>> {
    regular_file::read_optional_bytes(path, max_bytes).map_err(bounded_file_error)
}

fn bounded_file_error(error: io::Error) -> io::Error {
    match error.kind() {
        io::ErrorKind::InvalidData | io::ErrorKind::FileTooLarge => {
            io::Error::new(io::ErrorKind::InvalidData, "file type or size is unsafe")
        }
        _ => error,
    }
}

/// Replace a caller-authorized file using exclusive, owner-private staging.
pub fn atomic_write(path: &Path, content: &str) -> Result<(), String> {
    atomic_write_bytes(path, content.as_bytes())
}

pub(crate) fn atomic_write_bytes(path: &Path, content: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("Invalid path: {}", path.display()))?;
    fs::create_dir_all(parent)
        .map_err(|err| format!("Could not create {}: {err}", parent.display()))?;
    stage_private_write(path, content)
        .map_err(|err| format!("Could not stage {}: {err}", path.display()))?
        .commit()
        .map_err(|err| format!("Could not replace {}: {err}", path.display()))
}

pub(crate) fn stage_private_write<'a>(
    destination: &'a Path,
    content: &[u8],
) -> io::Result<StagedWrite<'a>> {
    StagedWrite::prepare(
        destination,
        StagingMode::OwnerOnly,
        |file| {
            #[cfg(test)]
            tests::check_injected_write_failure(destination)?;
            file.write_all(content)
        },
        std::convert::identity,
    )
}

/// Removes one regular file. A missing path is success. A symlink or any other
/// node is refused so cleanup cannot follow a link.
pub(crate) fn remove_regular_file(path: &Path) -> Result<(), ()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() && !metadata.file_type().is_symlink() => {
            fs::remove_file(path).map_err(|_| ())
        }
        Ok(_) => Err(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(()),
    }
}

pub fn escape_json_string(raw_text: &str) -> String {
    raw_text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

pub fn unquote_toml_string(raw_text: &str) -> Option<String> {
    let quoted_text = if let Some(double_quoted) = raw_text
        .strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
    {
        double_quoted
    } else {
        raw_text.strip_prefix('\'')?.strip_suffix('\'')?
    };
    let mut out = String::new();
    let mut escaped = false;
    for ch in quoted_text.chars() {
        if escaped {
            out.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else {
            out.push(ch);
        }
    }
    Some(out)
}
