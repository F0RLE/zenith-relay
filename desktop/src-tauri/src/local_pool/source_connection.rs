use super::{
    accounts::proxy::{ProxyPool, is_proxy_id},
    error::{ErrorCode, LocalPoolError, Result},
    models::ProviderSourceRecord,
    runtime::core_error,
    state::DesktopState,
    store::secret_store,
};
use zenith_relay_core::{
    ExecutionFence, MAX_SOURCE_RECOVERY_DELAY_SECONDS, ProviderSource, source_points_to_gateway,
};

mod credentials;
pub(super) use credentials::{SourceKeyChange, SourceKeyError, delete_source, save_source_key};

pub(super) async fn fence_source_dispatch(
    state: &DesktopState,
    source_id: &str,
) -> Vec<ExecutionFence> {
    state
        .gateway
        .runtime()
        .await
        .map_or_else(Vec::new, |runtime| runtime.fence_source_dispatch(source_id))
}

pub(super) fn normalize_proxy_id(proxy_id: Option<String>) -> Result<Option<String>> {
    let proxy_id = proxy_id
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty());
    if proxy_id.as_deref().is_some_and(|id| !is_proxy_id(id)) {
        return Err(LocalPoolError::invalid_state("source proxy is invalid"));
    }
    Ok(proxy_id)
}

pub(super) fn proxy_url(proxy_id: Option<&str>) -> Result<Option<String>> {
    if proxy_id.is_none() {
        return Ok(None);
    }
    ProxyPool::load()?.source_url(proxy_id)
}

pub(super) fn load_api_key(source: &ProviderSourceRecord) -> Result<String> {
    secret_store::load(&source.secret_ref)?
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source secret is missing"))
}

fn load(source: &ProviderSourceRecord) -> Result<ProviderSource> {
    let api_key = load_api_key(source)?;
    let proxy_url = proxy_url(source.proxy_id.as_deref())?;
    Ok(source.to_provider_source(api_key, proxy_url))
}

pub(super) fn load_for_probe(
    state: &DesktopState,
    source: &ProviderSourceRecord,
) -> Result<ProviderSource> {
    ensure_not_gateway_self_source(state, &source.base_url)?;
    load(source)
}

pub(super) fn validate_record(state: &DesktopState, source: &ProviderSourceRecord) -> Result<()> {
    validate_policy(source)?;
    let connection = load(source)?;
    validate_transport(&connection, &state.store()?.gateway().client_base_url())
}

pub(super) fn validate_policy(source: &ProviderSourceRecord) -> Result<()> {
    if source.recovery_delay_seconds > MAX_SOURCE_RECOVERY_DELAY_SECONDS {
        return Err(LocalPoolError::invalid_state(
            "source recovery delay must not exceed 24 hours",
        ));
    }
    source
        .validate_price_overrides()
        .map_err(LocalPoolError::invalid_state)?;
    source
        .validate_protocol_bindings()
        .map_err(LocalPoolError::invalid_state)
}

pub(super) fn validate_transport(source: &ProviderSource, gateway_base_url: &str) -> Result<()> {
    source.validate().map_err(core_error)?;
    validate_not_gateway_endpoint(&source.base_url, gateway_base_url)
}

pub(super) fn ensure_not_gateway_self_source(state: &DesktopState, base_url: &str) -> Result<()> {
    let gateway_base_url = state.store()?.gateway().client_base_url();
    validate_not_gateway_endpoint(base_url, &gateway_base_url)
}

fn validate_not_gateway_endpoint(base_url: &str, gateway_base_url: &str) -> Result<()> {
    if source_points_to_gateway(base_url, gateway_base_url) {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "source base URL must not point back to this Relay gateway",
        ));
    }
    Ok(())
}
