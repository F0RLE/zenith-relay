use crate::file_mode;
use atomicwrites::{AtomicFile, DisallowOverwrite, OverwriteBehavior};
use ring::digest::{SHA256, digest};
use ring::{hkdf, hmac};
use std::{
    fs::{self, Metadata, OpenOptions},
    io::Write,
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;
use zenith_relay_core::{bounded_read, regular_file};
use zenith_relay_vault_envelope::{Envelope, OVERHEAD};
use zeroize::Zeroizing;

use super::{Error, Purpose, Result};
const MAX_SECRET: usize = 64 * 1024;
const MAX_FILE: usize = MAX_SECRET + OVERHEAD;
const MARKER: &[u8] = b"Relay Hosted vault v1";
const MARKER_FILE: &str = "installation.zhv";

fn private(meta: &Metadata) -> bool {
    !regular_file::is_link_or_reparse_point(meta) && file_mode::owner_only(meta)
}

pub(crate) fn safe_path(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err(Error::Storage);
    }
    for parent in path.ancestors() {
        #[cfg(windows)]
        if matches!(parent.components().next_back(), Some(Component::Prefix(_))) {
            continue;
        }
        let metadata = parent.symlink_metadata().map_err(|_| Error::Storage)?;
        if regular_file::is_link_or_reparse_point(&metadata) {
            return Err(Error::Storage);
        }
    }
    path.canonicalize().map_err(|_| Error::Storage)
}

pub(crate) fn read_private(path: &Path, max: usize) -> Result<Zeroizing<Vec<u8>>> {
    let limit = max as u64;
    let (file, metadata) = regular_file::open(path, limit).map_err(|_| Error::Storage)?;
    if !file_mode::owner_only(&metadata) {
        return Err(Error::Storage);
    }
    let mut bytes = Zeroizing::new(Vec::new());
    bounded_read::read_to_end(file, limit, &mut bytes).map_err(|_| Error::Storage)?;
    Ok(bytes)
}

#[derive(Clone)]
pub(super) struct Files {
    pub root: PathBuf,
    key: Arc<Zeroizing<[u8; 32]>>,
    installation: Uuid,
}

pub(super) fn digest_of(bytes: &[u8]) -> [u8; 32] {
    digest(&SHA256, bytes).as_ref().try_into().expect("SHA-256")
}

pub(crate) fn read_operator_key(path: &Path) -> Result<Zeroizing<[u8; 32]>> {
    let bytes = read_private(&safe_path(path)?, 32)?;
    let mut key = Zeroizing::new([0; 32]);
    if bytes.len() != key.len() {
        return Err(Error::Storage);
    }
    key.copy_from_slice(&bytes);
    Ok(key)
}

pub(super) fn new_slot_input(path: &Path, root: &Path) -> Result<Zeroizing<Vec<u8>>> {
    let path = safe_path(path)?;
    if path.starts_with(root) {
        return Err(Error::Storage);
    }
    read_private(&path, MAX_SECRET)
}

impl Files {
    fn secret_tag(&self, domain: &[u8]) -> Result<hmac::Context> {
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, self.installation.as_bytes());
        let prk = salt.extract(self.key.as_slice());
        let info = [domain];
        let okm = prk
            .expand(&info, hmac::HMAC_SHA256)
            .map_err(|_| Error::Storage)?;
        Ok(hmac::Context::with_key(&hmac::Key::from(okm)))
    }

    pub(super) fn proxy_binding_tag(
        &self,
        device: Uuid,
        binding: Uuid,
        route: &[u8],
    ) -> Result<hmac::Tag> {
        let mut tag = self.secret_tag(b"relay-hosted:desktop-proxy-binding:v1")?;
        tag.update(device.as_bytes());
        tag.update(binding.as_bytes());
        tag.update(route);
        Ok(tag.sign())
    }

    pub(super) fn saved_proxy_tag(&self, route: &[u8]) -> Result<[u8; 32]> {
        let mut tag = self.secret_tag(b"relay-hosted:saved-proxy:v1")?;
        tag.update(route);
        Ok(tag.sign().as_ref().try_into().expect("HMAC-SHA256"))
    }

    pub(super) fn grant_capacity_tag(
        &self,
        resource: &zenith_relay_core::providers::connectors::GrantCapacity,
    ) -> Result<hmac::Tag> {
        let mut tag = self.secret_tag(b"relay-hosted:grant-capacity:v1")?;
        tag.update(resource.as_bytes());
        Ok(tag.sign())
    }

    /// A database-only reader cannot check guesses of low-entropy proxy credentials.
    pub(super) fn provision_tag(
        &self,
        operation: Uuid,
        source: Uuid,
        provider: &[u8],
        proxy: Option<&[u8]>,
    ) -> Result<hmac::Tag> {
        let mut tag = self.secret_tag(b"relay-hosted:static-source-receipt:v1")?;
        tag.update(operation.as_bytes());
        tag.update(source.as_bytes());
        tag.update(&(provider.len() as u64).to_be_bytes());
        tag.update(provider);
        tag.update(&[u8::from(proxy.is_some())]);
        if let Some(proxy) = proxy {
            tag.update(proxy);
        }
        Ok(tag.sign())
    }

    pub fn open(root: &Path, key_file: &Path, installation: Uuid) -> Result<Self> {
        let root = safe_path(root)?;
        let key_file = safe_path(key_file)?;
        let dir = root.metadata().map_err(|_| Error::Storage)?;
        if !dir.is_dir() || !private(&dir) || key_file.starts_with(&root) {
            return Err(Error::Storage);
        }
        let key = read_operator_key(&key_file)?;
        Ok(Self {
            root,
            key: Arc::new(key),
            installation,
        })
    }

    fn context(&self, connection: Uuid, purpose: u8, revision: i64, generation: Uuid) -> Vec<u8> {
        [
            &b"relay-hosted-vault:v1:key1"[..],
            self.installation.as_bytes(),
            connection.as_bytes(),
            &[purpose],
            &revision.to_be_bytes(),
            generation.as_bytes(),
        ]
        .concat()
    }

    fn write(&self, path: &Path, aad: &[u8], plain: &[u8]) -> Result<Vec<u8>> {
        let frame = Envelope::Hosted(aad)
            .seal(&self.key, plain)
            .map_err(|_| Error::Storage)?;
        write_sealed(path, &frame)?;
        Ok(frame)
    }

    fn read(&self, path: &Path, aad: &[u8], expected: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        self.open_frame(aad, &read_frame(path, expected)?)
    }

    pub fn bind_marker(&self, known: Option<&[u8]>) -> Result<[u8; 32]> {
        let manifest = match known {
            Some(bytes) => bytes.try_into().map_err(|_| Error::Storage)?,
            None => {
                // Only an orphan marker can be adopted after an interrupted first bind.
                let path = self.root.join(MARKER_FILE);
                for entry in self.root.read_dir().map_err(|_| Error::Storage)? {
                    if entry.map_err(|_| Error::Storage)?.path() != path {
                        return Err(Error::Storage);
                    }
                }
                if path.try_exists().map_err(|_| Error::Storage)? {
                    digest_of(&read_private(&path, MAX_FILE)?)
                } else {
                    let aad = self.context(Uuid::nil(), 0, 0, Uuid::nil());
                    digest_of(&self.write(&path, &aad, MARKER)?)
                }
            }
        };
        self.verify_marker(&manifest)?;
        Ok(manifest)
    }

    pub(super) fn verify_marker(&self, expected: &[u8; 32]) -> Result<()> {
        self.verified_marker(expected).map(drop)
    }

    fn open_frame(&self, aad: &[u8], frame: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        Envelope::Hosted(aad)
            .open(&self.key, frame)
            .map_err(|_| Error::Storage)
    }

    fn renewal_context(&self, binding: &[u8; 32], expires: u64) -> Vec<u8> {
        [
            &b"relay-hosted:vertex-renewal:v1"[..],
            self.installation.as_bytes(),
            binding,
            &expires.to_be_bytes(),
        ]
        .concat()
    }

    pub(super) fn seal_renewal(
        &self,
        binding: &[u8; 32],
        expires: u64,
        token: &str,
    ) -> Result<Vec<u8>> {
        Envelope::Hosted(&self.renewal_context(binding, expires))
            .seal(&self.key, token.as_bytes())
            .map_err(|_| Error::Storage)
    }

    pub(super) fn open_renewal(
        &self,
        binding: &[u8; 32],
        expires: u64,
        frame: &[u8],
    ) -> Result<Zeroizing<String>> {
        let bytes = self.open_frame(&self.renewal_context(binding, expires), frame)?;
        let token = std::str::from_utf8(&bytes).map_err(|_| Error::Storage)?;
        Ok(Zeroizing::new(token.to_owned()))
    }

    pub(super) fn verified_marker(&self, expected: &[u8; 32]) -> Result<Zeroizing<Vec<u8>>> {
        let path = self.root.join(MARKER_FILE);
        let frame = read_private(&path, MARKER.len() + OVERHEAD)?;
        self.authenticate_marker(&frame, expected)?;
        Ok(frame)
    }

    pub(super) fn authenticate_marker(&self, frame: &[u8], expected: &[u8; 32]) -> Result<()> {
        let aad = self.context(Uuid::nil(), 0, 0, Uuid::nil());
        if frame.len() != MARKER.len() + OVERHEAD
            || digest_of(frame) != *expected
            || self.open_frame(&aad, frame)?.as_slice() != MARKER
        {
            return Err(Error::Storage);
        }
        Ok(())
    }

    pub fn generation(&self, id: Uuid) -> PathBuf {
        self.root.join(format!("{id}.zhv"))
    }

    pub fn seal(
        &self,
        connection: Uuid,
        purpose: Purpose,
        revision: i64,
        generation: Uuid,
        data: &[u8],
    ) -> Result<Vec<u8>> {
        if data.is_empty() || data.len() > MAX_SECRET {
            return Err(Error::Invalid);
        }
        self.write(
            &self.generation(generation),
            &self.context(connection, purpose as u8, revision, generation),
            data,
        )
    }

    pub fn unseal(
        &self,
        connection: Uuid,
        purpose: Purpose,
        revision: i64,
        generation: Uuid,
        digest: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>> {
        self.read(
            &self.generation(generation),
            &self.context(connection, purpose as u8, revision, generation),
            digest,
        )
    }

    pub fn candidates(&self) -> Result<Vec<Uuid>> {
        let mut entries = Vec::new();
        for e in fs::read_dir(&self.root).map_err(|_| Error::Storage)? {
            let e = e.map_err(|_| Error::Storage)?;
            let Some(id) = e
                .file_name()
                .to_str()
                .and_then(|s| s.strip_suffix(".zhv"))
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                continue;
            };
            if self.generation(id) == e.path() {
                if entries.len() >= 16384 {
                    return Err(Error::Storage);
                }
                entries.push(id);
            }
        }
        Ok(entries)
    }
}

fn read_frame(path: &Path, expected: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let frame = read_private(path, MAX_FILE)?;
    if digest_of(&frame) != expected {
        return Err(Error::Storage);
    }
    Ok(frame)
}

impl Files {
    pub(super) fn create_snapshot_dir(&self, output: &Path) -> Result<PathBuf> {
        let path = snapshot_path(output)?;
        if path.starts_with(&self.root) {
            return Err(Error::Storage);
        }
        create_private_dir(&path)?;
        Ok(path)
    }

    pub(super) fn restore_target(output: &Path, key: &Path, installation: Uuid) -> Result<Self> {
        Ok(Self {
            root: snapshot_path(output)?,
            key: Arc::new(read_operator_key(key)?),
            installation,
        })
    }

    pub(super) fn create_restore_dir(&self) -> Result<()> {
        create_private_dir(&self.root)
    }

    pub(super) fn snapshot_marker(output: &Path, frame: &[u8]) -> Result<()> {
        write_sealed(&output.join(MARKER_FILE), frame)
    }

    pub(super) fn snapshot_generation(output: &Path, generation: Uuid, frame: &[u8]) -> Result<()> {
        write_sealed(&output.join(format!("{generation}.zhv")), frame)
    }

    pub(super) fn verified_slot(
        &self,
        connection: Uuid,
        purpose: Purpose,
        revision: i64,
        generation: Uuid,
        digest: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>> {
        let frame = read_frame(&self.generation(generation), digest)?;
        let aad = self.context(connection, purpose as u8, revision, generation);
        self.open_frame(&aad, &frame)?;
        Ok(frame)
    }

    pub(super) fn restore_slot(
        &self,
        connection: Uuid,
        purpose: Purpose,
        revision: i64,
        generation: Uuid,
        digest: &[u8],
        frame: &[u8],
    ) -> Result<()> {
        if frame.len() > MAX_FILE || digest_of(frame) != digest {
            return Err(Error::Storage);
        }
        let aad = self.context(connection, purpose as u8, revision, generation);
        self.open_frame(&aad, frame)?;
        Self::snapshot_generation(&self.root, generation, frame)?;
        Ok(())
    }
}

fn snapshot_path(output: &Path) -> Result<PathBuf> {
    let parent = safe_path(output.parent().ok_or(Error::Storage)?)?;
    if !private(&parent.metadata().map_err(|_| Error::Storage)?) {
        return Err(Error::Storage);
    }
    Ok(parent.join(output.file_name().ok_or(Error::Storage)?))
}

pub(crate) fn new_private_snapshot(output: &Path) -> Result<PathBuf> {
    let path = snapshot_path(output)?;
    create_private_dir(&path)?;
    Ok(path)
}

fn create_private_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder
    };
    #[cfg(not(unix))]
    let builder = fs::DirBuilder::new();
    builder.create(path).map_err(|_| Error::Storage)
}

fn write_sealed(path: &Path, frame: &[u8]) -> Result<()> {
    write_private(path, frame, DisallowOverwrite)
}

pub(crate) fn write_private(path: &Path, bytes: &[u8], overwrite: OverwriteBehavior) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    AtomicFile::new(path, overwrite)
        .write_with_options(|f| f.write_all(bytes), options)
        .map_err(|_| Error::Storage)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_reads_accept_the_exact_limit_without_truncating_oversized_values() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("synthetic-secret");
        write_sealed(&path, b"test").unwrap();

        assert_eq!(read_private(&path, 4).unwrap().as_slice(), b"test");
        assert_eq!(read_private(&path, 3).err(), Some(Error::Storage));
        assert_eq!(read_private(root.path(), 4).err(), Some(Error::Storage));
    }

    #[cfg(unix)]
    #[test]
    fn private_reads_refuse_links_and_group_readable_files() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("synthetic-secret");
        let alias = root.path().join("alias");
        write_sealed(&path, b"test").unwrap();
        symlink(&path, &alias).unwrap();
        assert_eq!(read_private(&alias, 4).err(), Some(Error::Storage));

        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        assert_eq!(read_private(&path, 4).err(), Some(Error::Storage));
    }
}
