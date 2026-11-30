use std::{
    fs,
    io::{self, Write},
    path::Path,
};
use zenith_relay_core::atomic_file::{StagedWrite, StagingMode};

mod reads;
pub(crate) use reads::read_regular_file_bounded;

#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use test_support::temp_root as test_temp_root;
#[cfg(test)]
pub(crate) use tests::fail_next_atomic_write;

pub(crate) fn is_link_or_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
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
