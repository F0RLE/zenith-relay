use crate::{
    launcher::{restart_opencode, settings::Application},
    local_pool::{
        commands,
        error::{CommandError, ErrorCode, LocalPoolError},
        models::{CatalogRefreshClient, OpenCodeTransport, ProviderSourceRecord},
        state::DesktopState,
        store::{
            gateway_keys::{LoadedGatewayKey, ManagedGatewayKey},
            secret_store,
        },
    },
    platform::default_opencode_config_path,
};
use serde::Serialize;
use serde_json::{Map, Value, json};
use tauri::State;
use zenith_relay_core::{
    SourceAdapter, WireApi, model_metadata::ModelMetadataCatalog, protocol::ModelSummary,
};

const PROVIDER_ID: &str = "zenith-relay";
const PROVIDERS_KEY: &str = "providers";
const LEGACY_PROVIDERS_KEY: &str = "provider";

mod config;
mod models;
mod protocols;
mod refresh;

use config::*;
use models::*;
pub(super) use protocols::supports_sdk as supports_client_protocol;
pub(in crate::local_pool) use refresh::refresh_active_opencode_catalog;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenCodeConfigStatus {
    pub configured: bool,
    pub model_count: usize,
    pub has_backup: bool,
    pub backup_created_at_ms: Option<u64>,
    pub backup_name: Option<String>,
    pub path: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenCodeConnectionResult {
    pub path: String,
    pub model_count: usize,
    pub backup_created: bool,
}

fn config_status_for(state: &DesktopState) -> Result<OpenCodeConfigStatus, LocalPoolError> {
    let config_path = default_opencode_config_path();
    let config_document = read_config(&config_path)?;
    let providers = config_document
        .get(PROVIDERS_KEY)
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|providers| providers.iter())
        .filter(|(id, _)| protocols::managed_id(id))
        .collect::<Vec<_>>();
    let model_count = providers
        .iter()
        .filter_map(|(_, provider_config)| provider_config.get("models"))
        .filter_map(Value::as_object)
        .map(Map::len)
        .sum();
    let has_backup = backup_path(state).exists() || missing_marker_path(state).exists();
    Ok(OpenCodeConfigStatus {
        configured: !providers.is_empty(),
        model_count,
        has_backup,
        backup_created_at_ms: backup_created_at_ms(state),
        backup_name: has_backup.then(|| backup_name(state)).flatten(),
        path: config_path.display().to_string(),
    })
}

#[tauri::command]
pub async fn get_opencode_config_status(
    state: State<'_, DesktopState>,
) -> Result<OpenCodeConfigStatus, CommandError> {
    let state = state.inner().clone();
    commands::run_blocking(move || config_status_for(&state))
        .await
        .map_err(Into::into)
}

/// Preserve the exact OpenCode file before Relay changes it. The operation is
/// intentionally one-shot: an explicit snapshot must never replace the
/// original recovery point created before the first Relay write.
#[tauri::command]
pub async fn create_opencode_snapshot(
    state: State<'_, DesktopState>,
    name: String,
) -> Result<bool, CommandError> {
    let _mutation = state.setup_guard().await;
    backup_original_config(&state, &default_opencode_config_path(), Some(&name)).map_err(Into::into)
}

#[tauri::command]
pub async fn connect_opencode_to_local_gateway(
    state: State<'_, DesktopState>,
) -> Result<OpenCodeConnectionResult, CommandError> {
    let _mutation = state.setup_guard().await;
    let runtime = state
        .gateway
        .runtime()
        .await
        .ok_or_else(super::pool_not_running)?;
    let LoadedGatewayKey { record, secret } =
        ManagedGatewayKey::Application(Application::Opencode).ensure(&state)?;
    let models = super::streaming_pool_models(&state, runtime, &record, &secret).await?;
    let (base_url, transport) = {
        let store = state.store()?;
        let gateway = store.gateway();
        (gateway.client_base_url(), gateway.opencode_transport)
    };
    let config_path = default_opencode_config_path();
    let original = read_config_bytes(&config_path)?;
    let mut config_document = parse_config_document(original.as_deref().unwrap_or_default())?;
    let model_order = protocols::apply(
        &mut config_document,
        &base_url,
        &secret,
        &models,
        Some(transport),
    )?;
    if model_order.is_empty() {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "the pool has no streaming models supported by OpenCode",
        )
        .into());
    }
    let backup_created = update_config(
        &state,
        &config_path,
        original.as_deref(),
        &config_document,
        &model_order,
        false,
    )?;
    state.clear_client_catalog_refresh_failure(CatalogRefreshClient::OpenCode);
    Ok(OpenCodeConnectionResult {
        path: config_path.display().to_string(),
        model_count: model_order.len(),
        backup_created,
    })
}

/// Configure OpenCode to use one API source directly. This is intentionally
/// separate from the pool connection: selecting a source in the Connections
/// table must not silently fall back to the local pool and must preserve the
/// source's exact endpoint and credential.
#[tauri::command]
pub async fn launch_opencode_source(
    source_id: String,
    state: State<'_, DesktopState>,
) -> Result<OpenCodeConnectionResult, CommandError> {
    let _mutation = state.setup_guard().await;
    let source_record = state
        .store()?
        .source(&source_id)
        .cloned()
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source not found"))?;
    if source_record.expiring_grant() {
        return Err(LocalPoolError::invalid_state("use the pool for device grants").into());
    }
    if !source_record.enabled {
        return Err(LocalPoolError::new(
            ErrorCode::Conflict,
            "source must be enabled before launching OpenCode",
        )
        .into());
    }
    let metadata = state.model_metadata_catalog();
    let secret = secret_store::load(&source_record.secret_ref)?
        .ok_or_else(|| LocalPoolError::new(ErrorCode::NotFound, "source secret is missing"))?;
    let config_path = default_opencode_config_path();
    let original = read_config_bytes(&config_path)?;
    let mut config_document = parse_config_document(original.as_deref().unwrap_or_default())?;
    let models = protocols::apply_source(
        &mut config_document,
        &source_record,
        &secret,
        &metadata,
        true,
    )?;
    let backup_created = update_config(
        &state,
        &config_path,
        original.as_deref(),
        &config_document,
        &models,
        false,
    )?;
    state.clear_client_catalog_refresh_failure(CatalogRefreshClient::OpenCode);
    restart_client(&state).await?;
    Ok(OpenCodeConnectionResult {
        path: config_path.display().to_string(),
        model_count: models.len(),
        backup_created,
    })
}

#[tauri::command]
pub async fn restart_opencode_app(state: State<'_, DesktopState>) -> Result<(), CommandError> {
    let _mutation = state.setup_guard().await;
    restart_client(&state).await
}

async fn restart_client(state: &DesktopState) -> Result<(), CommandError> {
    let state = state.clone();
    tauri::async_runtime::spawn_blocking(move || restart_opencode(&state))
        .await
        .map_err(|_| LocalPoolError::new(ErrorCode::Io, "OpenCode launch was interrupted"))?
        .map_err(|error| {
            LocalPoolError::new(
                ErrorCode::Io,
                format!("failed to restart OpenCode: {error}"),
            )
            .into()
        })
}

#[tauri::command]
pub async fn restore_opencode_config(state: State<'_, DesktopState>) -> Result<bool, CommandError> {
    let _mutation = state.setup_guard().await;
    let restored = restore_saved_config(&state, &default_opencode_config_path())?;
    if restored {
        state.clear_client_catalog_refresh_failure(CatalogRefreshClient::OpenCode);
    }
    Ok(restored)
}

#[cfg(test)]
mod tests;

pub(super) fn uses_application_pool_key(state: &DesktopState) -> Result<bool, LocalPoolError> {
    let (key, base_url) = {
        let store = state.store()?;
        (
            store
                .keys()
                .iter()
                .find(|key| {
                    key.id == crate::launcher::settings::Application::Opencode.pool_key_id()
                })
                .cloned(),
            store.gateway().client_base_url(),
        )
    };
    let Some(key) = key else {
        return Ok(false);
    };
    let Some(secret) = secret_store::load(&key.secret_ref)? else {
        return Ok(false);
    };
    let config = read_config(&default_opencode_config_path())?;
    Ok(refresh::owns_connection(&config, &base_url, &secret, true))
}
