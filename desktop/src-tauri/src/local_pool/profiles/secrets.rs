use crate::local_pool::{error::Result, store::secret_store};

pub(super) trait SecretBackend {
    fn save(&self, secret_ref: &str, secret_value: &str) -> Result<()>;
    fn load(&self, secret_ref: &str) -> Result<Option<String>>;
    fn delete(&self, secret_ref: &str) -> Result<()>;
}

pub(super) struct OsSecretBackend;

impl SecretBackend for OsSecretBackend {
    fn save(&self, secret_ref: &str, secret_value: &str) -> Result<()> {
        secret_store::save(secret_ref, secret_value)
    }

    fn load(&self, secret_ref: &str) -> Result<Option<String>> {
        secret_store::load(secret_ref)
    }

    fn delete(&self, secret_ref: &str) -> Result<()> {
        secret_store::delete(secret_ref)
    }
}
