use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
};

use ring::rand::{SecureRandom, SystemRandom};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StagingMode {
    /// Normal file creation permissions.
    Default,
    /// Owner-only on Unix; the directory ACL still applies on Windows.
    OwnerOnly,
}

/// An exclusive sibling ready to replace its destination after syncing.
/// The caller authorizes the path and owns any backup or rollback.
pub struct StagedWrite<'a> {
    destination: &'a Path,
    temporary: PathBuf,
    committed: bool,
}

impl<'a> StagedWrite<'a> {
    pub fn prepare<E>(
        destination: &'a Path,
        mode: StagingMode,
        write: impl FnOnce(&mut File) -> Result<(), E>,
        map_io: impl Fn(io::Error) -> E,
    ) -> Result<Self, E> {
        let (stage, mut file) = Self::create_sibling(destination, mode).map_err(&map_io)?;
        let result = write(&mut file).and_then(|()| file.sync_all().map_err(map_io));
        drop(file);
        result?;
        Ok(stage)
    }

    fn create_sibling(destination: &'a Path, mode: StagingMode) -> io::Result<(Self, File)> {
        let parent = destination
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing parent"))?;
        let mut nonce = [0; 16];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| io::Error::other("could not generate a staging filename"))?;
        let temporary = parent.join(format!(".relay-write-{}.tmp", hex::encode(nonce)));
        Self::open_at(destination, temporary, mode)
    }

    fn open_at(
        destination: &'a Path,
        temporary: PathBuf,
        mode: StagingMode,
    ) -> io::Result<(Self, File)> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if mode == StagingMode::OwnerOnly {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = mode;

        // Only the successful creator may clean up this path.
        let file = options.open(&temporary)?;
        Ok((
            Self {
                destination,
                temporary,
                committed: false,
            },
            file,
        ))
    }

    pub fn commit(mut self) -> io::Result<()> {
        fs::rename(&self.temporary, self.destination)?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for StagedWrite<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.temporary);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn exclusive_open_failure_leaves_the_foreign_stage_alone() {
        let root = crate::test_support::temp_root("staged-write-collision");
        let target = root.join("catalog.json");
        let foreign = root.join("foreign.tmp");
        fs::write(&target, b"original").unwrap();
        fs::write(&foreign, b"unrelated").unwrap();
        assert!(StagedWrite::open_at(&target, foreign.clone(), StagingMode::Default).is_err());
        assert_eq!(fs::read(target).unwrap(), b"original");
        assert_eq!(fs::read(foreign).unwrap(), b"unrelated");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_writer_cleans_up_partial_staging_without_replacing_the_destination() {
        let root = crate::test_support::temp_root("staged-write-failed");
        let target = root.join("profile.json");
        fs::write(&target, b"original").unwrap();
        let result = StagedWrite::prepare(
            &target,
            StagingMode::OwnerOnly,
            |file| {
                file.write_all(b"partial")?;
                Err(io::Error::other("synthetic write failure"))
            },
            std::convert::identity,
        );
        assert!(matches!(result, Err(error) if error.to_string() == "synthetic write failure"));
        assert_eq!(fs::read(&target).unwrap(), b"original");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn abandoning_a_synced_stage_leaves_the_destination_alone() {
        let root = crate::test_support::temp_root("staged-write-abandoned");
        let target = root.join("profile.json");
        fs::write(&target, b"original").unwrap();
        let stage = StagedWrite::prepare(
            &target,
            StagingMode::OwnerOnly,
            |file| file.write_all(b"replacement"),
            std::convert::identity,
        )
        .unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"original");
        assert_eq!(fs::read(&stage.temporary).unwrap(), b"replacement");
        drop(stage);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        assert_eq!(fs::read(target).unwrap(), b"original");
        fs::remove_dir_all(root).unwrap();
    }
}
