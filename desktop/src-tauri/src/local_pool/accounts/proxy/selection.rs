use super::super::credentials::StoredCodexCredentials;
use super::{COMMON_PROXY_SECRET_REF, ProxyPool};
use crate::local_pool::{
    error::{ErrorCode, LocalPoolError, Result},
    models::GatewaySettings,
    store::secret_store,
};
use zenith_relay_core::{ProxyConfig, protocol::ProxyMode, request_timezone::ProxyTimezone};

enum SelectedProxy<T> {
    Account(T),
    Common,
    Direct,
}

fn select_proxy<T>(
    account: Option<T>,
    bypass_common: bool,
    common_configured: bool,
) -> SelectedProxy<T> {
    match account {
        Some(proxy) => SelectedProxy::Account(proxy),
        None if !bypass_common && common_configured => SelectedProxy::Common,
        None => SelectedProxy::Direct,
    }
}

pub(crate) struct ResolvedProxy {
    canonical_url: String,
    pub(crate) config: ProxyConfig,
}

impl ResolvedProxy {
    fn parse(url: &str, error: &'static str) -> Result<Self> {
        let (canonical_url, config) = ProxyConfig::parse_with_normalized_url(url)
            .map_err(|_| LocalPoolError::invalid_state(error))?;
        Ok(Self {
            canonical_url,
            config,
        })
    }

    fn pool_id(&self, pool: &ProxyPool) -> Option<String> {
        pool.id_for_canonical_url(&self.canonical_url)
    }

    pub(crate) fn timezone(&self, pool: &ProxyPool) -> Option<ProxyTimezone> {
        pool.timezone_for_canonical_url(&self.canonical_url)
    }
}

/// Look up evidence for the transport actually used, never the assignment index.
pub(crate) fn proxy_timezone(proxy: Option<&ProxyConfig>) -> Option<ProxyTimezone> {
    let url = proxy?.transport_url();
    ProxyPool::load().ok()?.timezone_for_canonical_url(url)
}

pub fn effective_proxy_url(
    settings: &GatewaySettings,
    credentials: &StoredCodexCredentials,
) -> Result<Option<String>> {
    let proxy = saved_account_proxy_url(settings, credentials)?;
    ensure_account_proxy(settings, proxy.as_ref())?;
    Ok(proxy)
}

pub(crate) fn saved_account_proxy_url(
    settings: &GatewaySettings,
    credentials: &StoredCodexCredentials,
) -> Result<Option<String>> {
    choose_proxy_url(
        credentials.proxy_url(),
        credentials.bypass_common_proxy(),
        settings.common_proxy_configured,
        load_common_secret,
    )
}

pub fn effective_proxy_config(
    settings: &GatewaySettings,
    credentials: &StoredCodexCredentials,
) -> Result<Option<ProxyConfig>> {
    Ok(resolve_effective_proxy(settings, credentials)?.map(|proxy| proxy.config))
}

pub(crate) fn resolve_effective_proxy(
    settings: &GatewaySettings,
    credentials: &StoredCodexCredentials,
) -> Result<Option<ResolvedProxy>> {
    effective_proxy_url(settings, credentials)?
        .map(|proxy_url| ResolvedProxy::parse(&proxy_url, "stored account proxy URL is invalid"))
        .transpose()
}

fn load_common_secret() -> Result<Option<String>> {
    secret_store::load(COMMON_PROXY_SECRET_REF)
}

fn require_common_url(load: impl FnOnce() -> Result<Option<String>>) -> Result<String> {
    load()?.ok_or_else(|| {
        LocalPoolError::new(
            ErrorCode::SecretStoreUnavailable,
            "common account proxy is configured but its secret is unavailable",
        )
    })
}

fn resolve_common_proxy(
    configured: bool,
    load: impl FnOnce() -> Result<Option<String>>,
) -> Result<Option<ResolvedProxy>> {
    if !configured {
        return Ok(None);
    }
    let url = require_common_url(load)?;
    ResolvedProxy::parse(&url, "stored common proxy URL is invalid").map(Some)
}

pub fn common_proxy_url(settings: &GatewaySettings) -> Result<Option<String>> {
    Ok(
        resolve_common_proxy(settings.common_proxy_configured, load_common_secret)?
            .map(|proxy| proxy.canonical_url),
    )
}

pub(crate) fn common_proxy_summary(
    settings: &GatewaySettings,
    pool: &ProxyPool,
) -> (bool, Option<String>) {
    resolve_common_proxy(settings.common_proxy_configured, load_common_secret)
        .ok()
        .flatten()
        .map_or((false, None), |proxy| (true, proxy.pool_id(pool)))
}

/// Resolve the actual credential route; the pool's assignment index may be
/// waiting for reconciliation after an import or credential replacement.
pub(crate) fn account_proxy_pool_id(
    pool: &ProxyPool,
    credentials: &StoredCodexCredentials,
    common_proxy_id: Option<&str>,
) -> Option<String> {
    match select_proxy(
        credentials.proxy_url(),
        credentials.bypass_common_proxy(),
        common_proxy_id.is_some(),
    ) {
        SelectedProxy::Account(url) => pool.id_for_canonical_url(url),
        SelectedProxy::Common => common_proxy_id.map(str::to_owned),
        SelectedProxy::Direct => None,
    }
}

pub fn common_proxy_config(settings: &GatewaySettings) -> Result<Option<ProxyConfig>> {
    Ok(
        resolve_common_proxy(settings.common_proxy_configured, load_common_secret)?
            .map(|proxy| proxy.config),
    )
}

/// The proxy choice already known without reading the common-proxy secret.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProxyRoute {
    pub has_account_proxy: bool,
    pub account_proxy_valid: bool,
    pub bypass_common_proxy: bool,
}

#[cfg(test)]
pub fn proxy_status(
    settings: &GatewaySettings,
    credentials: &StoredCodexCredentials,
    common_available: bool,
) -> (ProxyMode, bool) {
    let account_proxy = credentials.proxy_url();
    proxy_route_status(
        settings,
        ProxyRoute {
            has_account_proxy: account_proxy.is_some(),
            account_proxy_valid: account_proxy
                .is_some_and(|proxy_url| ProxyConfig::parse(proxy_url).is_ok()),
            bypass_common_proxy: credentials.bypass_common_proxy(),
        },
        common_available,
    )
}

/// One route decision for both a live credential and a snapshot fact.
/// The second value is whether that route can carry account traffic.
pub fn proxy_route_status(
    settings: &GatewaySettings,
    route: ProxyRoute,
    common_available: bool,
) -> (ProxyMode, bool) {
    match select_proxy(
        route.has_account_proxy.then_some(route.account_proxy_valid),
        route.bypass_common_proxy,
        settings.common_proxy_configured,
    ) {
        SelectedProxy::Account(valid) => (ProxyMode::Account, valid),
        SelectedProxy::Common => (ProxyMode::Common, common_available),
        SelectedProxy::Direct => (ProxyMode::Direct, !settings.account_proxy_required),
    }
}

pub fn proxy_route_is_usable(
    settings: &GatewaySettings,
    route: ProxyRoute,
    common_available: bool,
) -> bool {
    proxy_route_status(settings, route, common_available).1
}

pub fn ensure_account_proxy<T>(settings: &GatewaySettings, proxy: Option<T>) -> Result<()> {
    if settings.account_proxy_required && proxy.is_none() {
        return Err(LocalPoolError::new(
            ErrorCode::InvalidState,
            "an account proxy is required; direct account traffic is blocked",
        ));
    }
    Ok(())
}

pub(super) fn choose_proxy_url(
    account_proxy: Option<&str>,
    bypass_common_proxy: bool,
    common_configured: bool,
    load_common: impl FnOnce() -> Result<Option<String>>,
) -> Result<Option<String>> {
    match select_proxy(account_proxy, bypass_common_proxy, common_configured) {
        SelectedProxy::Account(url) => Ok(Some(url.to_owned())),
        SelectedProxy::Common => require_common_url(load_common).map(Some),
        SelectedProxy::Direct => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local_pool::accounts::proxy::check::ProxyCheckResult;

    #[test]
    fn configured_common_proxy_requires_a_valid_secret() {
        assert!(
            resolve_common_proxy(false, || Err(LocalPoolError::invalid_state(
                "must not load"
            )))
            .unwrap()
            .is_none()
        );
        let missing = resolve_common_proxy(true, || Ok(None)).err().unwrap();
        assert_eq!(missing.code, ErrorCode::SecretStoreUnavailable);
        let invalid = resolve_common_proxy(true, || Ok(Some("not-a-proxy".into())))
            .err()
            .unwrap();
        assert_eq!(invalid.code, ErrorCode::InvalidState);
    }

    #[test]
    fn one_resolved_proxy_supplies_both_transport_and_exact_pool_observation() {
        let raw = "proxy.example.test:8080:demo:pass";
        let resolved = resolve_common_proxy(true, || Ok(Some(raw.into())))
            .unwrap()
            .unwrap();
        let mut pool = ProxyPool::default();
        assert!(resolved.pool_id(&pool).is_none());
        assert!(resolved.timezone(&pool).is_none());

        pool.import(&[raw.into()], 1).unwrap();
        let id = resolved.pool_id(&pool).unwrap();
        assert!(pool.record_check(
            &resolved.canonical_url,
            ProxyCheckResult {
                proxy_id: id.clone(),
                ip: Some("203.0.113.9".parse().unwrap()),
                timezone: Some("Europe/Warsaw".into()),
                checked_at_ms: 2,
                ..ProxyCheckResult::default()
            },
        ));
        assert_eq!(resolved.timezone(&pool).unwrap().timezone, "Europe/Warsaw");

        let other = resolve_common_proxy(true, || Ok(Some(raw.replace("pass", "other"))))
            .unwrap()
            .unwrap();
        assert!(other.timezone(&pool).is_none());
        assert!(other.pool_id(&pool).is_none());
    }
}
