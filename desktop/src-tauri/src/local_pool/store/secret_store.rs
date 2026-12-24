use super::vault::{LOGIN_DRAFT, SourceWriteId, Vault};
use crate::{
    key_storage::{delete_named_secret_result, load_named_secret_result, save_named_secret},
    local_pool::error::{ErrorCode, LocalPoolError, Result},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::Rng;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

const SECRET_PREFIX: &str = "local-pool:";
const HASHED_SECRET_PREFIX: &str = "lp:";
const VAULT_KEY_USER: &str = "local-vault-master-key-v1";
const KEYRING_MIGRATION_MARKER: &str = "keyring-v1.complete";

struct ConfiguredVault {
    root: PathBuf,
    vault: Vault,
}

static VAULT: OnceLock<ConfiguredVault> = OnceLock::new();
static INITIALIZE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static SECRET_GENERATION: AtomicU64 = AtomicU64::new(1);

pub fn generation() -> u64 {
    SECRET_GENERATION.load(Ordering::Acquire)
}

// The draft has no legacy keyring entry and does not change runtime
// credentials until it is attached to a saved account.
fn draft_vault() -> Result<&'static Vault> {
    VAULT
        .get()
        .map(|configured| &configured.vault)
        .ok_or_else(|| {
            LocalPoolError::new(
                ErrorCode::SecretStoreUnavailable,
                "local vault is unavailable",
            )
        })
}

pub(in crate::local_pool) fn load_login_draft() -> Result<Option<String>> {
    draft_vault()?.load(LOGIN_DRAFT).map_err(vault_error)
}

pub(in crate::local_pool) fn save_login_draft(value: Option<&str>) -> Result<()> {
    let vault = draft_vault()?;
    match value {
        Some(value) => vault.save(LOGIN_DRAFT, value),
        None => vault.delete(LOGIN_DRAFT).map(|_| ()),
    }
    .map_err(vault_error)
}

pub(in crate::local_pool) fn attach_login_draft(
    expected_draft: &str,
    account_ref: &str,
    credentials: String,
) -> Result<()> {
    draft_vault()?
        .attach_login_draft(expected_draft, account_ref, credentials)
        .map_err(vault_error)?;
    bump_generation();
    Ok(())
}

pub(in crate::local_pool) fn reconcile_source_write(
    root: &Path,
    committed: Option<SourceWriteId>,
) -> Result<()> {
    if let Some(configured) = VAULT.get() {
        if configured.root != canonical_root(root)? {
            return Err(LocalPoolError::invalid_state(
                "source vault belongs to another directory",
            ));
        }
        configured
            .vault
            .resolve_source_write(committed)
            .map_err(vault_error)?;
    }
    Ok(())
}

/// Called with the setup and store guards held. A cancelled gateway restart
/// may have left an already committed checkpoint; settle it before staging.
pub(in crate::local_pool) fn stage_source_write(
    committed: Option<SourceWriteId>,
    secret_ref: &str,
    previous: Option<&str>,
    next: Option<&str>,
) -> Result<SourceWriteId> {
    let id = *uuid::Uuid::new_v4().as_bytes();
    let Some(configured) = VAULT.get() else {
        // Unit-test stores have no global vault. Production always initializes
        // it before opening DesktopState; do not allow an unjournaled write.
        #[cfg(test)]
        {
            write_test_slot(secret_ref, next)?;
            return Ok(id);
        }
        #[cfg(not(test))]
        return Err(LocalPoolError::new(
            ErrorCode::SecretStoreUnavailable,
            "source changes require the initialized vault",
        ));
    };
    configured
        .vault
        .resolve_source_write(committed)
        .map_err(vault_error)?;
    // load() already migrated any legacy entry. A leftover must not
    // resurrect a credential on deletion or after a rolled back creation.
    delete_keyring_secret(secret_ref)?;
    configured
        .vault
        .stage_source_write(id, secret_ref, previous, next)
        .map_err(vault_error)?;
    bump_generation();
    Ok(id)
}

/// A rotating refresh changes the vault only. Never fabricate a committed
/// SQLite write ID to persist this fence.
pub(in crate::local_pool) fn mark_refresh(
    committed: Option<SourceWriteId>,
    secret_ref: &str,
    expected: &str,
    marked: &str,
) -> Result<()> {
    let configured = VAULT
        .get()
        .ok_or_else(|| LocalPoolError::invalid_state("refresh requires the initialized vault"))?;
    configured
        .vault
        .resolve_source_write(committed)
        .map_err(vault_error)?;
    delete_keyring_secret(secret_ref)?;
    configured
        .vault
        .mark_refresh(secret_ref, expected, marked)
        .map_err(vault_error)?;
    bump_generation();
    Ok(())
}

pub(in crate::local_pool) fn finish_source_write(
    id: SourceWriteId,
    committed: Option<SourceWriteId>,
    _secret_ref: &str,
    _previous: Option<&str>,
) -> Result<()> {
    if let Some(configured) = VAULT.get() {
        let result = configured.vault.resolve_source_write(committed);
        if Some(id) != committed {
            bump_generation();
        }
        result.map_err(|_| {
            LocalPoolError::new(
                ErrorCode::RecoveryRequired,
                "could not finalize the source credential checkpoint",
            )
        })?;
    }
    #[cfg(test)]
    if VAULT.get().is_none() && Some(id) != committed {
        write_test_slot(_secret_ref, _previous)?;
    }
    Ok(())
}

#[cfg(test)]
fn write_test_slot(secret_ref: &str, value: Option<&str>) -> Result<()> {
    match value {
        Some(value) => save(secret_ref, value),
        None => delete(secret_ref),
    }
}

pub(in crate::local_pool) fn cleanup_created_secret(
    secret_ref: &str,
    cause: &LocalPoolError,
) -> Result<()> {
    delete(secret_ref).map_err(|cleanup| {
        LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            format!(
                "{}; secret cleanup failed: {}",
                cause.message, cleanup.message
            ),
        )
    })
}

fn bump_generation() {
    SECRET_GENERATION.fetch_add(1, Ordering::Release);
}

pub fn initialize(vault_root: &Path, migration_root: &Path) -> Result<()> {
    let _guard = INITIALIZE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| LocalPoolError::new(ErrorCode::Io, "secret vault lock is unavailable"))?;
    let root = canonical_root(vault_root)?;
    let migration_root = canonical_root(migration_root)?;
    if let Some(configured) = VAULT.get() {
        return if configured.root == root {
            Ok(())
        } else {
            Err(LocalPoolError::new(
                ErrorCode::InvalidState,
                "secret vault is already initialized for another data directory",
            ))
        };
    }

    let key = load_or_create_vault_key(&root)?;
    let vault = Vault::open(&root, key).map_err(|message| {
        LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            format!("failed to open encrypted secret vault: {message}"),
        )
    })?;
    migrate_legacy_keyring_once(&migration_root, &vault)?;
    VAULT
        .set(ConfiguredVault { root, vault })
        .map_err(|_| LocalPoolError::new(ErrorCode::Io, "failed to initialize secret vault"))
}

pub fn save(secret_ref: &str, secret_value: &str) -> Result<()> {
    validate_secret_ref(secret_ref)?;
    if secret_value.trim().is_empty() {
        return Err(LocalPoolError::new(
            ErrorCode::InvalidState,
            "secret value must not be empty",
        ));
    }
    if let Some(configured) = VAULT.get() {
        configured
            .vault
            .save(secret_ref, secret_value)
            .map_err(vault_error)?;
        let _ = delete_keyring_secret(secret_ref);
        bump_generation();
        return Ok(());
    }
    save_keyring_secret(secret_ref, secret_value)?;
    bump_generation();
    Ok(())
}

pub(in crate::local_pool) fn agent_message_key(vault_root: &Path) -> Result<[u8; 32]> {
    configured_agent_message_key(VAULT.get(), vault_root)
}

/// One dedicated envelope key, never the vault or messaging master key.
/// Reopening a journal must not create a replacement for a lost key.
pub(in crate::local_pool) fn profile_journal_key(create: bool) -> Result<[u8; 32]> {
    envelope_key("profile:journal:key:v1", create)
}

pub(in crate::local_pool) fn oauth_pending_key(create: bool) -> Result<[u8; 32]> {
    envelope_key("oauth:pending:key:v1", create)
}

fn envelope_key(slot: &str, create: bool) -> Result<[u8; 32]> {
    #[cfg(test)]
    if VAULT.get().is_none() {
        // Unit-test keyrings are process-local. Use the same synthetic key
        // across test children without touching the user's system keyring.
        return Ok(if slot == "profile:journal:key:v1" {
            [0x47; 32]
        } else {
            [0x53; 32]
        });
    }
    let _guard = INITIALIZE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| LocalPoolError::invalid_state("protected file lock unavailable"))?;
    let vault = &VAULT
        .get()
        .ok_or_else(|| LocalPoolError::invalid_state("protected file requires the local vault"))?
        .vault;
    if let Some(value) = vault.load(slot).map_err(vault_error)? {
        return decode_vault_key(&value);
    }
    if !create {
        return Err(LocalPoolError::invalid_state(
            "protected file key is missing",
        ));
    }
    let mut key = [0; 32];
    rand::rng().fill_bytes(&mut key);
    vault
        .save(slot, &URL_SAFE_NO_PAD.encode(key))
        .map_err(vault_error)?;
    Ok(key)
}

fn configured_agent_message_key(
    configured: Option<&ConfiguredVault>,
    vault_root: &Path,
) -> Result<[u8; 32]> {
    let configured = configured.ok_or_else(|| {
        LocalPoolError::new(
            ErrorCode::SecretStoreUnavailable,
            "agent-message key requires the initialized protected vault",
        )
    })?;
    if configured.root != canonical_root(vault_root)? {
        return Err(LocalPoolError::new(
            ErrorCode::InvalidState,
            "agent-message key belongs to another data directory",
        ));
    }
    configured.vault.agent_message_key().map_err(vault_error)
}

pub fn load(secret_ref: &str) -> Result<Option<String>> {
    validate_secret_ref(secret_ref)?;
    let Some(configured) = VAULT.get() else {
        return load_keyring_secret(secret_ref);
    };
    if let Some(vault_secret) = configured.vault.load(secret_ref).map_err(vault_error)? {
        return Ok(Some(vault_secret));
    }
    let Some(keyring_secret) = load_keyring_secret(secret_ref)? else {
        return Ok(None);
    };
    configured
        .vault
        .save(secret_ref, &keyring_secret)
        .map_err(vault_error)?;
    let _ = delete_keyring_secret(secret_ref);
    Ok(Some(keyring_secret))
}

/// Enrollment inspects other slots under the store lock. Use the already
/// open vault and leave any legacy keyring entries exactly where they are.
pub(in crate::local_pool) fn inspect_source_slot(secret_ref: &str) -> Result<Option<String>> {
    validate_secret_ref(secret_ref)?;
    if secret_ref.strip_prefix("source:").is_none_or(str::is_empty) {
        return Err(LocalPoolError::invalid_state(
            "invalid source credential reference",
        ));
    }
    if let Some(configured) = VAULT.get()
        && let Some(secret) = configured.vault.load(secret_ref).map_err(vault_error)?
    {
        return Ok(Some(secret));
    }
    read_keyring_only(secret_ref)
}

fn read_named(user: &str) -> Result<Option<String>> {
    crate::key_storage::load_named_secret_read_only(user)
        .map_err(|error| LocalPoolError::new(ErrorCode::SecretStoreUnavailable, error))
}

fn read_keyring_only(secret_ref: &str) -> Result<Option<String>> {
    if let Some(secret) = read_named(&keyring_user(secret_ref)?)? {
        return Ok(Some(secret));
    }
    read_named(&legacy_keyring_user(secret_ref)?)
}

/// Diagnostic reads must not initialize keys, migrate entries, or recover files.
pub(crate) fn load_read_only(vault_root: &Path, secret_ref: &str) -> Result<Option<String>> {
    validate_secret_ref(secret_ref)?;
    if Vault::has_persisted_data(vault_root) {
        let encoded = read_named(VAULT_KEY_USER)?.ok_or_else(|| {
            LocalPoolError::new(
                ErrorCode::RecoveryRequired,
                "existing vault master key is missing",
            )
        })?;
        if let Some(secret) =
            Vault::read_secret(vault_root, decode_vault_key(&encoded)?, secret_ref)
                .map_err(vault_error)?
        {
            return Ok(Some(secret));
        }
    }
    read_keyring_only(secret_ref)
}

/// Presence check for snapshots. A vault hit does not clone the secret.
/// Keyring leftovers stay visible, while [`load`] remains the migration path.
pub fn contains(secret_ref: &str) -> Result<bool> {
    validate_secret_ref(secret_ref)?;
    let Some(configured) = VAULT.get() else {
        return Ok(load_keyring_secret(secret_ref)?.is_some());
    };
    if configured.vault.contains(secret_ref).map_err(vault_error)? {
        return Ok(true);
    }
    Ok(load_keyring_secret(secret_ref)?.is_some())
}

fn migrate_legacy_keyring_once(migration_root: &Path, vault: &Vault) -> Result<()> {
    let marker = migration_root.join(KEYRING_MIGRATION_MARKER);
    match fs::symlink_metadata(&marker) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => return Ok(()),
        Ok(_) => {
            return Err(LocalPoolError::new(
                ErrorCode::RecoveryRequired,
                format!("keyring migration marker is unsafe: {}", marker.display()),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(LocalPoolError::new(
                ErrorCode::Io,
                format!("failed to inspect keyring migration marker: {error}"),
            ));
        }
    }
    let Ok(secret_refs) = vault.secret_refs() else {
        return Ok(());
    };
    let mut complete = true;
    for secret_ref in secret_refs {
        complete &= delete_keyring_secret(&secret_ref).is_ok();
    }
    if !complete {
        return Ok(());
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(marker)
        .map(|_| ())
        .map_err(|error| {
            LocalPoolError::new(
                ErrorCode::Io,
                format!("failed to save keyring migration marker: {error}"),
            )
        })
}

pub fn delete(secret_ref: &str) -> Result<()> {
    validate_secret_ref(secret_ref)?;
    if let Some(configured) = VAULT.get() {
        configured.vault.delete(secret_ref).map_err(vault_error)?;
        bump_generation();
        return delete_keyring_secret(secret_ref);
    }
    delete_keyring_secret(secret_ref)?;
    bump_generation();
    Ok(())
}

fn canonical_root(root: &Path) -> Result<PathBuf> {
    fs::create_dir_all(root).map_err(|error| {
        LocalPoolError::new(
            ErrorCode::Io,
            format!("failed to create local data directory: {error}"),
        )
    })?;
    let metadata = fs::symlink_metadata(root).map_err(|error| {
        LocalPoolError::new(
            ErrorCode::Io,
            format!("failed to inspect local data directory: {error}"),
        )
    })?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(LocalPoolError::new(
            ErrorCode::InvalidState,
            "local data directory is unsafe",
        ));
    }
    fs::canonicalize(root).map_err(|error| {
        LocalPoolError::new(
            ErrorCode::Io,
            format!("failed to resolve local data directory: {error}"),
        )
    })
}

fn load_or_create_vault_key(vault_root: &Path) -> Result<[u8; 32]> {
    if let Some(encoded) = load_named_secret_result(VAULT_KEY_USER)
        .map_err(|error| LocalPoolError::new(ErrorCode::SecretStoreUnavailable, error))?
    {
        return decode_vault_key(&encoded);
    }
    if Vault::has_persisted_data(vault_root) {
        return Err(LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            "encrypted secret vault exists but its system master key is missing",
        ));
    }
    let mut key = [0_u8; 32];
    rand::rng().fill_bytes(&mut key);
    save_named_secret(VAULT_KEY_USER, &URL_SAFE_NO_PAD.encode(key))
        .map_err(|error| LocalPoolError::new(ErrorCode::SecretStoreUnavailable, error))?;
    Ok(key)
}

fn decode_vault_key(encoded_key: &str) -> Result<[u8; 32]> {
    let bytes = URL_SAFE_NO_PAD.decode(encoded_key.trim()).map_err(|_| {
        LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            "encrypted secret vault master key is invalid",
        )
    })?;
    bytes.try_into().map_err(|_| {
        LocalPoolError::new(
            ErrorCode::RecoveryRequired,
            "encrypted secret vault master key has an invalid length",
        )
    })
}

fn save_keyring_secret(secret_ref: &str, secret_value: &str) -> Result<()> {
    save_named_secret(&keyring_user(secret_ref)?, secret_value)
        .map_err(|error| LocalPoolError::new(ErrorCode::SecretStoreUnavailable, error))
}

fn load_keyring_secret(secret_ref: &str) -> Result<Option<String>> {
    if let Some(current_keyring_secret) = load_named_secret_result(&keyring_user(secret_ref)?)
        .map_err(|error| LocalPoolError::new(ErrorCode::SecretStoreUnavailable, error))?
    {
        return Ok(Some(current_keyring_secret));
    }
    let legacy_user = legacy_keyring_user(secret_ref)?;
    let Some(legacy_keyring_secret) = load_named_secret_result(&legacy_user)
        .map_err(|error| LocalPoolError::new(ErrorCode::SecretStoreUnavailable, error))?
    else {
        return Ok(None);
    };
    save_keyring_secret(secret_ref, &legacy_keyring_secret)?;
    delete_named_secret_result(&legacy_user)
        .map_err(|error| LocalPoolError::new(ErrorCode::SecretStoreUnavailable, error))?;
    Ok(Some(legacy_keyring_secret))
}

fn delete_keyring_secret(secret_ref: &str) -> Result<()> {
    let primary_delete_result = delete_named_secret_result(&keyring_user(secret_ref)?);
    let legacy = delete_named_secret_result(&legacy_keyring_user(secret_ref)?);
    primary_delete_result
        .and(legacy)
        .map_err(|error| LocalPoolError::new(ErrorCode::SecretStoreUnavailable, error))
}

fn vault_error(message: String) -> LocalPoolError {
    LocalPoolError::new(ErrorCode::SecretStoreUnavailable, message)
}

fn keyring_user(secret_ref: &str) -> Result<String> {
    validate_secret_ref(secret_ref)?;
    Ok(format!(
        "{HASHED_SECRET_PREFIX}{}",
        URL_SAFE_NO_PAD.encode(Sha256::digest(secret_ref.as_bytes()))
    ))
}

fn legacy_keyring_user(secret_ref: &str) -> Result<String> {
    validate_secret_ref(secret_ref)?;
    Ok(format!("{SECRET_PREFIX}{secret_ref}"))
}

fn validate_secret_ref(secret_ref: &str) -> Result<()> {
    if !zenith_relay_core::is_ascii_ref(secret_ref, 128) {
        return Err(LocalPoolError::new(
            ErrorCode::InvalidState,
            "secret reference contains unsupported characters",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_message_key_requires_the_initialized_matching_vault_without_keyring_fallback() {
        let root = crate::files::test_temp_root("agent-key-scope");
        let other = crate::files::test_temp_root("agent-key-other-profile");
        assert!(configured_agent_message_key(None, &root).is_err());
        let configured = ConfiguredVault {
            root: canonical_root(&root).unwrap(),
            vault: Vault::open(&root, [3; 32]).unwrap(),
        };
        assert!(configured_agent_message_key(Some(&configured), &other).is_err());
        assert!(!root.join("secrets.enc").exists());
        let key = configured_agent_message_key(Some(&configured), &root).unwrap();
        assert_eq!(
            configured_agent_message_key(Some(&configured), &root).unwrap(),
            key
        );
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(other).unwrap();
    }

    #[test]
    fn secret_refs_cannot_escape_the_storage_namespace() {
        assert!(keyring_user("source:abc-123").is_ok());
        assert!(keyring_user("source:abc-123").unwrap().len() < 64);
        assert!(keyring_user("../source").is_err());
        assert!(keyring_user("").is_err());
    }

    #[test]
    fn production_length_keyring_secret_round_trips_before_vault_initialization() {
        let secret_ref = format!("account:codex:account_{}", uuid::Uuid::new_v4().simple());
        let secret = format!("{{\"tokens\":\"{}\"}}", "synthetic-secret".repeat(384));
        assert!(secret.len() >= 5 * 1024);

        save_keyring_secret(&secret_ref, &secret).unwrap();
        assert_eq!(
            load_keyring_secret(&secret_ref).unwrap().as_deref(),
            Some(secret.as_str())
        );
        delete_keyring_secret(&secret_ref).unwrap();
    }

    #[test]
    fn legacy_readable_key_is_migrated_to_the_short_key() {
        let secret_ref = format!("source:{}", uuid::Uuid::new_v4().simple());
        let legacy_user = legacy_keyring_user(&secret_ref).unwrap();
        save_named_secret(&legacy_user, "legacy-secret").unwrap();

        assert!(inspect_source_slot("account:fixture").is_err());
        assert_eq!(
            inspect_source_slot(&secret_ref).unwrap().as_deref(),
            Some("legacy-secret")
        );
        assert!(read_named(&legacy_user).unwrap().is_some());
        assert!(
            read_named(&keyring_user(&secret_ref).unwrap())
                .unwrap()
                .is_none()
        );
        assert_eq!(
            load_keyring_secret(&secret_ref).unwrap().as_deref(),
            Some("legacy-secret")
        );
        assert!(load_named_secret_result(&legacy_user).unwrap().is_none());
        delete_keyring_secret(&secret_ref).unwrap();
    }
}
