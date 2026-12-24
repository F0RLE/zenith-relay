#[cfg(test)]
use super::credentials::StoredCodexCredentials;
#[cfg(test)]
use crate::local_pool::{error::ErrorCode, models::GatewaySettings};
#[cfg(test)]
use zenith_relay_core::protocol::ProxyMode;

pub(crate) mod check;
pub(crate) mod diagnose;
pub(crate) mod reputation;
pub(crate) mod speed;

pub const COMMON_PROXY_SECRET_REF: &str = "proxy:common";
pub const PROXY_POOL_SECRET_REF: &str = "proxy:pool";
const PROXY_POOL_VERSION: u32 = 2;
pub(in crate::local_pool) const MAX_PROXY_POOL_ENTRIES: usize = 1_000;

pub(crate) fn is_proxy_id(proxy_id: &str) -> bool {
    let bytes = proxy_id.as_bytes();
    (1..=80).contains(&bytes.len())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'_' | b'-'))
}

pub(crate) mod observations;
mod pool;
mod refresh;
mod selection;

pub use pool::ProxyPoolSummary;
pub(crate) use pool::{ProxyPool, ProxyRefreshScope};
pub use refresh::ProxyRefreshClient;
pub(super) use refresh::refresh_client;
#[cfg(test)]
use selection::choose_proxy_url;
#[cfg(test)]
pub use selection::proxy_status;
pub use selection::{
    ProxyRoute, common_proxy_config, common_proxy_url, effective_proxy_config, effective_proxy_url,
    ensure_account_proxy, proxy_route_is_usable, proxy_route_status,
};
pub(crate) use selection::{
    common_proxy_summary, proxy_timezone, resolve_effective_proxy, saved_account_proxy_url,
};

#[cfg(test)]
mod tests;
