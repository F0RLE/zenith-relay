use crate::local_pool::{
    commands::run_blocking,
    error::{CommandError, LocalPoolError, Result},
    store::secret_store,
};
use age::secrecy::SecretString;
use zenith_relay_core::accounts::MAX_IMPORT_BYTES;
use zenith_relay_vault_envelope::account_bundle;
use zeroize::Zeroizing;

pub(in crate::local_pool) const POLICY_SLOT: &str = "settings:credential-export:v1";

// Missing or unrecognized policy never authorizes a plaintext transfer.
fn protection_required(value: Option<&str>) -> bool {
    value != Some("allow-plaintext")
}

fn read_policy() -> Result<bool> {
    Ok(protection_required(
        secret_store::load(POLICY_SLOT)?.as_deref(),
    ))
}

#[tauri::command]
pub async fn get_export_protection() -> std::result::Result<bool, CommandError> {
    run_blocking(read_policy).await.map_err(Into::into)
}

#[tauri::command]
pub async fn set_export_protection(enabled: bool) -> std::result::Result<bool, CommandError> {
    run_blocking(move || {
        secret_store::save(
            POLICY_SLOT,
            if enabled {
                "required"
            } else {
                "allow-plaintext"
            },
        )?;
        read_policy()
    })
    .await
    .map_err(Into::into)
}

pub(in crate::local_pool) fn require_plaintext_permission() -> Result<()> {
    if read_policy()? {
        return Err(LocalPoolError::invalid_state(
            "Credential exports require a password-protected file",
        ));
    }
    Ok(())
}

pub(in crate::local_pool) const MAX_FILE_BYTES: usize =
    account_bundle::max_file_bytes(MAX_IMPORT_BYTES);

pub(in crate::local_pool) fn export_password(value: String) -> Result<SecretString> {
    account_bundle::export_password(value).map_err(LocalPoolError::invalid_state)
}

pub(in crate::local_pool) fn encrypt(text: &[u8], password: SecretString) -> Result<Vec<u8>> {
    account_bundle::encrypt(text, password).map_err(LocalPoolError::invalid_state)
}

pub(in crate::local_pool) fn decrypt(
    bytes: &[u8],
    password: SecretString,
) -> Result<Zeroizing<Vec<u8>>> {
    account_bundle::decrypt(bytes, password, MAX_IMPORT_BYTES)
        .map_err(LocalPoolError::invalid_state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plaintext_requires_explicit_opt_out() {
        for stored in [
            None,
            Some(""),
            Some("required"),
            Some("false"),
            Some("invalid"),
        ] {
            assert!(protection_required(stored));
        }
        assert!(!protection_required(Some("allow-plaintext")));
    }

    #[test]
    fn protected_export_authenticates_before_import() {
        let nonce = uuid::Uuid::new_v4();
        let password =
            |label| export_password(format!("transfer-fixture-{label}-{nonce}")).unwrap();
        let json = br#"{"format":"zenith","version":1,"accounts":[]}"#;
        let encrypted = encrypt(json, password("valid")).unwrap();
        assert!(encrypted.starts_with(b"age-encryption.org/v1\n"));
        assert!(!encrypted.windows(8).any(|w| w == b"accounts"));
        assert_eq!(
            decrypt(&encrypted, password("valid")).unwrap().as_slice(),
            json
        );
        assert!(decrypt(&encrypted, password("wrong")).is_err());
        let mut modified = encrypted;
        *modified.last_mut().unwrap() ^= 1;
        assert!(decrypt(&modified, password("valid")).is_err());
        assert!(export_password("short".into()).is_err());
        let proxies = b"https://fixture:synthetic@proxy.example.test:8443\n";
        let protected = encrypt(proxies, password("valid")).unwrap();
        assert!(!protected.windows(9).any(|bytes| bytes == b"synthetic"));
        assert_eq!(
            decrypt(&protected, password("valid")).unwrap().as_slice(),
            proxies
        );
    }
}
