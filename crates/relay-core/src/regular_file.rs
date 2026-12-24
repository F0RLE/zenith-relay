//! Bounded local file reads. Callers authorize the path and its parent directories.

use crate::bounded_read;
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io,
    path::Path,
};

pub fn is_link_or_reparse_point(metadata: &Metadata) -> bool {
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

/// Open without following the final path component. Validate the opened handle.
pub fn open(path: &Path, max_bytes: u64) -> io::Result<(File, Metadata)> {
    open_with(path, max_bytes, OpenOptions::new())
}

/// Keep the returned handle alive through process creation. This does not
/// protect parent directories; the caller must authorize the installation.
#[cfg(windows)]
pub fn open_pinned(path: &Path, max_bytes: u64) -> io::Result<(File, Metadata)> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let mut options = OpenOptions::new();
    options.share_mode(FILE_SHARE_READ);
    open_with(path, max_bytes, options)
}

fn open_with(
    path: &Path,
    max_bytes: u64,
    mut options: OpenOptions,
) -> io::Result<(File, Metadata)> {
    // Reject special nodes before opening, without trusting preflight metadata
    // for the handle's type, size, or permissions.
    validate(&fs::symlink_metadata(path)?, max_bytes)?;
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .security_qos_flags(0);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    validate(&metadata, max_bytes)?;
    Ok((file, metadata))
}

pub fn read_bytes(path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
    let (file, metadata) = open(path, max_bytes)?;
    let mut bytes = Vec::with_capacity(metadata.len().min(64 * 1024) as usize);
    bounded_read::read_to_end(file, max_bytes, &mut bytes).map_err(|error| match error {
        bounded_read::Error::TooLarge => too_large(),
        bounded_read::Error::Io(error) => error,
    })?;
    Ok(bytes)
}

/// A missing file is absent; an unreadable, oversized, or nonregular file is an error.
pub fn read_optional_bytes(path: &Path, max_bytes: u64) -> io::Result<Option<Vec<u8>>> {
    match read_bytes(path, max_bytes) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn validate(metadata: &Metadata, max_bytes: u64) -> io::Result<()> {
    if !metadata.is_file() || is_link_or_reparse_point(metadata) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular file without links",
        ));
    }
    if metadata.len() > max_bytes {
        return Err(too_large());
    }
    Ok(())
}

fn too_large() -> io::Error {
    io::Error::new(io::ErrorKind::FileTooLarge, "file exceeds its byte limit")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_missing_oversized_and_nonregular_paths() {
        let root = crate::test_support::temp_root("regular-file");
        let path = root.join("catalog.json");
        assert_eq!(
            read_bytes(&path, 4).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(read_optional_bytes(&path, 4).unwrap(), None);
        fs::write(&path, []).unwrap();
        assert_eq!(read_optional_bytes(&path, 0).unwrap(), Some(Vec::new()));
        fs::write(&path, b"null").unwrap();
        assert_eq!(read_bytes(&path, 4).unwrap(), b"null");
        assert_eq!(
            read_optional_bytes(&path, 3).unwrap_err().kind(),
            io::ErrorKind::FileTooLarge
        );
        assert_eq!(
            read_optional_bytes(&root, 4).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
