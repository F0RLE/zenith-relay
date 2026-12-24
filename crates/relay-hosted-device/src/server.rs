use super::{
    RESPONSE, allowed_origin,
    request::{NETWORK, client_for, read_json},
};
use reqwest::StatusCode;
use serde::Deserialize;
use std::time::Duration;
use url::Url;

const INVALID_ADDRESS: &str = "invalid_hosted_address";
const NOT_HOSTED: &str = "hosted_config_unrecognized";
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);

pub fn server_origin(address: &str) -> Result<String, &'static str> {
    let (_, authority) = address.split_once("://").ok_or(INVALID_ADDRESS)?;
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    if authority.is_empty() || authority.contains(['/', '\\', '?', '#', '@', '%']) {
        return Err(INVALID_ADDRESS);
    }
    allowed_origin(address).ok_or(INVALID_ADDRESS)
}

#[derive(Deserialize)]
struct PublicConfig {
    #[serde(rename = "display_name")]
    _display_name: String,
    #[serde(rename = "registration_open")]
    _registration_open: bool,
}

pub fn admin_url(address: &str) -> Result<Url, &'static str> {
    let origin = server_origin(address)?;
    Url::parse(&format!("{origin}/admin/overview")).map_err(|_| INVALID_ADDRESS)
}

/// Check the public Hosted API without device credentials. Approval is a separate step.
pub async fn discover_admin(address: &str) -> Result<Url, &'static str> {
    let admin = admin_url(address)?;
    let config = admin
        .join("/api/hosted/v1/public/config")
        .map_err(|_| INVALID_ADDRESS)?;
    let reply = client_for(&config, DISCOVERY_TIMEOUT)?
        .get(config)
        .send()
        .await
        .map_err(|_| NETWORK)?;
    match reply.status() {
        StatusCode::OK => {}
        status if status.is_server_error() => return Err(NETWORK),
        _ => return Err(NOT_HOSTED),
    }
    read_json::<PublicConfig>(reply, 64 * 1024)
        .await
        .map_err(|e| if e == RESPONSE { NOT_HOSTED } else { e })?;
    Ok(admin)
}
