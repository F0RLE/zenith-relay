use crate::{files::read_optional_regular_file_bounded, storage_paths::StoragePaths};
use serde::Deserialize;
use std::path::Path;

const INVALID: &str = "invalid_hosted_loopback_ca";
const MAX_CONFIG_BYTES: u64 = 24 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    origin: String,
    certificate: String,
}

pub(crate) fn initialize(root: &Path) -> Result<(), &'static str> {
    let path = StoragePaths::from_root(root).hosted_loopback_ca_file();
    let Some(bytes) =
        read_optional_regular_file_bounded(&path, MAX_CONFIG_BYTES).map_err(|_| INVALID)?
    else {
        return Ok(());
    };
    let config: Config = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    zenith_relay_hosted_device::configure_loopback_ca(&config.origin, config.certificate.as_bytes())
}
