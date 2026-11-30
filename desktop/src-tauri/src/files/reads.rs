use std::{fs, io, path::Path};
use zenith_relay_core::bounded_read;

/// Bounded, no-follow read of a regular file through one validated handle.
/// The caller still owns authorization of the containing directory and pathname.
pub(crate) fn read_regular_file_bounded(path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
    // Keep invalid-node errors stable and refuse special nodes before opening.
    // This preflight is not trusted for the later handle's type or size.
    let initial = fs::symlink_metadata(path)?;
    if !bounded_regular_file(&initial, max_bytes) {
        return Err(unsafe_file());
    }
    let mut options = fs::OpenOptions::new();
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
    // Validate and read the same handle. A growing file cannot bypass the bound.
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !bounded_regular_file(&metadata, max_bytes) {
        return Err(unsafe_file());
    }
    bounded_read::read_bytes(file, max_bytes).map_err(|error| match error {
        bounded_read::Error::TooLarge => unsafe_file(),
        bounded_read::Error::Io(error) => error,
    })
}

fn bounded_regular_file(metadata: &fs::Metadata, max_bytes: u64) -> bool {
    metadata.is_file() && !super::is_link_or_reparse_point(metadata) && metadata.len() <= max_bytes
}

fn unsafe_file() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "file type or size is unsafe")
}
