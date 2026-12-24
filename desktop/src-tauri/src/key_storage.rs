mod chunks;
pub(crate) mod native;

#[cfg(not(test))]
use native as keyring;

use chunks::{
    CHUNK_UTF16_UNITS, MANIFEST_PREFIX, MANIFEST_VERSION, MAX_CHUNKS, SecretManifest, chunk_user,
    decode_manifest, delete_manifest_chunks, delete_manifest_chunks_result, encode_manifest,
    sha256_hex, split_secret,
};
use std::{
    sync::{Mutex, MutexGuard, OnceLock},
    thread,
    time::Duration,
};

#[cfg(test)]
use std::collections::HashMap;

#[cfg(test)]
type TestKeyring = HashMap<(String, String), String>;

const KEYRING_SERVICE: &str = crate::storage_paths::directory_name(false, cfg!(debug_assertions));
const LEGACY_KEYRING_SERVICE: &str = "Zenith Codex";
const KEYRING_USER: &str = "api-key";
const READBACK_ATTEMPTS: usize = 3;
const READBACK_DELAY: Duration = Duration::from_millis(20);

pub fn load_saved_app_key() -> Option<String> {
    load_named_secret(KEYRING_USER)
}

pub fn save_named_secret(user: &str, secret_value: &str) -> Result<(), String> {
    let _guard = keyring_guard()?;
    save_to_service(KEYRING_SERVICE, user, secret_value)
}

pub fn load_named_secret(user: &str) -> Option<String> {
    load_named_secret_result(user).ok().flatten()
}

pub fn load_named_secret_result(user: &str) -> Result<Option<String>, String> {
    let _guard = keyring_guard()?;
    if let Some(secret_value) = load_secret_from_service(KEYRING_SERVICE, user)? {
        return Ok(Some(secret_value));
    }

    if cfg!(debug_assertions) {
        return Ok(None);
    }
    let Some(legacy_secret) = load_secret_from_service(LEGACY_KEYRING_SERVICE, user)? else {
        return Ok(None);
    };
    if save_to_service(KEYRING_SERVICE, user, &legacy_secret).is_ok() {
        let _ = delete_secret_from_service(LEGACY_KEYRING_SERVICE, user);
    }
    Ok(Some(legacy_secret))
}

pub(crate) fn load_named_secret_read_only(user: &str) -> Result<Option<String>, String> {
    let _guard = keyring_guard()?;
    if let Some(secret) = load_secret_from_service(KEYRING_SERVICE, user)? {
        return Ok(Some(secret));
    }
    if cfg!(debug_assertions) {
        return Ok(None);
    }
    load_secret_from_service(LEGACY_KEYRING_SERVICE, user)
}

pub fn delete_named_secret_result(user: &str) -> Result<(), String> {
    let _guard = keyring_guard()?;
    let current_keyring_result = delete_secret_from_service(KEYRING_SERVICE, user);
    if cfg!(debug_assertions) {
        return current_keyring_result;
    }
    let legacy_keyring_result = delete_secret_from_service(LEGACY_KEYRING_SERVICE, user);
    current_keyring_result.and(legacy_keyring_result)
}

fn keyring_guard() -> Result<MutexGuard<'static, ()>, String> {
    static KEYRING_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    KEYRING_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| "Secret storage is locked after an internal error".to_string())
}

#[cfg(not(test))]
fn keyring_entry_for_service(service: &str, user: &str) -> Result<keyring::Entry, String> {
    keyring::entry(service, user)
        .map_err(|error| format!("Could not open OS secret storage: {error}"))
}

fn save_to_service(service: &str, user: &str, secret_value: &str) -> Result<(), String> {
    let previous_raw = load_raw_from_service(service, user)?;
    let previous_manifest = previous_raw
        .as_deref()
        .and_then(|stored| decode_manifest(stored).ok());

    if secret_value.encode_utf16().count() <= CHUNK_UTF16_UNITS {
        set_password(service, user, secret_value)?;
        if let Err(error) = verify_saved_secret(service, user, secret_value) {
            restore_raw_secret(service, user, previous_raw.as_deref())?;
            return Err(error);
        }
        if let Some(manifest) = previous_manifest {
            delete_manifest_chunks(service, user, &manifest);
        }
        return Ok(());
    }

    let chunks = split_secret(secret_value);
    if chunks.len() > MAX_CHUNKS {
        return Err("Secret exceeds the OS protected-storage limit".to_string());
    }

    let generation = uuid::Uuid::new_v4().simple().to_string();
    let mut written_users: Vec<String> = Vec::with_capacity(chunks.len());
    for (index, chunk) in chunks.iter().enumerate() {
        let chunk_user = chunk_user(user, &generation, index);
        if let Err(error) = set_password(service, &chunk_user, chunk) {
            for written_user in written_users {
                let _ = delete_from_service(service, &written_user);
            }
            return Err(error);
        }
        written_users.push(chunk_user);
    }

    let manifest = SecretManifest {
        version: MANIFEST_VERSION,
        generation,
        count: chunks.len(),
        sha256: sha256_hex(secret_value.as_bytes()),
    };
    let encoded = encode_manifest(&manifest)?;
    if let Err(error) = set_password(service, user, &encoded) {
        for written_user in written_users {
            let _ = delete_from_service(service, &written_user);
        }
        return Err(error);
    }
    if let Err(error) = verify_saved_secret(service, user, secret_value) {
        let restore = restore_raw_secret(service, user, previous_raw.as_deref());
        delete_manifest_chunks(service, user, &manifest);
        restore?;
        return Err(error);
    }

    if let Some(previous_manifest) = previous_manifest {
        delete_manifest_chunks(service, user, &previous_manifest);
    }
    Ok(())
}

fn verify_saved_secret(service: &str, user: &str, expected: &str) -> Result<(), String> {
    let mut last_error = None;
    for attempt in 0..READBACK_ATTEMPTS {
        if attempt > 0 {
            thread::sleep(READBACK_DELAY);
        }
        match load_secret_from_service(service, user) {
            Ok(Some(stored_secret)) if stored_secret == expected => return Ok(()),
            Ok(_) => last_error = None,
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| "Could not verify the saved secret in OS storage".to_string()))
}

fn restore_raw_secret(
    service: &str,
    user: &str,
    previous_secret: Option<&str>,
) -> Result<(), String> {
    match previous_secret {
        Some(previous_secret) => set_password(service, user, previous_secret),
        None => delete_from_service(service, user),
    }
}

fn load_secret_from_service(service: &str, user: &str) -> Result<Option<String>, String> {
    let Some(stored) = load_raw_from_service(service, user)? else {
        return Ok(None);
    };
    if !stored.starts_with(MANIFEST_PREFIX) {
        let secret_text = stored.trim().to_string();
        return Ok((!secret_text.is_empty()).then_some(secret_text));
    }

    let manifest = decode_manifest(&stored)?;
    let mut reassembled_secret = String::new();
    for index in 0..manifest.count {
        let chunk_user = chunk_user(user, &manifest.generation, index);
        let Some(chunk) = load_raw_from_service(service, &chunk_user)? else {
            return Err("Protected secret is damaged: a fragment is missing".to_string());
        };
        reassembled_secret.push_str(&chunk);
    }
    if sha256_hex(reassembled_secret.as_bytes()) != manifest.sha256 {
        return Err("Protected secret is damaged: checksum mismatch".to_string());
    }
    Ok(Some(reassembled_secret))
}

fn delete_secret_from_service(service: &str, user: &str) -> Result<(), String> {
    let manifest = load_raw_from_service(service, user)?
        .as_deref()
        .and_then(|stored| decode_manifest(stored).ok());
    delete_from_service(service, user)?;
    if let Some(manifest) = manifest {
        delete_manifest_chunks_result(service, user, &manifest)?;
    }
    Ok(())
}

#[cfg(not(test))]
fn set_password(service: &str, user: &str, secret_value: &str) -> Result<(), String> {
    keyring_entry_for_service(service, user)?
        .set_password(secret_value)
        .map_err(|err| format!("Could not save the secret in OS storage: {err}"))
}

#[cfg(test)]
fn set_password(service: &str, user: &str, secret_value: &str) -> Result<(), String> {
    test_keyring()?.insert(
        (service.to_string(), user.to_string()),
        secret_value.to_string(),
    );
    Ok(())
}

#[cfg(not(test))]
fn load_raw_from_service(service: &str, user: &str) -> Result<Option<String>, String> {
    match keyring_entry_for_service(service, user)?.get_password() {
        Ok(secret_value) => Ok(Some(secret_value)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(format!(
            "Could not read the secret from OS storage: {error}"
        )),
    }
}

#[cfg(test)]
fn load_raw_from_service(service: &str, user: &str) -> Result<Option<String>, String> {
    Ok(test_keyring()?
        .get(&(service.to_string(), user.to_string()))
        .cloned())
}

#[cfg(not(test))]
fn delete_from_service(service: &str, user: &str) -> Result<(), String> {
    match keyring_entry_for_service(service, user)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(format!(
            "Could not delete the secret from OS storage: {error}"
        )),
    }
}

#[cfg(test)]
fn delete_from_service(service: &str, user: &str) -> Result<(), String> {
    test_keyring()?.remove(&(service.to_string(), user.to_string()));
    Ok(())
}

#[cfg(test)]
fn test_keyring() -> Result<MutexGuard<'static, TestKeyring>, String> {
    static TEST_KEYRING: OnceLock<Mutex<TestKeyring>> = OnceLock::new();
    TEST_KEYRING
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .map_err(|_| "test keyring lock is unavailable".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_keyring_reads_preserve_legacy_entries_without_migration() {
        let user = "synthetic-readonly-diagnostic";
        save_to_service(LEGACY_KEYRING_SERVICE, user, "synthetic-secret").unwrap();
        assert_eq!(
            load_named_secret_read_only(user).unwrap().as_deref(),
            (!cfg!(debug_assertions)).then_some("synthetic-secret")
        );
        if cfg!(debug_assertions) {
            assert_ne!(KEYRING_SERVICE, "Zenith Relay");
            assert!(load_named_secret_result(user).unwrap().is_none());
            delete_named_secret_result(user).unwrap();
        }
        assert!(
            load_secret_from_service(KEYRING_SERVICE, user)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            load_secret_from_service(LEGACY_KEYRING_SERVICE, user)
                .unwrap()
                .as_deref(),
            Some("synthetic-secret")
        );
        delete_secret_from_service(LEGACY_KEYRING_SERVICE, user).unwrap();
    }

    #[test]
    fn chunks_respect_utf16_limit_and_preserve_unicode() {
        let secret_value = format!("{}{}{}", "a".repeat(1023), "😀", "b".repeat(2048));
        let chunks = split_secret(&secret_value);

        assert_eq!(chunks.concat(), secret_value);
        assert!(
            chunks
                .iter()
                .all(|chunk| chunk.encode_utf16().count() <= CHUNK_UTF16_UNITS)
        );
    }

    #[test]
    fn manifest_round_trips_and_rejects_invalid_metadata() {
        let manifest = SecretManifest {
            version: MANIFEST_VERSION,
            generation: "0123456789abcdef0123456789abcdef".to_string(),
            count: 5,
            sha256: sha256_hex(b"secret"),
        };
        let encoded = encode_manifest(&manifest).unwrap();
        let decoded = decode_manifest(&encoded).unwrap();

        assert_eq!(decoded.generation, manifest.generation);
        assert_eq!(decoded.count, manifest.count);
        assert_eq!(decoded.sha256, manifest.sha256);

        let invalid = encoded.replace("\"count\":5", "\"count\":0");
        assert!(decode_manifest(&invalid).is_err());
    }
}
