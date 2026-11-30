use crate::atomic_file::{StagedWrite, StagingMode};
use crate::bounded_read;
use reqwest::Response;
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Write},
    path::Path,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CatalogIoError {
    TooLarge,
    Io,
    Network,
    InvalidJson,
}

/// Hash and count the canonical JSON bytes without retaining a serialized copy.
pub(crate) fn json_fingerprint<T: Serialize + ?Sized>(
    value: &T,
) -> Result<(String, usize), CatalogIoError> {
    let (digest, bytes) =
        crate::json_fingerprint::sha256_with_len(value).map_err(|_| CatalogIoError::InvalidJson)?;
    Ok((format!("sha256:{}", hex::encode(digest)), bytes))
}

pub(crate) fn read_json<T: DeserializeOwned>(
    path: &Path,
    max_bytes: usize,
) -> Result<Option<T>, CatalogIoError> {
    read_bytes(path, max_bytes)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| CatalogIoError::InvalidJson))
        .transpose()
}

pub(crate) fn read_bytes(path: &Path, max_bytes: usize) -> Result<Option<Vec<u8>>, CatalogIoError> {
    let limit = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(CatalogIoError::Io),
    };
    if !metadata.is_file() {
        return Err(CatalogIoError::Io);
    }
    if metadata.len() > limit {
        return Err(CatalogIoError::TooLarge);
    }
    let file = File::open(path).map_err(|_| CatalogIoError::Io)?;
    if !file.metadata().map_err(|_| CatalogIoError::Io)?.is_file() {
        return Err(CatalogIoError::Io);
    }
    let mut bytes = Vec::with_capacity(max_bytes.min(64 * 1024));
    bounded_read::read_to_end(file, limit, &mut bytes).map_err(|error| match error {
        bounded_read::Error::TooLarge => CatalogIoError::TooLarge,
        bounded_read::Error::Io(_) => CatalogIoError::Io,
    })?;
    Ok(Some(bytes))
}

pub(crate) fn write_json_if_changed<T: Serialize>(
    path: &Path,
    json_value: &T,
    max_bytes: usize,
) -> Result<bool, CatalogIoError> {
    let serialized_json =
        serde_json::to_vec(json_value).map_err(|_| CatalogIoError::InvalidJson)?;
    if serialized_json.len() > max_bytes {
        return Err(CatalogIoError::TooLarge);
    }
    if existing_bytes_equal(path, &serialized_json, max_bytes) {
        return Ok(false);
    }
    let parent = path.parent().ok_or(CatalogIoError::Io)?;
    fs::create_dir_all(parent).map_err(|_| CatalogIoError::Io)?;
    StagedWrite::prepare(
        path,
        StagingMode::Default,
        |file| file.write_all(&serialized_json),
        std::convert::identity,
    )
    .and_then(StagedWrite::commit)
    .map_err(|_| CatalogIoError::Io)?;
    Ok(true)
}

fn existing_bytes_equal(path: &Path, expected: &[u8], max_bytes: usize) -> bool {
    if !fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return false;
    }
    let Ok(file) = File::open(path) else {
        return false;
    };
    let Ok(metadata) = file.metadata() else {
        return false;
    };
    if !metadata.is_file()
        || metadata.len() != expected.len() as u64
        || metadata.len() > u64::try_from(max_bytes).unwrap_or(u64::MAX)
    {
        return false;
    }
    // Comparing a catalog must not retain a second complete file in memory.
    // Stop at the first difference, including growth after the metadata read.
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut remaining = expected;
    loop {
        let Ok(chunk) = reader.fill_buf() else {
            return false;
        };
        if chunk.is_empty() {
            return remaining.is_empty();
        }
        let Some(tail) = remaining.strip_prefix(chunk) else {
            return false;
        };
        remaining = tail;
        let consumed = chunk.len();
        reader.consume(consumed);
    }
}

pub(crate) async fn response_json(
    response: Response,
    max_bytes: usize,
) -> Result<serde_json::Value, CatalogIoError> {
    let response_bytes = crate::collect_limited(response, max_bytes)
        .await
        .map_err(|error| match error {
            crate::Error::UpstreamBodyTooLarge => CatalogIoError::TooLarge,
            _ => CatalogIoError::Network,
        })?;
    serde_json::from_slice(&response_bytes).map_err(|_| CatalogIoError::InvalidJson)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::path::PathBuf;

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            Self(crate::test_support::temp_root("catalog-io"))
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn failed_catalog_publish_never_moves_an_existing_directory() {
        let directory = TestDirectory::new();
        let path = directory.path("catalog.json");
        fs::create_dir(&path).unwrap();
        let sentinel = path.join("sentinel.txt");
        fs::write(&sentinel, b"synthetic-existing-data").unwrap();

        assert_eq!(
            write_json_if_changed(&path, &serde_json::json!({"new": "cache"}), 64),
            Err(CatalogIoError::Io)
        );
        assert_eq!(fs::read(&sentinel).unwrap(), b"synthetic-existing-data");
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
    }

    #[test]
    fn identical_catalog_bytes_skip_publication() {
        let directory = TestDirectory::new();
        let path = directory.path("catalog.json");
        let catalog = serde_json::json!({"ok": true});
        assert!(write_json_if_changed(&path, &catalog, 64).unwrap());
        assert!(!write_json_if_changed(&path, &catalog, 64).unwrap());
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn cache_reads_do_not_follow_links_and_publish_replaces_only_the_cache_leaf() {
        let root = TestDirectory::new();
        let target = root.path("target.json");
        let cache = root.path("catalog.json");
        fs::write(&target, b"true").unwrap();
        std::os::unix::fs::symlink(&target, &cache).unwrap();

        assert_eq!(read_bytes(&cache, 16), Err(CatalogIoError::Io));
        assert!(write_json_if_changed(&cache, &true, 16).unwrap());
        assert!(cache.symlink_metadata().unwrap().is_file());
        assert_eq!(fs::read(target).unwrap(), b"true");
    }

    #[test]
    fn bounded_cache_reads_reject_growth_and_writes_can_repair_oversized_files() {
        let directory = TestDirectory::new();
        let path = directory.path("catalog.json");
        std::fs::write(&path, b"0123456789").unwrap();
        assert_eq!(read_json::<Value>(&path, 4), Err(CatalogIoError::TooLarge));
        assert!(write_json_if_changed(&path, &serde_json::json!({"ok": true}), 64).unwrap());
        assert_eq!(
            read_json::<Value>(&path, 64).unwrap(),
            Some(serde_json::json!({"ok": true}))
        );
    }

    #[test]
    fn streamed_cache_comparison_checks_boundaries_lengths_and_limits() {
        let directory = TestDirectory::new();
        let path = directory.path("catalog.json");
        let expected: Vec<u8> = (0..3 * 64 * 1024 + 17).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &expected).unwrap();
        assert!(existing_bytes_equal(&path, &expected, expected.len()));
        for index in [
            0,
            64 * 1024 - 1,
            64 * 1024,
            2 * 64 * 1024,
            expected.len() - 1,
        ] {
            let mut different = expected.clone();
            different[index] ^= 1;
            assert!(!existing_bytes_equal(&path, &different, expected.len()));
        }
        assert!(!existing_bytes_equal(&path, &expected, expected.len() - 1));
        assert!(!existing_bytes_equal(
            &path,
            &expected[..expected.len() - 1],
            expected.len()
        ));
        let mut longer = expected.clone();
        longer.push(1);
        assert!(!existing_bytes_equal(&path, &longer, longer.len()));
        std::fs::write(&path, []).unwrap();
        assert!(existing_bytes_equal(&path, &[], 0));
    }
}
