use crate::files::{self, EnsureDirectoryError, stage_private_write};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};
use zenith_relay_vault_envelope::{Envelope, OVERHEAD};

const MAX_SECRET_BYTES: usize = 4 * 1024 * 1024;
const MAX_VAULT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SECRET_REFS: usize = 8_192;
pub(super) const LOGIN_DRAFT: &str = "login:draft:v1";

pub(super) type SourceWriteId = [u8; 16];

// There is one Desktop setup writer. Keep the old value in the same sealed
// envelope as the proposed value until SQLite has decided which one owns the
// source. Neither the key nor a fingerprint of it is needed in SQLite.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PendingSourceWrite {
    id: SourceWriteId,
    secret_ref: String,
    previous: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
struct VaultData {
    #[serde(rename = "values")]
    secrets_by_ref: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_source: Option<PendingSourceWrite>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_agent_message_key"
    )]
    agent_message_key: Option<AgentMessageKeyRecord>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AgentMessageKeyRecord {
    version: u8,
    key: String,
}

fn deserialize_agent_message_key<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<AgentMessageKeyRecord>, D::Error> {
    // Only an absent field is a legacy vault. A present null/incomplete record
    // is corruption, never permission to silently replace an existing key.
    AgentMessageKeyRecord::deserialize(deserializer).map(Some)
}

impl AgentMessageKeyRecord {
    fn decode(&self) -> Result<[u8; 32], String> {
        if self.version != 1 {
            return Err("agent-message key record version is unsupported".into());
        }
        URL_SAFE_NO_PAD
            .decode(&self.key)
            .map_err(|_| "agent-message key record is invalid".to_string())?
            .try_into()
            .map_err(|_| "agent-message key record has an invalid length".to_string())
    }
}

pub struct Vault {
    path: PathBuf,
    backup_path: PathBuf,
    key: [u8; 32],
    vault_data: Mutex<VaultData>,
}

impl Vault {
    /// Atomic within this vault's process-local writer. Desktop startup owns a
    /// single configured vault behind its single-instance application boundary.
    pub(in crate::local_pool) fn agent_message_key(&self) -> Result<[u8; 32], String> {
        let mut data = self.lock()?;
        if let Some(record) = data.agent_message_key.as_ref() {
            return record.decode();
        }
        let mut key = [0; 32];
        rand::rng().fill_bytes(&mut key);
        data.agent_message_key = Some(AgentMessageKeyRecord {
            version: 1,
            key: URL_SAFE_NO_PAD.encode(key),
        });
        if let Err(error) = self.persist(&data) {
            data.agent_message_key = None;
            return Err(error);
        }
        Ok(key)
    }

    pub fn has_persisted_data(root: &Path) -> bool {
        root.join("secrets.enc").exists() || root.join("secrets.enc.bak").exists()
    }

    pub(crate) fn read_secret(
        root: &Path,
        key: [u8; 32],
        secret_ref: &str,
    ) -> Result<Option<String>, String> {
        validate_ref(secret_ref)?;
        let metadata = fs::symlink_metadata(root).map_err(io_error)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err("secret vault directory is unsafe".into());
        }
        let data = decrypt_file(&root.join("secrets.enc"), &key)?;
        validate_data(&data)?;
        data.ensure_settled(secret_ref)?;
        Ok(data.secrets_by_ref.get(secret_ref).cloned())
    }

    pub fn open(root: &Path, key: [u8; 32]) -> Result<Self, String> {
        ensure_directory(root)?;
        let path = root.join("secrets.enc");
        let backup_path = root.join("secrets.enc.bak");
        if !path.exists() && backup_path.exists() {
            fs::rename(&backup_path, &path).map_err(io_error)?;
        }
        let vault_data = if path.exists() {
            decrypt_file(&path, &key)?
        } else {
            VaultData::default()
        };
        validate_data(&vault_data)?;
        Ok(Self {
            path,
            backup_path,
            key,
            vault_data: Mutex::new(vault_data),
        })
    }

    pub(super) fn stage_source_write(
        &self,
        id: SourceWriteId,
        secret_ref: &str,
        expected: Option<&str>,
        next: Option<&str>,
    ) -> Result<(), String> {
        validate_ref(secret_ref)?;
        let mut data = self.lock()?;
        if data.pending_source.is_some()
            || !secret_ref.starts_with("source:")
            || data.secrets_by_ref.get(secret_ref).map(String::as_str) != expected
        {
            return Err("source credential changed during the write".into());
        }
        if next.is_some_and(|v| v.trim().is_empty() || v.len() > MAX_SECRET_BYTES)
            || (expected.is_none()
                && next.is_some()
                && data.secrets_by_ref.len() >= MAX_SECRET_REFS)
        {
            return Err("invalid source credential or vault capacity".into());
        }
        let previous = match next {
            Some(value) => data
                .secrets_by_ref
                .insert(secret_ref.to_owned(), value.to_owned()),
            None => data.secrets_by_ref.remove(secret_ref),
        };
        data.pending_source = Some(PendingSourceWrite {
            id,
            secret_ref: secret_ref.to_owned(),
            previous,
        });
        if let Err(error) = self.persist(&data) {
            data.resolve_source_write(None);
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn resolve_source_write(
        &self,
        committed: Option<SourceWriteId>,
    ) -> Result<(), String> {
        let mut data = self.lock()?;
        if data.resolve_source_write(committed) {
            // Even if cleanup fails, memory matches SQLite. The on-disk
            // checkpoint can be reconciled again on the next open.
            self.persist(&data)?;
        }
        Ok(())
    }

    pub fn save(&self, secret_ref: &str, secret_value: &str) -> Result<(), String> {
        self.save_checked(secret_ref, secret_value, None)
    }

    /// The account is already committed. Publish its notes and retire exactly
    /// the draft the user saw in one replacement of the encrypted vault.
    pub(super) fn attach_login_draft(
        &self,
        expected_draft: &str,
        account_ref: &str,
        credentials: String,
    ) -> Result<(), String> {
        if !account_ref.starts_with("account:codex:")
            || credentials.is_empty()
            || credentials.len() > MAX_SECRET_BYTES
        {
            return Err("invalid account credential".into());
        }
        let mut data = self.lock()?;
        let entries = &mut data.secrets_by_ref;
        if entries.get(LOGIN_DRAFT).map(String::as_str) != Some(expected_draft) {
            return Err("sign-in notes have changed".into());
        }
        let account = entries
            .get_mut(account_ref)
            .ok_or("account credential is missing")?;
        let previous = std::mem::replace(account, credentials);
        entries.remove(LOGIN_DRAFT);
        if let Err(error) = self.persist(&data) {
            data.secrets_by_ref.insert(account_ref.to_owned(), previous);
            data.secrets_by_ref
                .insert(LOGIN_DRAFT.to_owned(), expected_draft.to_owned());
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn mark_refresh(
        &self,
        secret_ref: &str,
        expected: &str,
        marked: &str,
    ) -> Result<(), String> {
        if !secret_ref.starts_with("source:") || expected == marked {
            return Err("invalid refresh fence".into());
        }
        self.save_checked(secret_ref, marked, Some(expected))
    }

    fn save_checked(
        &self,
        secret_ref: &str,
        secret_value: &str,
        expected: Option<&str>,
    ) -> Result<(), String> {
        validate_ref(secret_ref)?;
        if secret_value.is_empty() || secret_value.len() > MAX_SECRET_BYTES {
            return Err("secret value is empty or too large".to_string());
        }
        let mut vault_data = self.lock()?;
        vault_data.ensure_settled(secret_ref)?;
        if let Some(old) = expected
            && vault_data
                .secrets_by_ref
                .get(secret_ref)
                .map(String::as_str)
                != Some(old)
        {
            return Err("source credential changed before refresh".into());
        }
        if !vault_data.secrets_by_ref.contains_key(secret_ref)
            && vault_data.occupied_slots() >= MAX_SECRET_REFS
        {
            return Err("secret vault entry limit is reached".to_string());
        }
        let previous_secret = vault_data
            .secrets_by_ref
            .insert(secret_ref.to_string(), secret_value.to_string());
        if let Err(error) = self.persist(&vault_data) {
            match previous_secret {
                Some(previous_secret) => {
                    vault_data
                        .secrets_by_ref
                        .insert(secret_ref.to_string(), previous_secret);
                }
                None => {
                    vault_data.secrets_by_ref.remove(secret_ref);
                }
            }
            return Err(error);
        }
        Ok(())
    }

    pub fn load(&self, secret_ref: &str) -> Result<Option<String>, String> {
        validate_ref(secret_ref)?;
        Ok(self.lock()?.secrets_by_ref.get(secret_ref).cloned())
    }

    pub fn contains(&self, secret_ref: &str) -> Result<bool, String> {
        validate_ref(secret_ref)?;
        Ok(self.lock()?.secrets_by_ref.contains_key(secret_ref))
    }

    pub fn secret_refs(&self) -> Result<Vec<String>, String> {
        Ok(self.lock()?.secrets_by_ref.keys().cloned().collect())
    }

    pub fn delete(&self, secret_ref: &str) -> Result<bool, String> {
        validate_ref(secret_ref)?;
        let mut vault_data = self.lock()?;
        vault_data.ensure_settled(secret_ref)?;
        let Some(previous_secret) = vault_data.secrets_by_ref.remove(secret_ref) else {
            return Ok(false);
        };
        if let Err(error) = self.persist(&vault_data) {
            vault_data
                .secrets_by_ref
                .insert(secret_ref.to_string(), previous_secret);
            return Err(error);
        }
        Ok(true)
    }

    fn persist(&self, vault_data: &VaultData) -> Result<(), String> {
        let plaintext_json =
            serde_json::to_vec(vault_data).map_err(|_| "vault serialization failed")?;
        let max_plaintext_bytes = MAX_VAULT_BYTES - OVERHEAD as u64;
        if plaintext_json.len() as u64 > max_plaintext_bytes {
            return Err("secret vault size limit is reached".to_string());
        }
        let bytes = Envelope::Desktop.seal(&self.key, &plaintext_json)?;
        atomic_replace(&self.path, &self.backup_path, &bytes)
    }

    fn lock(&self) -> Result<MutexGuard<'_, VaultData>, String> {
        self.vault_data
            .lock()
            .map_err(|_| "secret vault lock is unavailable".to_string())
    }
}

impl VaultData {
    fn occupied_slots(&self) -> usize {
        // Do not give away a deleted slot before a rollback can no longer need it.
        self.secrets_by_ref.len()
            + usize::from(self.pending_source.as_ref().is_some_and(|p| {
                p.previous.is_some() && !self.secrets_by_ref.contains_key(&p.secret_ref)
            }))
    }

    fn ensure_settled(&self, secret_ref: &str) -> Result<(), String> {
        if self
            .pending_source
            .as_ref()
            .is_some_and(|p| p.secret_ref == secret_ref)
        {
            return Err("source credential change is pending".into());
        }
        Ok(())
    }

    fn resolve_source_write(&mut self, committed: Option<SourceWriteId>) -> bool {
        let Some(pending) = self.pending_source.take() else {
            return false;
        };
        if Some(pending.id) != committed {
            match pending.previous {
                Some(value) => self.secrets_by_ref.insert(pending.secret_ref, value),
                None => self.secrets_by_ref.remove(&pending.secret_ref),
            };
        }
        true
    }
}

fn decrypt_file(path: &Path, key: &[u8; 32]) -> Result<VaultData, String> {
    let bytes =
        crate::files::read_regular_file_bounded(path, MAX_VAULT_BYTES).map_err(|error| {
            if error.kind() == std::io::ErrorKind::InvalidData {
                "secret vault file is unsafe".to_string()
            } else {
                io_error(error)
            }
        })?;
    let plaintext = Envelope::Desktop.open(key, &bytes)?;
    serde_json::from_slice(&plaintext).map_err(|_| "secret vault payload is invalid".to_string())
}

fn validate_data(vault_data: &VaultData) -> Result<(), String> {
    if let Some(record) = vault_data.agent_message_key.as_ref() {
        record.decode()?;
    }
    if vault_data.occupied_slots() > MAX_SECRET_REFS {
        return Err("secret vault entry limit is exceeded".to_string());
    }
    if let Some(pending) = &vault_data.pending_source {
        validate_ref(&pending.secret_ref)?;
        if !pending.secret_ref.starts_with("source:")
            || pending
                .previous
                .as_ref()
                .is_some_and(|v| v.is_empty() || v.len() > MAX_SECRET_BYTES)
        {
            return Err("invalid source credential checkpoint".into());
        }
    }
    for (secret_ref, secret_value) in &vault_data.secrets_by_ref {
        validate_ref(secret_ref)?;
        if secret_value.is_empty() || secret_value.len() > MAX_SECRET_BYTES {
            return Err("secret vault contains an invalid value".to_string());
        }
    }
    Ok(())
}

fn atomic_replace(path: &Path, backup: &Path, bytes: &[u8]) -> Result<(), String> {
    let staged = stage_private_write(path, bytes).map_err(io_error)?;
    if backup.exists() {
        fs::remove_file(backup).map_err(io_error)?;
    }
    if path.exists() {
        fs::rename(path, backup).map_err(io_error)?;
    }
    if let Err(error) = staged.commit() {
        if backup.exists() {
            let _ = fs::rename(backup, path);
        }
        return Err(io_error(error));
    }
    let _ = fs::remove_file(backup);
    Ok(())
}

fn ensure_directory(path: &Path) -> Result<(), String> {
    files::ensure_real_directory(path).map_err(|error| match error {
        EnsureDirectoryError::NotRealDirectory => "secret vault directory is unsafe".to_string(),
        EnsureDirectoryError::Create(error) | EnsureDirectoryError::Inspect(error) => {
            io_error(error)
        }
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(io_error)?;
    }
    Ok(())
}

fn validate_ref(secret_ref: &str) -> Result<(), String> {
    if !zenith_relay_core::is_ascii_ref(secret_ref, 128) {
        Err("secret reference is invalid".to_string())
    } else {
        Ok(())
    }
}

fn io_error(error: std::io::Error) -> String {
    format!("secret vault I/O failed: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chacha20poly1305::{
        ChaCha20Poly1305, Nonce,
        aead::{Aead, KeyInit},
    };
    const MAGIC: &[u8; 4] = b"ZDV1";
    const NONCE_BYTES: usize = 12;

    #[test]
    fn login_draft_survives_restart_and_only_moves_with_a_durable_account_update() {
        let dir = tempfile::tempdir().unwrap();
        let key = rand::random::<[u8; 32]>();
        let account = "account:codex:fixture";
        let draft = "synthetic-unsaved-login-notes";
        let vault = Vault::open(dir.path(), key).unwrap();
        vault.save(LOGIN_DRAFT, draft).unwrap();
        let bytes = fs::read(&vault.path).unwrap();
        assert!(!bytes.windows(draft.len()).any(|w| w == draft.as_bytes()));
        drop(vault);

        let vault = Vault::open(dir.path(), key).unwrap();
        assert_eq!(vault.load(LOGIN_DRAFT).unwrap().as_deref(), Some(draft));
        let attach = |expected| vault.attach_login_draft(expected, account, "new".into());
        assert!(attach(draft).is_err());
        vault.save(account, "original").unwrap();
        assert!(attach("old").is_err());
        fs::create_dir(&vault.backup_path).unwrap();
        assert!(attach(draft).is_err());
        assert_eq!(vault.load(account).unwrap().as_deref(), Some("original"));
        assert_eq!(vault.load(LOGIN_DRAFT).unwrap().as_deref(), Some(draft));
        fs::remove_dir(&vault.backup_path).unwrap();
        drop(vault);

        let vault = Vault::open(dir.path(), key).unwrap();
        assert_eq!(vault.load(account).unwrap().as_deref(), Some("original"));
        vault
            .attach_login_draft(draft, account, "new".into())
            .unwrap();
        drop(vault);
        let vault = Vault::open(dir.path(), key).unwrap();
        assert_eq!(vault.load(account).unwrap().as_deref(), Some("new"));
        assert!(vault.load(LOGIN_DRAFT).unwrap().is_none());
    }

    #[test]
    fn diagnostic_vault_reads_do_not_create_recover_or_change_files() {
        let root = crate::files::test_temp_root("vault-diagnostic-read");
        let key = rand::random::<[u8; 32]>();
        let vault = Vault::open(&root, key).unwrap();
        vault.save("proxy:pool", "synthetic-proxy-data").unwrap();
        let path = root.join("secrets.enc");
        let bytes = fs::read(&path).unwrap();
        assert_eq!(
            Vault::read_secret(&root, key, "proxy:pool")
                .unwrap()
                .as_deref(),
            Some("synthetic-proxy-data")
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(Vault::read_secret(&root, key, "missing").unwrap().is_none());
        fs::rename(&path, root.join("secrets.enc.bak")).unwrap();
        assert!(Vault::read_secret(&root, key, "proxy:pool").is_err());
        assert!(!path.exists());
        assert_eq!(fs::read(root.join("secrets.enc.bak")).unwrap(), bytes);
        let missing = root.join("missing");
        assert!(Vault::read_secret(&missing, key, "proxy:pool").is_err());
        assert!(!missing.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn blocked_backup_preserves_vault_and_discards_staged_bytes() {
        let root = crate::files::test_temp_root("vault-backup-blocked");
        let vault = Vault::open(&root, rand::random::<[u8; 32]>()).unwrap();
        vault.save("source:example", "original").unwrap();
        let before = fs::read(&vault.path).unwrap();
        fs::create_dir(&vault.backup_path).unwrap();

        assert!(vault.save("source:example", "replacement").is_err());
        assert_eq!(
            vault.load("source:example").unwrap().as_deref(),
            Some("original")
        );
        assert_eq!(fs::read(&vault.path).unwrap(), before);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);

        fs::remove_dir(&vault.backup_path).unwrap();
        vault.save("source:example", "replacement").unwrap();
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn partner_refresh_marker_is_durable_and_never_overwrites_a_newer_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let key = rand::random::<[u8; 32]>();
        let slot = "source:fixture";
        let vault = Vault::open(dir.path(), key).unwrap();
        vault.save(slot, "before").unwrap();
        vault.mark_refresh(slot, "before", "claimed").unwrap();
        drop(vault);
        let vault = Vault::open(dir.path(), key).unwrap();
        assert_eq!(vault.load(slot).unwrap().as_deref(), Some("claimed"));
        assert!(vault.mark_refresh(slot, "before", "replay").is_err());
        vault.mark_refresh(slot, "claimed", "before").unwrap();
        drop(vault);
        let vault = Vault::open(dir.path(), key).unwrap();
        assert_eq!(vault.load(slot).unwrap().as_deref(), Some("before"));
        vault.mark_refresh(slot, "before", "claimed").unwrap();
        vault.save(slot, "new-sign-in").unwrap();
        assert!(vault.mark_refresh(slot, "claimed", "late").is_err());
        assert_eq!(vault.load(slot).unwrap().as_deref(), Some("new-sign-in"));
    }

    #[test]
    fn interrupted_source_checkpoint_retries_cleanup_with_the_sqlite_decision() {
        const SLOT: &str = "source:fixture";
        for commit in [false, true] {
            let root = crate::files::test_temp_root("source-vault-recovery");
            let key = rand::random::<[u8; 32]>();
            let vault = Vault::open(&root, key).unwrap();
            let id = [4; 16];
            let decision = commit.then_some(id);
            let expected = if commit { "new" } else { "old" };
            vault.save(SLOT, "old").unwrap();
            vault.save("source:neighbor", "intact").unwrap();
            let before = fs::read(&vault.path).unwrap();
            fs::create_dir(&vault.backup_path).unwrap();
            assert!(
                vault
                    .stage_source_write(id, SLOT, Some("old"), Some("new"))
                    .is_err()
            );
            assert_eq!(vault.load(SLOT).unwrap().as_deref(), Some("old"));
            assert_eq!(fs::read(&vault.path).unwrap(), before);
            fs::remove_dir(&vault.backup_path).unwrap();
            vault
                .stage_source_write(id, SLOT, Some("old"), Some("new"))
                .unwrap();
            assert!(vault.save(SLOT, "wrong").is_err());
            assert!(vault.delete(SLOT).is_err());
            let staged = fs::read(&vault.path).unwrap();
            fs::create_dir(&vault.backup_path).unwrap();
            assert!(vault.resolve_source_write(decision).is_err());
            assert_eq!(vault.load(SLOT).unwrap().as_deref(), Some(expected));
            assert_eq!(fs::read(&vault.path).unwrap(), staged);
            assert!(Vault::read_secret(&root, key, SLOT).is_err());
            assert_eq!(
                Vault::read_secret(&root, key, "source:neighbor")
                    .unwrap()
                    .as_deref(),
                Some("intact")
            );
            fs::remove_dir(&vault.backup_path).unwrap();
            drop(vault);
            let recovered = Vault::open(&root, key).unwrap();
            recovered.resolve_source_write(decision).unwrap();
            recovered.resolve_source_write(None).unwrap();
            assert_eq!(
                Vault::read_secret(&root, key, SLOT).unwrap().as_deref(),
                Some(expected)
            );
            drop(recovered);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn oversized_vault_is_rejected_without_replacing_the_file() {
        let root = crate::files::test_temp_root("vault-size");
        let path = root.join("secrets.enc");
        fs::File::create(&path)
            .unwrap()
            .set_len(MAX_VAULT_BYTES + 1)
            .unwrap();
        let error = Vault::open(&root, [3; 32]).err().unwrap();
        assert_eq!(error, "secret vault file is unsafe");
        assert_eq!(fs::metadata(&path).unwrap().len(), MAX_VAULT_BYTES + 1);
        assert!(!root.join("secrets.enc.bak").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn vault_rejects_envelope_overflow_without_overwriting_existing_secrets() {
        let root = crate::files::test_temp_root("vault-envelope");
        let vault = Vault::open(&root, [3; 32]).unwrap();
        vault
            .save("source:existing", "synthetic-existing-secret")
            .unwrap();
        let original = fs::read(root.join("secrets.enc")).unwrap();
        let mut candidate = VaultData::default();
        for index in 0..MAX_VAULT_BYTES as usize / MAX_SECRET_BYTES {
            candidate
                .secrets_by_ref
                .insert(format!("source:size-{index}"), "x".repeat(MAX_SECRET_BYTES));
        }
        let encoded_len = serde_json::to_vec(&candidate).unwrap().len();
        let trim = encoded_len - (MAX_VAULT_BYTES as usize - 1);
        candidate
            .secrets_by_ref
            .get_mut("source:size-0")
            .unwrap()
            .truncate(MAX_SECRET_BYTES - trim);
        validate_data(&candidate).unwrap();
        assert_eq!(
            serde_json::to_vec(&candidate).unwrap().len() as u64,
            MAX_VAULT_BYTES - 1
        );

        let result = vault.persist(&candidate);
        let preserved = fs::read(root.join("secrets.enc")).unwrap() == original;
        drop(vault);
        let can_reopen = Vault::open(&root, [3; 32]).is_ok();
        fs::remove_dir_all(root).unwrap();
        assert!(
            result.is_err(),
            "an encrypted file beyond the read limit must never be published"
        );
        assert!(
            preserved,
            "failed writes must preserve the existing encrypted vault"
        );
        assert!(
            can_reopen,
            "a failed save must not make the existing vault unreadable"
        );
    }

    #[test]
    fn agent_message_key_survives_reopen_backup_and_generic_secret_changes() {
        let root = crate::files::test_temp_root("agent-key");
        let vault = Vault::open(&root, [3; 32]).unwrap();
        vault
            .save("source:synthetic", "synthetic-provider-secret")
            .unwrap();
        assert!(vault.lock().unwrap().agent_message_key.is_none());
        let key = vault.agent_message_key().unwrap();
        let bytes = fs::read(root.join("secrets.enc")).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains(&URL_SAFE_NO_PAD.encode(key)));
        vault
            .save("account:synthetic", "synthetic-account-secret")
            .unwrap();
        vault.delete("source:synthetic").unwrap();
        assert_eq!(vault.secret_refs().unwrap(), ["account:synthetic"]);
        drop(vault);
        let reopened = Vault::open(&root, [3; 32]).unwrap();
        assert_eq!(reopened.agent_message_key().unwrap(), key);
        reopened.delete("account:synthetic").unwrap();
        drop(reopened);
        fs::rename(root.join("secrets.enc"), root.join("secrets.enc.bak")).unwrap();
        assert_eq!(
            Vault::open(&root, [3; 32])
                .unwrap()
                .agent_message_key()
                .unwrap(),
            key
        );
        let other_root = crate::files::test_temp_root("agent-key-other");
        assert_ne!(
            Vault::open(&other_root, [3; 32])
                .unwrap()
                .agent_message_key()
                .unwrap(),
            key
        );
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(other_root).unwrap();
    }

    #[test]
    fn competing_agent_message_key_initializers_return_one_durable_key() {
        let root = crate::files::test_temp_root("agent-key-race");
        let vault = std::sync::Arc::new(Vault::open(&root, [3; 32]).unwrap());
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let threads = (0..8)
            .map(|_| {
                let vault = vault.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    vault.agent_message_key().unwrap()
                })
            })
            .collect::<Vec<_>>();
        let keys = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect::<Vec<_>>();
        assert!(keys.iter().all(|key| key == &keys[0]));
        drop(vault);
        assert_eq!(
            Vault::open(&root, [3; 32])
                .unwrap()
                .agent_message_key()
                .unwrap(),
            keys[0]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn initialized_agent_message_key_corruption_never_generates_a_replacement() {
        for record in [
            serde_json::Value::Null,
            serde_json::json!({}),
            serde_json::json!({"version":1}),
            serde_json::json!({"version":1,"key":"invalid"}),
            serde_json::json!({"version":2,"key":URL_SAFE_NO_PAD.encode([7;32])}),
        ] {
            let root = crate::files::test_temp_root("relay-agent-key-invalid");
            let payload =
                serde_json::to_vec(&serde_json::json!({"values":{},"agent_message_key":record}))
                    .unwrap();
            let cipher = ChaCha20Poly1305::new((&[3; 32]).into());
            let nonce = Nonce::from([4; NONCE_BYTES]);
            let ciphertext = cipher.encrypt(&nonce, payload.as_ref()).unwrap();
            let mut bytes = MAGIC.to_vec();
            bytes.extend_from_slice(nonce.as_slice());
            bytes.extend_from_slice(&ciphertext);
            fs::write(root.join("secrets.enc"), &bytes).unwrap();
            assert!(Vault::open(&root, [3; 32]).is_err());
            assert_eq!(fs::read(root.join("secrets.enc")).unwrap(), bytes);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn unavailable_agent_message_key_persistence_returns_no_volatile_key() {
        let fixture = crate::files::test_temp_root("agent-key-io");
        let root = fixture.join("vault");
        let vault = Vault::open(&root, [3; 32]).unwrap();
        fs::remove_dir(&root).unwrap();
        fs::write(&root, "synthetic-unavailable-directory").unwrap();
        assert!(vault.agent_message_key().is_err());
        assert!(vault.lock().unwrap().agent_message_key.is_none());
        fs::remove_file(&root).unwrap();
        fs::create_dir(&root).unwrap();
        let key = vault.agent_message_key().unwrap();
        drop(vault);
        assert_eq!(
            Vault::open(&root, [3; 32])
                .unwrap()
                .agent_message_key()
                .unwrap(),
            key
        );
        fs::remove_dir_all(fixture).unwrap();
    }

    #[test]
    fn vault_encrypts_large_values_and_recovers_backup() {
        let root = crate::files::test_temp_root("vault");
        let value = "synthetic-large-secret".repeat(8_192);
        let vault = Vault::open(&root, [3; 32]).unwrap();
        vault.save("import-session:test", &value).unwrap();
        let bytes = fs::read(root.join("secrets.enc")).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("synthetic-large-secret"));
        drop(vault);

        let reopened = Vault::open(&root, [3; 32]).unwrap();
        assert_eq!(reopened.secret_refs().unwrap(), ["import-session:test"]);
        assert!(reopened.contains("import-session:test").unwrap());
        assert!(!reopened.contains("import-session:missing").unwrap());
        assert_eq!(
            reopened.load("import-session:test").unwrap().as_deref(),
            Some(value.as_str())
        );
        drop(reopened);
        fs::rename(root.join("secrets.enc"), root.join("secrets.enc.bak")).unwrap();
        assert_eq!(
            Vault::open(&root, [3; 32])
                .unwrap()
                .load("import-session:test")
                .unwrap()
                .as_deref(),
            Some(value.as_str())
        );
        assert!(Vault::open(&root, [4; 32]).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
