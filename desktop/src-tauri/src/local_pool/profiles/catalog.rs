use crate::{
    launcher::is_codex_running,
    local_pool::{
        error::{ErrorCode, ErrorDiagnostics, LocalPoolError, Result as LocalResult},
        models::{LocalGatewayKeyRecord, ProviderSourceRecord},
        profiles::{codex, secrets::OsSecretBackend},
        state::DesktopState,
    },
    platform::default_codex_home,
};
use std::{path::Path, time::Duration};
use url::Url;
use zenith_relay_core::{
    Error, ModelEndpointCapability, SourceAdapter, SourceProtocolResolution, WireApi,
    catalog::MAX_MODEL_CATALOG_BYTES, collect_limited, model_metadata::ModelMetadataCatalog,
    providers::chatgpt::configured_codex_client_version, url_has_userinfo,
};

const ZENITH_API_HOST: &str = "api.zenithmarket.dev";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::local_pool) enum CodexCatalogPurpose {
    Attach,
    Refresh,
}

pub(in crate::local_pool) async fn prepare_pool_catalog(
    state: &DesktopState,
    base_url: &str,
    secret: &str,
    purpose: CodexCatalogPurpose,
) -> LocalResult<codex::CodexCatalog> {
    let mut catalog = fetch_pool_catalog(base_url, secret, purpose).await?;
    apply_catalog_context(state, &mut catalog, &state.model_metadata_catalog())?;
    Ok(catalog)
}

async fn fetch_pool_catalog(
    base_url: &str,
    secret: &str,
    purpose: CodexCatalogPurpose,
) -> LocalResult<codex::CodexCatalog> {
    let mut base = Url::parse(base_url)
        .map_err(|_| LocalPoolError::new(ErrorCode::InvalidState, "pool API address is invalid"))?;
    if !base.path().ends_with('/') {
        base.set_path(&format!("{}/", base.path()));
    }
    let mut url = base.join("models").map_err(|_| {
        LocalPoolError::new(ErrorCode::InvalidState, "pool model address is invalid")
    })?;
    let client_version = configured_codex_client_version();
    url.query_pairs_mut()
        .append_pair("client_version", &client_version);
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| {
            LocalPoolError::new(
                ErrorCode::GatewayUnavailable,
                "pool model request could not be initialized",
            )
        })?;
    let response = client
        .get(url)
        .bearer_auth(secret)
        .send()
        .await
        .map_err(|_| {
            LocalPoolError::new(
                ErrorCode::GatewayUnavailable,
                "pool model catalog is unavailable",
            )
        })?;
    if !response.status().is_success() {
        return Err(LocalPoolError::new(
            ErrorCode::GatewayUnavailable,
            "pool model catalog request was rejected",
        ));
    }
    let catalog_response_body = collect_limited(response, MAX_MODEL_CATALOG_BYTES)
        .await
        .map_err(|error| {
            LocalPoolError::new(
                ErrorCode::GatewayUnavailable,
                match error {
                    Error::UpstreamBodyTooLarge => format!(
                        "pool model catalog exceeds {} MiB",
                        MAX_MODEL_CATALOG_BYTES / (1024 * 1024)
                    ),
                    _ => "pool model catalog could not be read".into(),
                },
            )
        })?;
    let catalog = codex::CodexCatalog::from_gateway_response(&catalog_response_body)?;
    if catalog.models.is_empty() && purpose == CodexCatalogPurpose::Attach {
        return Err(LocalPoolError::new(
            ErrorCode::PoolModelsUnavailable,
            "pool has no available ChatGPT-compatible models; refresh model access for enabled pool connections",
        )
        .with_diagnostic(ErrorDiagnostics {
            reason: Some("empty_model_catalog".into()),
            route: Some("/v1/models".into()),
            ..Default::default()
        }));
    }
    Ok(catalog)
}

enum CodexCatalogRefreshTarget {
    LocalGateway,
    DirectSource(DirectCodexCatalog),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::local_pool) enum CodexCatalogRefreshStatus {
    Updated,
    Skipped,
    Deferred,
}

fn catalog_refresh_target(
    credential_id: &str,
    keys: &[LocalGatewayKeyRecord],
    sources: &[ProviderSourceRecord],
    metadata: &ModelMetadataCatalog,
) -> Option<CodexCatalogRefreshTarget> {
    if keys.iter().any(|key| key.system && key.id == credential_id) {
        return Some(CodexCatalogRefreshTarget::LocalGateway);
    }
    let source = sources.iter().find(|source| source.id == credential_id)?;
    DirectCodexCatalog::from_source(source, metadata)
        .ok()
        .map(CodexCatalogRefreshTarget::DirectSource)
}

pub(in crate::local_pool) async fn refresh_active_codex_catalog(
    state: &DesktopState,
) -> LocalResult<CodexCatalogRefreshStatus> {
    let client_running = is_codex_running().map_err(LocalPoolError::io)?;
    let profile_dir = default_codex_home();
    let backup_root = state.profile_backup_root();
    let Some(binding) = codex::profile_bindings(&profile_dir, &backup_root)?
        .into_iter()
        .find(|binding| {
            binding.active && binding.credential_kind == codex::ProfileCredentialKind::LocalGateway
        })
    else {
        return Ok(CodexCatalogRefreshStatus::Skipped);
    };
    let metadata = state.model_metadata_catalog();
    let target = {
        let store = state.store()?;
        catalog_refresh_target(
            &binding.credential_id,
            store.keys(),
            store.sources(),
            &metadata,
        )
    };
    let Some(target) = target else {
        return Ok(CodexCatalogRefreshStatus::Skipped);
    };
    let purpose = CodexCatalogPurpose::Refresh;
    let (catalog, supports_websockets) = match target {
        CodexCatalogRefreshTarget::LocalGateway => {
            let Some(address) = state.gateway.address().await else {
                return Ok(CodexCatalogRefreshStatus::Skipped);
            };
            let Some(key) = state
                .store()?
                .key(&binding.credential_id)
                .filter(|key| key.system)
                .cloned()
            else {
                return Ok(CodexCatalogRefreshStatus::Skipped);
            };
            let secret =
                crate::local_pool::store::gateway_keys::ensure_local_gateway_key_secret(&key)?;
            let supports_websockets = state
                .store()?
                .gateway()
                .request_policy
                .codex_websockets_enabled;
            let catalog =
                prepare_pool_catalog(state, &format!("http://{address}/v1"), &secret, purpose)
                    .await?;
            (catalog, Some(supports_websockets))
        }
        CodexCatalogRefreshTarget::DirectSource(input) => {
            (input.prepare(state, &profile_dir, purpose)?, None)
        }
    };
    // The managed catalog has its own ownership checks and atomic replacement.
    // Updating it does not require stopping the client or changing its profile.
    if client_running {
        codex::refresh_managed_model_catalog(&profile_dir, &backup_root, catalog, Some(&binding))?;
        // The managed catalog is updated, but context policy and websocket
        // transport changes are deferred until the client is restarted.
        // Recording Deferred persists a warning so the UI can prompt for a restart.
        return Ok(CodexCatalogRefreshStatus::Deferred);
    }
    codex::refresh_stopped_model_catalog(
        &profile_dir,
        &backup_root,
        catalog,
        &binding,
        supports_websockets,
        &OsSecretBackend,
    )?;
    Ok(CodexCatalogRefreshStatus::Updated)
}

fn apply_catalog_context(
    state: &DesktopState,
    catalog: &mut codex::CodexCatalog,
    metadata: &ModelMetadataCatalog,
) -> LocalResult<()> {
    let policies = state.store()?.gateway().model_context_policies.clone();
    catalog.apply_context_policy(policies, metadata);
    Ok(())
}

pub(in crate::local_pool) struct DirectCodexCatalog {
    models: Vec<String>,
    endpoints: Vec<ModelEndpointCapability>,
}

impl DirectCodexCatalog {
    pub(in crate::local_pool) fn from_source(
        source: &ProviderSourceRecord,
        metadata: &ModelMetadataCatalog,
    ) -> LocalResult<Self> {
        if !source.enabled {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "source must be enabled before launching ChatGPT",
            ));
        }
        let snapshot = source.resolved_protocol_snapshot(Some(metadata));
        let bindings = snapshot.bindings.map_err(LocalPoolError::invalid_state)?;
        let Some(binding) = bindings.into_iter().find(|binding| {
            binding.wire_api == WireApi::Responses && binding.adapter == SourceAdapter::Native
        }) else {
            return Err(LocalPoolError::new(
                ErrorCode::InvalidState,
                "direct ChatGPT launch requires a native Responses API source",
            ));
        };
        if binding.model_ids.is_empty() {
            return Err(LocalPoolError::new(
                ErrorCode::Conflict,
                "source has no Responses API models",
            ));
        }
        Ok(Self {
            models: binding.model_ids,
            endpoints: snapshot.config.capabilities,
        })
    }

    pub(in crate::local_pool) fn prepare(
        self,
        state: &DesktopState,
        profile_dir: &Path,
        purpose: CodexCatalogPurpose,
    ) -> LocalResult<codex::CodexCatalog> {
        let metadata = state.model_metadata_catalog();
        let mut catalog = match codex::direct_source_model_catalog_with_capabilities(
            profile_dir,
            &self.models,
            &metadata,
            &self.endpoints,
        )? {
            Some(catalog) => catalog,
            None if purpose == CodexCatalogPurpose::Refresh => codex::CodexCatalog::default(),
            None => {
                return Err(LocalPoolError::new(
                    ErrorCode::Conflict,
                    "source has no compatible text models",
                ));
            }
        };
        apply_catalog_context(state, &mut catalog, &metadata)?;
        Ok(catalog)
    }
}

pub(in crate::local_pool) fn load_direct_source_api_key(
    base_url: &str,
    secret_ref: &str,
    load: impl FnOnce(&str) -> LocalResult<Option<String>>,
    load_legacy_zenith_key: impl FnOnce() -> Option<String>,
    save: impl FnOnce(&str, &str) -> LocalResult<()>,
) -> LocalResult<String> {
    if let Some(api_key) = load(secret_ref)? {
        return Ok(api_key);
    }
    let api_key = is_zenith_api_base_url(base_url)
        .then(load_legacy_zenith_key)
        .flatten()
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source secret is missing"))?;
    save(secret_ref, &api_key)?;
    Ok(api_key)
}

fn is_zenith_api_base_url(base_url: &str) -> bool {
    let Ok(url) = Url::parse(base_url) else {
        return false;
    };
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case(ZENITH_API_HOST))
        && url.port_or_known_default() == Some(443)
        && url.path().trim_end_matches('/') == "/v1"
        && url.query().is_none()
        && url.fragment().is_none()
        && !url_has_userinfo(&url)
}

#[cfg(test)]
mod tests;
