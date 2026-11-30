use crate::local_pool::error::{LocalPoolError, Result};
use age::secrecy::SecretString;
use std::sync::Mutex;
use zenith_relay_core::accounts::MAX_IMPORT_BYTES;
use zeroize::Zeroizing;

// One password operation at a time. A file cannot choose an unbounded scrypt cost.
static ACTIVE: Mutex<()> = Mutex::new(());
const LOG_N: u8 = 17;
pub(super) const MAX_FILE_BYTES: usize = MAX_IMPORT_BYTES + 16 * 1024;

pub(super) fn export_password(value: String) -> Result<SecretString> {
    let value = Zeroizing::new(value);
    if value.len() > 1024 || value.trim().chars().count() < 12 {
        return Err(LocalPoolError::invalid_state(
            "use a file password of at least 12 characters and at most 1024 bytes",
        ));
    }
    Ok(SecretString::from(value.as_str()))
}

fn lock() -> Result<std::sync::MutexGuard<'static, ()>> {
    ACTIVE
        .try_lock()
        .map_err(|_| LocalPoolError::invalid_state("another protected file is being processed"))
}

pub(in crate::local_pool) fn encrypt(text: &[u8], password: SecretString) -> Result<Vec<u8>> {
    let _guard = lock()?;
    let mut recipient = age::scrypt::Recipient::new(password);
    recipient.set_work_factor(LOG_N);
    age::encrypt(&recipient, text)
        .map_err(|_| LocalPoolError::invalid_state("could not protect the export"))
}

pub(super) fn decrypt(bytes: &[u8], password: SecretString) -> Result<Vec<u8>> {
    let invalid =
        || LocalPoolError::invalid_state("incorrect file password or invalid protected export");
    if bytes.len() > MAX_FILE_BYTES {
        return Err(invalid());
    }
    let _guard = lock()?;
    let mut identity = age::scrypt::Identity::new(password);
    identity.set_max_work_factor(LOG_N);
    let text = age::decrypt(&identity, bytes).map_err(|_| invalid())?;
    if text.len() > MAX_IMPORT_BYTES {
        return Err(invalid());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_export_authenticates_before_import() {
        let nonce = uuid::Uuid::new_v4();
        let password =
            |label| export_password(format!("transfer-fixture-{label}-{nonce}")).unwrap();
        let json = br#"{"format":"zenith","version":1,"accounts":[]}"#;
        let encrypted = encrypt(json, password("valid")).unwrap();
        assert!(encrypted.starts_with(b"age-encryption.org/v1\n"));
        assert!(!encrypted.windows(8).any(|w| w == b"accounts"));
        assert_eq!(decrypt(&encrypted, password("valid")).unwrap(), json);
        assert!(decrypt(&encrypted, password("wrong")).is_err());
        let mut modified = encrypted;
        *modified.last_mut().unwrap() ^= 1;
        assert!(decrypt(&modified, password("valid")).is_err());
        assert!(export_password("short".into()).is_err());
    }
}
