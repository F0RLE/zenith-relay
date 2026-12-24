use crate::atomic_file::{StagedWrite, StagingMode};
use crate::{bounded_json, regular_file};
use reqwest::Response;
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs,
    io::{BufRead, BufReader, ErrorKind, Write},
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

pub(crate) fn read_json<T: DeserializeOwned, const LIMIT: usize>(
    path: &Path,
) -> Result<Option<T>, CatalogIoError> {
    read_bytes(path, LIMIT)?
        .map(|bytes| {
            bounded_json::from_slice_with_limit::<T, LIMIT>(&bytes)
                .map_err(|_| CatalogIoError::InvalidJson)
        })
        .transpose()
}

pub(crate) fn read_bytes(path: &Path, max_bytes: usize) -> Result<Option<Vec<u8>>, CatalogIoError> {
    let limit = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    regular_file::read_optional_bytes(path, limit).map_err(|error| match error.kind() {
        ErrorKind::FileTooLarge => CatalogIoError::TooLarge,
        _ => CatalogIoError::Io,
    })
}

pub(crate) fn write_json_if_changed<T: Serialize>(
    path: &Path,
    json_value: &T,
    max_bytes: usize,
) -> Result<bool, CatalogIoError> {
    let serialized_json = bounded_json::to_vec_with_limit(json_value, max_bytes, false).map_err(
        |error| match error.io_error_kind() {
            Some(ErrorKind::FileTooLarge) => CatalogIoError::TooLarge,
            _ => CatalogIoError::InvalidJson,
        },
    )?;
    if existing_bytes_equal(path, &serialized_json) {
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

fn existing_bytes_equal(path: &Path, expected: &[u8]) -> bool {
    let expected_len = expected.len() as u64;
    let Ok((file, metadata)) = regular_file::open(path, expected_len) else {
        return false;
    };
    if metadata.len() != expected_len {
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
    let bytes = response_bytes(response, max_bytes).await?;
    serde_json::from_slice(&bytes).map_err(|_| CatalogIoError::InvalidJson)
}

pub(crate) async fn response_bytes(
    response: Response,
    max_bytes: usize,
) -> Result<Vec<u8>, CatalogIoError> {
    crate::collect_limited(response, max_bytes)
        .await
        .map_err(|error| match error {
            crate::Error::UpstreamBodyTooLarge => CatalogIoError::TooLarge,
            _ => CatalogIoError::Network,
        })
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

    #[test]
    fn rejected_encoding_leaves_the_published_catalog_unchanged() {
        let directory = TestDirectory::new();
        let path = directory.path("catalog.json");
        let catalog = serde_json::json!({"name": "é"});
        let bytes = serde_json::to_vec(&catalog).unwrap();
        assert!(write_json_if_changed(&path, &catalog, bytes.len()).unwrap());

        let updated = serde_json::json!({"name": "ø"});
        assert_eq!(
            write_json_if_changed(&path, &updated, bytes.len() - 1),
            Err(CatalogIoError::TooLarge)
        );
        let invalid = std::collections::BTreeMap::from([([0_u8], true)]);
        assert_eq!(
            write_json_if_changed(&path, &invalid, bytes.len()),
            Err(CatalogIoError::InvalidJson)
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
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
        assert_eq!(read_json::<Value, 4>(&path), Err(CatalogIoError::TooLarge));
        assert!(write_json_if_changed(&path, &serde_json::json!({"ok": true}), 64).unwrap());
        assert_eq!(
            read_json::<Value, 64>(&path).unwrap(),
            Some(serde_json::json!({"ok": true}))
        );
    }

    #[test]
    fn cache_reads_distinguish_invalid_json_from_a_missing_file() {
        let directory = TestDirectory::new();
        let path = directory.path("catalog.json");
        assert_eq!(read_json::<Value, 512>(&path), Ok(None));
        for invalid in [
            b"{} true".to_vec(),
            vec![0xff],
            format!("{}0{}", "[".repeat(150), "]".repeat(150)).into_bytes(),
        ] {
            fs::write(&path, invalid).unwrap();
            assert_eq!(
                read_json::<Value, 512>(&path),
                Err(CatalogIoError::InvalidJson)
            );
        }
    }

    #[test]
    fn streamed_cache_comparison_checks_chunk_boundaries_and_lengths() {
        let directory = TestDirectory::new();
        let path = directory.path("catalog.json");
        let expected: Vec<u8> = (0..3 * 64 * 1024 + 17).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &expected).unwrap();
        assert!(existing_bytes_equal(&path, &expected));
        for index in [
            0,
            64 * 1024 - 1,
            64 * 1024,
            2 * 64 * 1024,
            expected.len() - 1,
        ] {
            let mut different = expected.clone();
            different[index] ^= 1;
            assert!(!existing_bytes_equal(&path, &different));
        }
        assert!(!existing_bytes_equal(
            &path,
            &expected[..expected.len() - 1],
        ));
        let mut longer = expected.clone();
        longer.push(1);
        assert!(!existing_bytes_equal(&path, &longer));
        std::fs::write(&path, []).unwrap();
        assert!(existing_bytes_equal(&path, &[]));
    }
}
