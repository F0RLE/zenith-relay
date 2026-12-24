use super::{
    accounts::proxy::{ProxyPool, is_proxy_id},
    error::{ErrorCode, LocalPoolError, Result},
    models::ProviderSourceRecord,
    runtime::core_error,
    state::DesktopState,
    store::secret_store,
};
use zenith_relay_core::{
    ExecutionFence, ProviderSource, source_points_to_gateway,
    sources::checked_source_recovery_delay_ms,
};

mod credentials;
pub(super) mod grant;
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

pub(super) fn grant_enabled(source: &ProviderSourceRecord) -> bool {
    !source.expiring_grant()
        || source.key_access.is_some_and(|access| {
            access.endpoint(&source.base_url).is_ok()
                && zenith_relay_core::providers::access::AuthSwitches::desktop_sign_in(
                    access.connector,
                )
        })
}

pub(super) fn stored_key(source: &ProviderSourceRecord) -> Result<Option<String>> {
    Ok(runtime_key(source)?.map(|stored| stored.api_key))
}

/// Both values must come from the same protected read, even during re-login.
pub(super) struct RuntimeKey {
    pub(super) api_key: String,
    pub(super) authorization_revision:
        Option<zenith_relay_core::providers::partner::AuthorizationRevision>,
}

pub(super) fn runtime_key(source: &ProviderSourceRecord) -> Result<Option<RuntimeKey>> {
    if !grant_enabled(source) {
        return Ok(None);
    }
    let Some(raw) = secret_store::load(&source.secret_ref)? else {
        return Ok(None);
    };
    if source.expiring_grant() {
        let raw = zeroize::Zeroizing::new(raw);
        return Ok(grant::Credential::read(source, &raw)
            .and_then(|grant| {
                let api_key = grant.token(source)?.to_owned();
                let authorization_revision = match grant {
                    grant::Credential::Partner(grant) => grant.authorization_revision(),
                    _ => None,
                };
                Ok(RuntimeKey {
                    api_key,
                    authorization_revision,
                })
            })
            .ok());
    }
    Ok(
        (!zenith_relay_core::providers::partner::reserved_credential(&raw)).then_some(RuntimeKey {
            api_key: raw,
            authorization_revision: None,
        }),
    )
}

fn load(source: &ProviderSourceRecord) -> Result<ProviderSource> {
    ensure_current_grant(source)?;
    let api_key = stored_key(source)?
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source secret is missing"))?;
    // Existing generic sources keep their original transport until the
    // owner explicitly binds the saved credential to a named connector.
    if source.key_access.is_some() {
        validate_key_access(source, &api_key)?;
    }
    let proxy_url = proxy_url(source.proxy_id.as_deref())?;
    Ok(source.to_provider_source(api_key, proxy_url))
}

fn ensure_current_grant(source: &ProviderSourceRecord) -> Result<()> {
    if source
        .key_access
        .and_then(|access| access.grant_expires_at_ms)
        .is_some_and(|at| at <= zenith_relay_core::unix_time_ms())
    {
        return Err(LocalPoolError::invalid_state(
            "device authorization expired",
        ));
    }
    Ok(())
}

pub(super) fn validate_key_access(source: &ProviderSourceRecord, key: &str) -> Result<()> {
    if let Some(access) = source.key_access {
        ensure_current_grant(source)?;
        access
            .validate_key(&source.base_url, key)
            .map_err(core_error)?;
        access
            .validate_routes(&source.base_url, &source.protocol_bindings)
            .map_err(core_error)?;
    } else if zenith_relay_core::providers::keys::not_metered_key(key.as_bytes()) {
        return Err(LocalPoolError::invalid_state(
            "select the matching sign-in method for this credential",
        ));
    }
    Ok(())
}

/// An already admitted generic key can be bound to a static plan. The plan
/// overlaps the whole issuer, even when another connection has a known owner.
/// Issued grants enter only via the batch membership check.
pub(super) fn validate_subscription_slot(
    records: &[ProviderSourceRecord],
    source: &ProviderSourceRecord,
) -> Result<()> {
    if !source.in_pool || source.expiring_grant() || !source.personal_subscription() {
        return Ok(());
    }
    let issuer = source
        .key_access
        .and_then(|a| a.connector.subscription_issuer(&source.base_url))
        .ok_or_else(|| LocalPoolError::invalid_state("invalid subscription endpoint"))?;
    if records.iter().any(|other| {
        other.in_pool
            && other.id != source.id
            && other
                .key_access
                .and_then(|a| a.connector.subscription_issuer(&other.base_url))
                .as_ref()
                == Some(&issuer)
    }) {
        return Err(grant::capacity_conflict());
    }
    Ok(())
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
    validate_connection(state, &load(source)?)
}

pub(super) fn validate_policy(source: &ProviderSourceRecord) -> Result<()> {
    checked_source_recovery_delay_ms(source.recovery_delay_seconds).map_err(core_error)?;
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

pub(super) fn validate_connection(state: &DesktopState, source: &ProviderSource) -> Result<()> {
    validate_transport(source, &state.store()?.gateway().client_base_url())
}

fn ensure_not_gateway_self_source(state: &DesktopState, base_url: &str) -> Result<()> {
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
