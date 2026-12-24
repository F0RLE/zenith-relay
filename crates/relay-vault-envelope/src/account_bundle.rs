//! Passphrase-protected Relay account files. The caller owns the document format.
pub use age::secrecy::SecretString;
use std::sync::Mutex;
use zeroize::Zeroizing;

// A file cannot choose an unbounded scrypt cost or run alongside another KDF.
static ACTIVE: Mutex<()> = Mutex::new(());
const LOG_N: u8 = 17;
const OVERHEAD: usize = 16 * 1024;

pub const fn max_file_bytes(document_limit: usize) -> usize {
    document_limit.saturating_add(OVERHEAD)
}

pub fn export_password(value: String) -> Result<SecretString, &'static str> {
    let value = Zeroizing::new(value);
    if value.len() > 1024 || value.trim().chars().count() < 12 {
        return Err("use a file password of at least 12 characters and at most 1024 bytes");
    }
    Ok(SecretString::from(value.as_str()))
}

fn lock() -> Result<std::sync::MutexGuard<'static, ()>, &'static str> {
    ACTIVE
        .try_lock()
        .map_err(|_| "another protected file is being processed")
}

pub fn encrypt(text: &[u8], password: SecretString) -> Result<Vec<u8>, &'static str> {
    let _guard = lock()?;
    let mut recipient = age::scrypt::Recipient::new(password);
    recipient.set_work_factor(LOG_N);
    age::encrypt(&recipient, text).map_err(|_| "could not protect the export")
}

pub fn decrypt(
    bytes: &[u8],
    password: SecretString,
    document_limit: usize,
) -> Result<Zeroizing<Vec<u8>>, &'static str> {
    const INVALID: &str = "incorrect file password or invalid protected export";
    if bytes.len() > max_file_bytes(document_limit) {
        return Err(INVALID);
    }
    let _guard = lock()?;
    let mut identity = age::scrypt::Identity::new(password);
    identity.set_max_work_factor(LOG_N);
    let text = Zeroizing::new(age::decrypt(&identity, bytes).map_err(|_| INVALID)?);
    if text.len() > document_limit {
        return Err(INVALID);
    }
    Ok(text)
}
